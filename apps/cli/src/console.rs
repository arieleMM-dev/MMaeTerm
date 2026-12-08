//! Native Windows console adapter. FFI is limited to borrowed console handles
//! and fixed buffers initialized before they are passed to Win32.
#![allow(unsafe_code)]

use mmaeterm_core::shell::Shell;
use mmaeterm_pty::{Session, SessionResult, Size};
use std::io::{self, Write};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};
use winapi::shared::winerror::WAIT_TIMEOUT;
use winapi::um::consoleapi::{GetConsoleMode, ReadConsoleInputW, SetConsoleMode};
use winapi::um::libloaderapi::{LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories};
use winapi::um::processenv::GetStdHandle;
use winapi::um::synchapi::WaitForSingleObject;
use winapi::um::winbase::{STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, WAIT_OBJECT_0};
use winapi::um::wincon::{
    CONSOLE_SCREEN_BUFFER_INFO, DISABLE_NEWLINE_AUTO_RETURN, ENABLE_ECHO_INPUT,
    ENABLE_EXTENDED_FLAGS, ENABLE_LINE_INPUT, ENABLE_MOUSE_INPUT, ENABLE_PROCESSED_INPUT,
    ENABLE_PROCESSED_OUTPUT, ENABLE_QUICK_EDIT_MODE, ENABLE_VIRTUAL_TERMINAL_INPUT,
    ENABLE_VIRTUAL_TERMINAL_PROCESSING, ENABLE_WINDOW_INPUT, GetConsoleScreenBufferInfo,
    INPUT_RECORD, KEY_EVENT,
};
use winapi::um::winnt::HANDLE;

const POLL: Duration = Duration::from_millis(50);
const WIN32_INPUT_ON: &[u8] = b"\x1b[?9001h";
const WIN32_INPUT_OFF: &[u8] = b"\x1b[?9001l";

pub fn restrict_dll_search() -> io::Result<()> {
    // SAFETY: Use the documented system-directory flag with no pointers.
    // The ConPTY dependency dynamically opens its Windows backend.
    checked(unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) })
}

pub fn run(shell: Shell, directory: Option<&Path>) -> SessionResult<i32> {
    restrict_dll_search()?;
    let mut console = Console::open()?;
    let mut size = console.size()?;
    let mut session = Session::spawn(
        &shell.executable()?,
        shell.args(),
        directory,
        size,
        ConsoleOutput::default(),
    )?;
    let startup = Instant::now();
    let mut pending = None;
    loop {
        if let Some(status) = session.try_wait()? {
            session.finish()?;
            return Ok(status as i32);
        }
        if session.output_closed() {
            session.finish()?;
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "ConPTY cerró la salida antes de que terminara el shell",
            )
            .into());
        }
        if !session.ready() && startup.elapsed() >= Duration::from_secs(10) {
            return Err(
                io::Error::new(io::ErrorKind::TimedOut, "ConPTY no completó el inicio").into(),
            );
        }

        let next_size = console.size()?;
        if size != next_size {
            session.resize(next_size)?;
            size = next_size;
        }

        if let Some(bytes) = pending.take() {
            pending = session.try_send(bytes)?;
            if pending.is_some() {
                thread::sleep(POLL);
            }
        } else {
            pending = console.read_input()?;
        }
    }
}

struct Console {
    input: ConsoleMode,
    output: ConsoleMode,
    records: [INPUT_RECORD; 32],
}

impl Console {
    fn open() -> io::Result<Self> {
        let mut input = ConsoleMode::std_handle(STD_INPUT_HANDLE)?;
        let mut output = ConsoleMode::std_handle(STD_OUTPUT_HANDLE)?;
        input.set(
            (input.original | ENABLE_WINDOW_INPUT | ENABLE_EXTENDED_FLAGS)
                & !(ENABLE_PROCESSED_INPUT
                    | ENABLE_LINE_INPUT
                    | ENABLE_ECHO_INPUT
                    | ENABLE_QUICK_EDIT_MODE
                    | ENABLE_VIRTUAL_TERMINAL_INPUT
                    | ENABLE_MOUSE_INPUT),
        )?;
        output.set(
            output.original
                | ENABLE_PROCESSED_OUTPUT
                | ENABLE_VIRTUAL_TERMINAL_PROCESSING
                | DISABLE_NEWLINE_AUTO_RETURN,
        )?;
        // SAFETY: An all-zero INPUT_RECORD is valid storage. Windows initializes
        // the records returned by ReadConsoleInputW.
        let records = unsafe { std::mem::zeroed() };

        Ok(Self {
            input,
            output,
            records,
        })
    }

