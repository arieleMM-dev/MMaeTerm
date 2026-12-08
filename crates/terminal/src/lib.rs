use std::io::{self, Write};
use std::num::NonZeroU16;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

pub use vt100::Color;
mod search;
pub use search::{Match, Matches};

const HISTORY_ROWS: usize = 512;

#[derive(Clone)]
pub struct Terminal {
    inner: Arc<Inner>,
}

struct Inner {
    parser: Mutex<vt100::Parser>,
    dirty: AtomicBool,
    revision: AtomicU64,
}

#[derive(Default)]
pub struct Cell {
    pub text: String,
    pub foreground: Option<Color>,
    pub background: Option<Color>,
    pub inverse: bool,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub wide: bool,
}

pub struct Frame {
    pub rows: u16,
    pub cols: u16,
    pub cursor: Option<(u16, u16)>,
    pub scrollback: usize,
    pub first_row: usize,
    pub revision: u64,
    pub wrapped: Vec<bool>,
    pub cells: Vec<Cell>,
}

impl Terminal {
    pub fn new(rows: u16, cols: u16) -> Self {
        Self {
            inner: Arc::new(Inner {
                parser: Mutex::new(vt100::Parser::new(
                    nonzero(rows),
                    nonzero(cols),
                    HISTORY_ROWS,
                )),
                dirty: AtomicBool::new(true),
                revision: AtomicU64::new(0),
            }),
        }
    }

    pub fn resize(&self, rows: u16, cols: u16) {
        let mut parser = self.inner.parser.lock().unwrap();
        parser.screen_mut().set_size(nonzero(rows), nonzero(cols));
        self.mark_output();
    }

    pub fn scroll(&self, lines: isize) {
        let mut parser = self.inner.parser.lock().unwrap();
        let screen = parser.screen_mut();
        let next = screen.scrollback().saturating_add_signed(lines);
        screen.set_scrollback(next);
        self.mark_dirty();
    }

    pub fn scroll_to_bottom(&self) {
        let mut parser = self.inner.parser.lock().unwrap();
        if parser.screen().scrollback() != 0 {
            parser.screen_mut().set_scrollback(0);
            self.mark_dirty();
        }
    }

    pub fn bracketed_paste(&self) -> bool {
        self.inner.parser.lock().unwrap().screen().bracketed_paste()
    }

    pub fn application_cursor(&self) -> bool {
        self.inner
            .parser
            .lock()
            .unwrap()
            .screen()
            .application_cursor()
    }

    pub fn alternate_screen(&self) -> bool {
        self.inner
            .parser
            .lock()
            .unwrap()
            .screen()
            .alternate_screen()
    }

    #[must_use]
    pub fn take_dirty(&self) -> bool {
        self.inner.dirty.swap(false, Ordering::AcqRel)
    }

    pub fn frame(&self) -> Frame {
        let parser = self.inner.parser.lock().unwrap();
        let screen = parser.screen();
        let (rows, cols) = screen.size();
        let (rows, cols) = (rows.get(), cols.get());
        let scrollback = screen.scrollback();
        let mut cells = Vec::with_capacity(usize::from(rows) * usize::from(cols));
        for row in 0..rows {
            for col in 0..cols {
                cells.push(
                    screen
                        .cell(row, col)
                        .map_or_else(Cell::default, |cell| Cell {
                            text: cell.contents().into(),
                            foreground: Some(cell.fgcolor()),
                            background: Some(cell.bgcolor()),
                            inverse: cell.inverse(),
                            bold: cell.bold(),
                            italic: cell.italic(),
                            underline: cell.underline(),
                            wide: cell.is_wide(),
                        }),
                );
            }
        }
        Frame {
            rows,
            cols,
            scrollback,
            first_row: screen.scrollback_len().saturating_sub(scrollback),
            revision: self.revision(),
            wrapped: (0..rows).map(|row| screen.row_wrapped(row)).collect(),
            cells,
            cursor: (!screen.hide_cursor() && scrollback == 0).then(|| screen.cursor_position()),
        }
    }

    fn mark_dirty(&self) {
        self.inner.dirty.store(true, Ordering::Release);
    }

    pub fn revision(&self) -> u64 {
        self.inner.revision.load(Ordering::Acquire)
    }

    pub fn same_session(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    fn mark_output(&self) {
        self.inner.revision.fetch_add(1, Ordering::Release);
        self.mark_dirty();
    }
}

fn nonzero(value: u16) -> NonZeroU16 {
    NonZeroU16::new(value).unwrap_or(NonZeroU16::MIN)
}

impl Write for Terminal {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let mut parser = self.inner.parser.lock().unwrap();
        parser.process(bytes);
        self.mark_output();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_fragmented_unicode_and_ansi_attributes() {
        let mut terminal = Terminal::new(4, 12);
        terminal.write_all(b"\x1b[38;2;80;200;160m\xc3").unwrap();
        terminal.write_all(b"\xa1\x1b[0m\r\n\x1b[4mX").unwrap();
        let frame = terminal.frame();
        assert_eq!(frame.cells[0].text, "á");
        assert_eq!(frame.cells[0].foreground, Some(Color::Rgb(80, 200, 160)));
        assert!(frame.cells[12].underline);
        assert_eq!(frame.cursor, Some((1, 1)));
        assert!(terminal.take_dirty());
        assert!(!terminal.take_dirty());
    }

    #[test]
    fn preserves_normal_screen_after_alternate_screen_and_resizes() {
        let mut terminal = Terminal::new(4, 12);
        terminal.write_all(b"NORMAL\x1b[?1049hALT").unwrap();
        assert_eq!(terminal.frame().cells[0].text, "A");
        terminal.write_all(b"\x1b[?1049l").unwrap();
        terminal.resize(5, 20);
        let frame = terminal.frame();
        assert_eq!((frame.rows, frame.cols), (5, 20));
        assert_eq!(frame.cells[0].text, "N");
    }
}
