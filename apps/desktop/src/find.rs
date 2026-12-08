use crate::input::Input;
use crate::panes::{Bounds, Selection};
use crate::render::{Renderer, Surface};
use minifb::Window;
use mmaeterm_core::commands;
use mmaeterm_terminal::{Frame, Matches, Terminal};
use std::time::{Duration, Instant};

pub const HEIGHT: usize = 40;

pub struct Find {
    terminal: Terminal,
    input: commands::Input,
    results: Option<Matches>,
    selected: usize,
    pending: Option<Instant>,
    notice: String,
}

#[derive(Clone, Copy)]
enum Action {
    Previous,
    Next,
    Copy,
    Close,
}

impl Find {
    pub fn new(terminal: Terminal, query: String) -> Self {
        let mut find = Self {
            terminal,
            input: commands::Input::new(query),
            results: None,
            selected: 0,
            pending: None,
            notice: String::new(),
        };
        find.schedule();
        find
    }

    pub fn query(&self) -> &str {
        &self.input.text
    }

    pub fn follow(&mut self, terminal: &Terminal) -> bool {
        if self.terminal.same_session(terminal) {
            return false;
        }
        self.terminal = terminal.clone();
        self.schedule();
        true
    }

    fn schedule(&mut self) {
        self.results = None;
        self.notice.clear();
        self.pending = (!self.input.text.trim().is_empty())
            .then(|| Instant::now() + Duration::from_millis(100));
    }

    fn search(&mut self) {
        self.pending = None;
        let results = self.terminal.find(&self.input.text);
        self.selected = results.entries.len().saturating_sub(1);
        self.terminal.reveal_match(&results, self.selected);
        self.results = Some(results);
    }