    fn size(&self) -> io::Result<Size> {
        // SAFETY: The struct contains only integers. The output handle is a
        // borrowed console handle validated by GetConsoleMode.
        let mut info: CONSOLE_SCREEN_BUFFER_INFO = unsafe { std::mem::zeroed() };
        checked(unsafe { GetConsoleScreenBufferInfo(self.output.handle, &mut info) })?;
        let window = info.srWindow;
        let cols = i32::from(window.Right) - i32::from(window.Left) + 1;
        let rows = i32::from(window.Bottom) - i32::from(window.Top) + 1;
        Ok(Size {
            cols: cols.clamp(1, 32767) as u16,
            rows: rows.clamp(1, 32767) as u16,
        })
    }

    fn read_input(&mut self) -> io::Result<Option<Vec<u8>>> {
        // SAFETY: The handle remains valid for this adapter's lifetime.
        match unsafe { WaitForSingleObject(self.input.handle, POLL.as_millis() as u32) } {
            WAIT_TIMEOUT => return Ok(None),
            WAIT_OBJECT_0 => (),
            _ => return Err(io::Error::last_os_error()),
        }
        let mut count = 0;
        // SAFETY: The writable array can hold the number of records requested.
        checked(unsafe {
            ReadConsoleInputW(
                self.input.handle,
                self.records.as_mut_ptr(),
                self.records.len() as u32,
                &mut count,
            )
        })?;

        let mut bytes = Vec::new();
        for record in &self.records[..count as usize] {
            if record.EventType != KEY_EVENT {
                continue;
            }
            // SAFETY: EventType identifies the active union member. UnicodeChar
            // is the character returned by the wide input API.
            let key = unsafe { record.Event.KeyEvent() };
            let character = unsafe { *key.uChar.UnicodeChar() };
            // Preserve modifiers, repeat counts and UTF-16 code units in
            // Microsoft's Win32 input mode protocol for ConPTY.
            write!(
                bytes,
                "\x1b[{};{};{};{};{};{}_",
                key.wVirtualKeyCode,
                key.wVirtualScanCode,
                character,
                u8::from(key.bKeyDown != 0),
                key.dwControlKeyState,
                key.wRepeatCount,
            )?;
        }
        Ok((!bytes.is_empty()).then_some(bytes))
    }
}

impl Drop for Console {
    fn drop(&mut self) {
        // Restore attributes and cursor visibility while VT output is enabled.
        let _ = io::stdout().write_all(b"\x1b[0m\x1b[?25h");
        let _ = io::stdout().flush();
    }
}

pub(crate) struct ConsoleMode {
    pub(crate) handle: HANDLE,
    pub(crate) original: u32,
}

impl ConsoleMode {
    pub(crate) fn std_handle(which: u32) -> io::Result<Self> {
        // SAFETY: The selector is a standard handle constant, and a successful
        // GetConsoleMode ensures the borrowed handle belongs to a console.
        let handle = unsafe { GetStdHandle(which) };
        let mut original = 0;
        if unsafe { GetConsoleMode(handle, &mut original) } == 0 {
            return Err(io::Error::other(
                "Se requiere una terminal de Windows con entrada y salida de consola",
            ));
        }
        Ok(Self { handle, original })
    }

    pub(crate) fn set(&mut self, mode: u32) -> io::Result<()> {
        // SAFETY: The borrowed handle was validated when this guard was created.
        checked(unsafe { SetConsoleMode(self.handle, mode) })
    }
}

impl Drop for ConsoleMode {
    fn drop(&mut self) {
        let _ = self.set(self.original);
    }
}

pub(crate) fn checked(value: i32) -> io::Result<()> {
    if value == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[derive(Default)]
struct ConsoleOutput {
    control_tail: Vec<u8>,
    utf8_tail: Vec<u8>,
}

impl Write for ConsoleOutput {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let mut raw = std::mem::take(&mut self.control_tail);
        raw.extend_from_slice(bytes);
        let mut text = std::mem::take(&mut self.utf8_tail);
        let mut rest = raw.as_slice();
        // The adapter encodes these events itself. Do not change host input mode.
        while !rest.is_empty() {
            if rest.starts_with(WIN32_INPUT_ON) || rest.starts_with(WIN32_INPUT_OFF) {
                rest = &rest[WIN32_INPUT_ON.len()..];
            } else if WIN32_INPUT_ON.starts_with(rest) || WIN32_INPUT_OFF.starts_with(rest) {
                self.control_tail.extend_from_slice(rest);
                break;
            } else {
                text.push(rest[0]);
                rest = &rest[1..];
            }
        }

        let mut remaining = text.as_slice();
        let mut stdout = io::stdout().lock();
        while !remaining.is_empty() {
            match std::str::from_utf8(remaining) {
                Ok(valid) => {
                    stdout.write_all(valid.as_bytes())?;
                    break;
                }
                Err(err) => {
                    let (valid, invalid) = remaining.split_at(err.valid_up_to());
                    stdout.write_all(valid)?;
                    match err.error_len() {
                        Some(length) => {
                            stdout.write_all("�".as_bytes())?;
                            remaining = &invalid[length..];
                        }
                        None => {
                            self.utf8_tail.extend_from_slice(invalid);
                            break;
                        }
                    }
                }
            }
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        io::stdout().flush()
    }
}
