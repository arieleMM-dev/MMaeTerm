use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::thread::{self, JoinHandle};

const CURSOR_QUERY: &[u8] = b"\x1b[6n";

pub type SessionResult<T> = Result<T, Box<dyn std::error::Error>>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
}

impl Size {
    fn native(self) -> io::Result<PtySize> {
        if !(1..=32767).contains(&self.cols) || !(1..=32767).contains(&self.rows) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Tamaño de terminal inválido",
            ));
        }
        Ok(PtySize {
            rows: self.rows,
            cols: self.cols,
            pixel_width: 0,
            pixel_height: 0,
        })
    }
}

pub struct Session<W: Write + Send + 'static> {
    master: Option<Box<dyn MasterPty + Send>>,
    child: Box<dyn Child + Send + Sync>,
    ready: Arc<AtomicBool>,
    input: Option<SyncSender<Vec<u8>>>,
    writer: Option<JoinHandle<io::Result<()>>>,
    reader: Option<JoinHandle<io::Result<W>>>,
}

impl<W: Write + Send + 'static> Session<W> {
    pub fn spawn(
        executable: &Path,
        args: &[&str],
        directory: Option<&Path>,
        size: Size,
        output: W,
    ) -> SessionResult<Self> {
        let mut command = CommandBuilder::new(executable);
        command.args(args.iter().copied());
        // Use the caller's effective environment, including the PATH supplied
        // by an editor or workspace. portable-pty's Windows defaults also
        // read the registry, which can overwrite per-terminal variables.
        command.env_clear();
        for (name, value) in std::env::vars_os() {
            command.env(name, value);
        }
        let directory = match directory {
            Some(path) => std::path::absolute(path)?,
            None => std::env::current_dir()?,
        };
        if !directory.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("No se encontró la carpeta {}", directory.display()),
            )
            .into());
        }
        command.cwd(directory);

        let pair = native_pty_system().openpty(size.native()?)?;
        let reader = pair.master.try_clone_reader()?;
        let writer = Arc::new(Mutex::new(pair.master.take_writer()?));
        let ready = Arc::new(AtomicBool::new(false));
        let reader_ready = Arc::clone(&ready);
        let cursor_writer = Arc::clone(&writer);
        let (input, queue) = mpsc::sync_channel::<Vec<u8>>(16);

        // Both pipes must remain serviced while the console is closing.
        let reader = thread::Builder::new()
            .name("mmaeterm-pty-output".into())
            .spawn(move || drain(reader, &cursor_writer, &reader_ready, output))?;
        let writer = thread::Builder::new()
            .name("mmaeterm-pty-input".into())
            .spawn(move || {
                for bytes in queue {
                    writer.lock().unwrap().write_all(&bytes)?;
                }
                Ok(())
            })?;

        let child = pair.slave.spawn_command(command)?;
        Ok(Self {
            master: Some(pair.master),
            child,
            ready,
            input: Some(input),
            writer: Some(writer),
            reader: Some(reader),
        })
    }

    pub fn ready(&self) -> bool {
        self.ready.load(Ordering::Acquire)
    }

    /// Enqueues input without blocking on a shell that is busy. The caller
    /// retains the bytes and may retry if the startup handshake or queue is pending.
    pub fn try_send(&self, bytes: Vec<u8>) -> io::Result<Option<Vec<u8>>> {
        if !self.ready() {
            return Ok(Some(bytes));
        }
        match self.input.as_ref().unwrap().try_send(bytes) {
            Ok(()) => Ok(None),
            Err(TrySendError::Full(bytes)) => Ok(Some(bytes)),
            Err(TrySendError::Disconnected(_)) => Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "ConPTY cerró la entrada",
            )),
        }
    }

    pub fn resize(&self, size: Size) -> SessionResult<()> {
        self.master.as_ref().unwrap().resize(size.native()?)?;
        Ok(())
    }

    pub fn try_wait(&mut self) -> io::Result<Option<u32>> {
        Ok(self.child.try_wait()?.map(|status| status.exit_code()))
    }

    pub fn output_closed(&self) -> bool {
        self.reader.as_ref().is_some_and(JoinHandle::is_finished)
    }

    /// Closes ConPTY and joins the I/O threads. The output sink is returned
    /// after the final frame, so a caller can retrieve captured data.
    pub fn finish(mut self) -> io::Result<W> {
        self.close();
        let output = join(self.reader.take().unwrap())?;
        match join(self.writer.take().unwrap()) {
            Err(err) if err.kind() == io::ErrorKind::BrokenPipe => (),
            result => result?,
        }
        Ok(output)
    }

    fn close(&mut self) {
        // Close ConPTY while the output reader is still draining its final frame.
        self.input.take();
        self.master.take();
    }
}

impl<W: Write + Send + 'static> Drop for Session<W> {
    fn drop(&mut self) {
        self.close();
        if let Some(reader) = self.reader.take() {
            let _ = join(reader);
        }
        if let Some(writer) = self.writer.take() {
            let _ = join(writer);
        }
    }
}

fn join<T>(worker: JoinHandle<io::Result<T>>) -> io::Result<T> {
    worker
        .join()
        .map_err(|_| io::Error::other("Falló un hilo de ConPTY"))?
}

fn drain<W: Write>(
    mut reader: impl Read,
    writer: &Mutex<Box<dyn Write + Send>>,
    ready: &AtomicBool,
    mut output: W,
) -> io::Result<W> {
    let mut buffer = [0; 8192];
    let mut matched = 0;
    let mut failure = None;
    loop {
        let count = match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => count,
            Err(err) if err.kind() == io::ErrorKind::BrokenPipe => break,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        };
        let mut start = 0;
        if !ready.load(Ordering::Relaxed) {
            // The backend requests the initial cursor position. Intercept its
            // query even when it is split between pipe reads.
            for (i, &byte) in buffer[..count].iter().enumerate() {
                if byte == CURSOR_QUERY[matched] {
                    matched += 1;
                    if matched == CURSOR_QUERY.len() {
                        writer.lock().unwrap().write_all(b"\x1b[1;1R")?;
                        ready.store(true, Ordering::Release);
                        start = i + 1;
                        break;
                    }
                } else {
                    matched = usize::from(byte == CURSOR_QUERY[0]);
                }
            }
            if !ready.load(Ordering::Relaxed) {
                continue;
            }
        }
        if failure.is_none() {
            // A failed output sink must not prevent the pipe from being drained.
            failure = output
                .write_all(&buffer[start..count])
                .and_then(|()| output.flush())
                .err();
        }
    }
    match failure {
        Some(err) => Err(err),
        None => Ok(output),
    }
}
