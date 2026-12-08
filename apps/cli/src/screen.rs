//! Borrowed Windows console handles and alternate-screen input.
#![allow(unsafe_code)]

use crate::console::{ConsoleMode, checked};
use std::io::{self, Write};
use std::ptr;
use winapi::shared::winerror::WAIT_TIMEOUT;
use winapi::um::consoleapi::ReadConsoleInputW;
use winapi::um::shellapi::ShellExecuteW;
use winapi::um::synchapi::WaitForSingleObject;
use winapi::um::winbase::{STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, WAIT_OBJECT_0};
use winapi::um::wincon::{
    CONSOLE_SCREEN_BUFFER_INFO, ENABLE_ECHO_INPUT, ENABLE_EXTENDED_FLAGS, ENABLE_LINE_INPUT,
    ENABLE_MOUSE_INPUT, ENABLE_PROCESSED_INPUT, ENABLE_PROCESSED_OUTPUT, ENABLE_QUICK_EDIT_MODE,
    ENABLE_VIRTUAL_TERMINAL_INPUT, ENABLE_VIRTUAL_TERMINAL_PROCESSING, ENABLE_WINDOW_INPUT,
    FROM_LEFT_1ST_BUTTON_PRESSED, GetConsoleScreenBufferInfo, INPUT_RECORD, KEY_EVENT, MOUSE_EVENT,
    MOUSE_WHEELED, WINDOW_BUFFER_SIZE_EVENT,
};

pub enum Event {
    Key(u16, Option<char>),
    Click(usize, usize),
    Wheel(bool),
    Resize,
    Idle,
}

pub struct Screen {
    input: ConsoleMode,
    output: ConsoleMode,
}

impl Screen {
    pub fn open() -> io::Result<Self> {
        let mut input = ConsoleMode::std_handle(STD_INPUT_HANDLE)?;
        let mut output = ConsoleMode::std_handle(STD_OUTPUT_HANDLE)?;
        input.set(
            (input.original | ENABLE_MOUSE_INPUT | ENABLE_WINDOW_INPUT | ENABLE_EXTENDED_FLAGS)
                & !(ENABLE_PROCESSED_INPUT
                    | ENABLE_LINE_INPUT
                    | ENABLE_ECHO_INPUT
                    | ENABLE_QUICK_EDIT_MODE
                    | ENABLE_VIRTUAL_TERMINAL_INPUT),
        )?;
        output
            .set(output.original | ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING)?;
        let screen = Self { input, output };
        screen.write("\x1b[?1049h\x1b[?25l\x1b[?1000h\x1b[?1006h")?;
        Ok(screen)
    }

    pub fn write(&self, text: &str) -> io::Result<()> {
        let mut stdout = io::stdout().lock();
        stdout.write_all(text.as_bytes())?;
        stdout.flush()
    }

    fn window(&self) -> io::Result<CONSOLE_SCREEN_BUFFER_INFO> {
        // SAFETY: The borrowed output handle is a validated console handle.
        let mut info = unsafe { std::mem::zeroed() };
        checked(unsafe { GetConsoleScreenBufferInfo(self.output.handle, &mut info) })?;
        Ok(info)
    }

    pub fn size(&self) -> io::Result<(usize, usize)> {
        let rect = self.window()?.srWindow;
        Ok((
            (i32::from(rect.Right) - i32::from(rect.Left) + 1).max(1) as usize,
            (i32::from(rect.Bottom) - i32::from(rect.Top) + 1).max(1) as usize,
        ))
    }

    pub fn event(&self) -> io::Result<Event> {
        match unsafe { WaitForSingleObject(self.input.handle, 250) } {
            WAIT_TIMEOUT => return Ok(Event::Idle),
            WAIT_OBJECT_0 => (),
            _ => return Err(io::Error::last_os_error()),
        }
        // SAFETY: Windows initializes a record before its tagged union is read.
        let mut record: INPUT_RECORD = unsafe { std::mem::zeroed() };
        let mut count = 0;
        checked(unsafe { ReadConsoleInputW(self.input.handle, &mut record, 1, &mut count) })?;
        if count == 0 {
            return Ok(Event::Idle);
        }
        match record.EventType {
            KEY_EVENT => {
                let key = unsafe { record.Event.KeyEvent() };
                if key.bKeyDown == 0 {
                    return Ok(Event::Idle);
                }
                let ch = char::from_u32(u32::from(unsafe { *key.uChar.UnicodeChar() }));
                Ok(Event::Key(key.wVirtualKeyCode, ch))
            }
            MOUSE_EVENT => {
                let mouse = unsafe { record.Event.MouseEvent() };
                if mouse.dwEventFlags == MOUSE_WHEELED {
                    return Ok(Event::Wheel(((mouse.dwButtonState >> 16) as i16) < 0));
                }
                if mouse.dwEventFlags == 0
                    && mouse.dwButtonState & FROM_LEFT_1ST_BUTTON_PRESSED != 0
                {
                    let rect = self.window()?.srWindow;
                    let x = mouse.dwMousePosition.X - rect.Left;
                    let y = mouse.dwMousePosition.Y - rect.Top;
                    if x >= 0 && y >= 0 {
                        return Ok(Event::Click(x as usize, y as usize));
                    }
                }
                Ok(Event::Idle)
            }
            WINDOW_BUFFER_SIZE_EVENT => Ok(Event::Resize),
            _ => Ok(Event::Idle),
        }
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = self.write("\x1b[?1006l\x1b[?1000l\x1b[0m\x1b[?25h\x1b[?1049l");
    }
}

pub fn open_http(url: &str) -> io::Result<()> {
    let wide = |value: &str| value.encode_utf16().chain([0]).collect::<Vec<_>>();
    let verb = wide("open");
    let url = wide(url);
    // SAFETY: ShellExecuteW borrows NUL-terminated UTF-16 strings during the call.
    let result = unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            verb.as_ptr(),
            url.as_ptr(),
            ptr::null(),
            ptr::null(),
            1,
        )
    };
    if result as isize <= 32 {
        return Err(io::Error::other("Windows no pudo abrir el navegador."));
    }
    Ok(())
}
