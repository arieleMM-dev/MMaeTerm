use std::env;
use std::io::{self, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};
use winapi::um::winbase::CREATE_NO_WINDOW;

pub(crate) fn find(executable: &str) -> io::Result<PathBuf> {
    let path = env::var_os("PATH").unwrap_or_default();
    env::split_paths(&path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(executable))
        .find(|file| file.is_file())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("{executable} no está en PATH."),
            )
        })
}

pub(crate) struct Output {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

pub(crate) fn capture(
    command: &mut Command,
    timeout: Duration,
    limit: usize,
) -> io::Result<Output> {
    capture_input(command, timeout, limit, None)
}

pub(crate) fn capture_input(
    command: &mut Command,
    timeout: Duration,
    limit: usize,
    input: Option<Vec<u8>>,
) -> io::Result<Output> {
    let mut child = command
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout = drain(child.stdout.take().expect("piped stdout"), limit);
    let stderr = drain(child.stderr.take().expect("piped stderr"), 16 * 1024);
    let writer = input.map(|input| {
        let mut stdin = child.stdin.take().expect("piped stdin");
        let (send, receive) = mpsc::channel();
        thread::spawn(move || {
            let _ = send.send(stdin.write_all(&input));
        });
        receive
    });
    let stop_at = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < stop_at => thread::sleep(Duration::from_millis(15)),
            result => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(result.err().unwrap_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::TimedOut,
                        "La consulta superó su tiempo de espera.",
                    )
                }));
            }
        }
    };
    let read = |receiver: Receiver<io::Result<Vec<u8>>>| {
        receiver
            .recv_timeout(Duration::from_millis(300))
            .map_err(|_| io::Error::other("No se pudo terminar de leer la salida."))?
    };
    let stdout = read(stdout)?;
    let stderr = read(stderr)?;
    if status.success()
        && let Some(writer) = writer
    {
        writer
            .recv_timeout(Duration::from_millis(300))
            .map_err(|_| io::Error::other("No se pudo terminar de enviar la entrada."))??;
    }
    if stdout.len() > limit {
        return Err(io::Error::other(
            "La salida supera el límite admitido. Reduce el alcance de la consulta.",
        ));
    }
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

pub(crate) fn error_detail(output: &Output) -> String {
    let bytes = if output.stderr.is_empty() {
        &output.stdout
    } else {
        &output.stderr
    };
    let text = String::from_utf8_lossy(bytes);
    text.lines()
        .find(|line| !line.trim().is_empty())
        .map_or_else(
            || format!("código de salida {}", output.status),
            |line| {
                line.chars()
                    .filter(|ch| !ch.is_control())
                    .take(300)
                    .collect()
            },
        )
}

fn drain(pipe: impl Read + Send + 'static, cap: usize) -> Receiver<io::Result<Vec<u8>>> {
    let (send, receive) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = pipe
            .take(cap as u64 + 1)
            .read_to_end(&mut bytes)
            .map(|_| bytes);
        let _ = send.send(result);
    });
    receive
}
