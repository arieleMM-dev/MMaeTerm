use crate::{Session, SessionResult, Size};
use std::io::{self, Write};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

const OUTPUT_LIMIT: usize = 64 * 1024;

pub struct Capture {
    pub exit_code: u32,
    pub output: Vec<u8>,
}

pub fn capture(
    executable: &Path,
    args: &[&str],
    directory: Option<&Path>,
    timeout: Duration,
) -> SessionResult<Capture> {
    let mut session = Session::spawn(
        executable,
        args,
        directory,
        Size { cols: 80, rows: 24 },
        Limited::default(),
    )?;
    let start = Instant::now();
    loop {
        if let Some(exit_code) = session.try_wait()? {
            return Ok(Capture {
                exit_code,
                output: session.finish()?.0,
            });
        }
        if start.elapsed() >= timeout {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "ConPTY agotó el tiempo de espera",
            )
            .into());
        }
        thread::sleep(Duration::from_millis(10));
    }
}

#[derive(Default)]
struct Limited(Vec<u8>);

impl Write for Limited {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let kept = bytes.len().min(OUTPUT_LIMIT - self.0.len());
        self.0.extend_from_slice(&bytes[..kept]);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