    pub fn update(&mut self) -> bool {
        if self
            .pending
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            self.search();
            true
        } else {
            false
        }
    }

    fn valid(&self) -> Option<&Matches> {
        self.results
            .as_ref()
            .filter(|results| results.revision == self.terminal.revision())
    }

    fn current_text(&self) -> Option<&str> {
        self.valid()?
            .entries
            .get(self.selected)
            .map(|found| found.text.as_str())
    }

    fn navigate(&mut self, next: bool) {
        self.notice.clear();
        if self.valid().is_none() {
            self.search();
            return;
        }
        let Some(results) = &self.results else {
            return;
        };
        if results.entries.is_empty() {
            return;
        }
        let count = results.entries.len();
        self.selected = if next {
            (self.selected + 1) % count
        } else {
            (self.selected + count - 1) % count
        };
        self.terminal.reveal_match(results, self.selected);
    }

    pub fn highlight(&self, frame: &Frame) -> Option<Selection> {
        let results = self
            .results
            .as_ref()
            .filter(|results| results.revision == frame.revision)?;
        let span = results.entries.get(self.selected)?.visible(frame)?;
        Some(Selection {
            anchor: *span.start(),
            end: *span.end(),
        })
    }

    /// Returns true if the bar should close.
    pub fn key(&mut self, input: Input, window: &Window) -> bool {
        match input {
            Input::Text('\x1b') => return true,
            Input::Arrow(b'A') => self.navigate(false),
            Input::Text('\r') | Input::Arrow(b'B') | Input::Vt(b"\x1bOR") => self.navigate(true),
            Input::Copy => self.copy(window),
            Input::Paste => match crate::native::clipboard_text(window) {
                Ok(Some(text)) => {
                    for ch in text.lines().next().unwrap_or("").chars().take(512) {
                        self.input.key(0, Some(ch));
                    }
                    self.schedule();
                }
                Ok(None) => (),
                Err(error) => self.notice = error.to_string(),
            },
            input => {
                let edited = match input {
                    Input::Arrow(b'D') => self.input.key(0x25, None),
                    Input::Arrow(b'C') => self.input.key(0x27, None),
                    Input::Arrow(b'H') => self.input.key(0x24, None),
                    Input::Arrow(b'F') => self.input.key(0x23, None),
                    Input::Text('\x08' | '\x7f') => self.input.key(0x08, None),
                    Input::Vt(b"\x1b[3~") => self.input.key(0x2e, None),
                    Input::Text(ch) => self.input.key(0, Some(ch)),
                    _ => false,
                };
                if edited {
                    let text_changed = !matches!(input, Input::Arrow(_));
                    if text_changed {
                        self.schedule();
                    }
                }
            }
        }
        false
    }

    pub fn click(&mut self, area: Bounds, x: usize, y: usize, window: &Window) -> bool {
        if let Some((_, _, action)) = layout(area)
            .into_iter()
            .find(|(bounds, _, _)| bounds.contains(x, y))
        {
            match action {
                Action::Previous => self.navigate(false),
                Action::Next => self.navigate(true),
                Action::Copy => self.copy(window),
                Action::Close => return true,
            }
        }
        false
    }

    fn copy(&mut self, window: &Window) {
        if let Some(value) = self.current_text() {
            self.notice = crate::native::set_clipboard_text(window, value).map_or_else(
                |error| error.to_string(),
                |()| "Coincidencia copiada".into(),
            );
        }
    }

    fn status(&self) -> String {
        if !self.notice.is_empty() {
            return self.notice.clone();
        }
        if let Some(results) = self.valid() {
            if results.total == 0 {
                return "Sin coincidencias".into();
            }
            let offset = results.total - results.entries.len();
            return format!("{} / {}", offset + self.selected + 1, results.total);
        }
        if self.results.is_some() {
            "Salida nueva · Enter".into()
        } else if self.pending.is_some() {
            "Buscando…".into()
        } else {
            "Enter siguiente".into()
        }
    }

    pub fn paint(&self, renderer: &mut Renderer, surface: &mut Surface, area: Bounds) {
        let palette = renderer.palette;
        surface.rect(area.x, area.y, area.width, area.height, palette.surface);
        let controls = layout(area);
        let right = controls.first().map_or(area.width, |(first, _, _)| first.x);
        let status_width = if right >= 430 {
            210
        } else if right >= 270 {
            110
        } else {
            0
        };
        let input = Bounds {
            x: 12,
            y: area.y + 4,
            width: right.saturating_sub(22 + status_width),
            height: 30,
        };
        surface.rect(
            input.x,
            input.y,
            input.width,
            input.height,
            palette.background,
        );
        surface.rect(
            input.x,
            input.y + input.height - 2,
            input.width,
            2,
            palette.accent,
        );
        let text = if self.input.text.is_empty() {
            "Buscar en la salida │".into()
        } else {
            self.input.display(input.width.saturating_sub(20) / 10)
        };
        renderer.clipped_label(
            surface,
            &text,
            Bounds {
                x: input.x + 8,
                y: input.y + 4,
                width: input.width.saturating_sub(14),
                ..input
            },
            palette.text,
        );
        if status_width != 0 {
            renderer.clipped_label(
                surface,
                &self.status(),
                Bounds {
                    x: input.x + input.width + 10,
                    y: area.y + 9,
                    width: status_width,
                    height: 24,
                },
                palette.muted,
            );
        }
        for (bounds, text, _) in controls {
            surface.rect(
                bounds.x,
                bounds.y,
                bounds.width.saturating_sub(3),
                bounds.height,
                palette.raised,
            );
            renderer.clipped_label(
                surface,
                text,
                Bounds {
                    x: bounds.x + 9,
                    y: bounds.y + 4,
                    width: bounds.width.saturating_sub(12),
                    ..bounds
                },
                palette.text,
            );
        }
    }
}

fn layout(area: Bounds) -> Vec<(Bounds, &'static str, Action)> {
    let copy = area.width >= 370;
    let mut x = area.width.saturating_sub(if copy { 175 } else { 111 });
    let mut controls = Vec::new();
    for (title, width, action) in [
        ("‹", 34, Action::Previous),
        ("›", 34, Action::Next),
        ("Copiar", 64, Action::Copy),
        ("×", 34, Action::Close),
    ] {
        if matches!(action, Action::Copy) && !copy {
            continue;
        }
        controls.push((
            Bounds {
                x,
                y: area.y + 4,
                width,
                height: 30,
            },
            title,
            action,
        ));
        x += width;
    }
    controls
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn navigates_from_recent_to_retained_and_copies_the_active_match() {
        let mut terminal = Terminal::new(3, 24);
        terminal
            .write_all(b"FIRST error\r\na\r\nb\r\nc\r\nLAST ERROR")
            .unwrap();
        let mut find = Find::new(terminal.clone(), "error".into());
        find.search();
        assert_eq!(find.current_text(), Some("ERROR"));
        find.navigate(false);
        assert_eq!(find.current_text(), Some("error"));
        assert!(find.highlight(&terminal.frame()).is_some());
        find.navigate(true);
        assert_eq!(find.current_text(), Some("ERROR"));
    }
}
