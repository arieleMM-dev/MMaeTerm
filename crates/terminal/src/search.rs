use crate::{Frame, Terminal};
use std::collections::VecDeque;
use std::ops::RangeInclusive;

const MAX_MATCHES: usize = 4096;

pub struct Match {
    start: usize,
    end: usize,
    pub text: String,
}

pub struct Matches {
    pub revision: u64,
    pub total: usize,
    pub entries: VecDeque<Match>,
}

impl Match {
    pub fn visible(&self, frame: &Frame) -> Option<RangeInclusive<usize>> {
        let start = frame.first_row * usize::from(frame.cols);
        let end = start + frame.cells.len().checked_sub(1)?;
        (self.start <= end && self.end >= start)
            .then(|| self.start.max(start) - start..=self.end.min(end) - start)
    }
}

impl Terminal {
    pub fn find(&self, query: &str) -> Matches {
        let needle = query.trim().to_lowercase();
        let mut parser = self.inner.parser.lock().unwrap();
        let mut matches = Matches {
            revision: self.revision(),
            total: 0,
            entries: VecDeque::new(),
        };
        if needle.is_empty() {
            return matches;
        }
        let screen = parser.screen_mut();
        let (height, width) = screen.size();
        let height = usize::from(height.get());
        let width = usize::from(width.get());
        let history = screen.scrollback_len();
        let original_offset = screen.scrollback();
        let mut line = Line::default();
        let count = history + height;
        let mut first = 0;
        while first < count {
            screen.set_scrollback(history.saturating_sub(first));
            let top = history - screen.scrollback();
            let from = first - top;
            for row in from..height {
                let absolute = (top + row) * width;
                for column in 0..width {
                    let cell = screen.cell(row as u16, column as u16);
                    if cell.is_some_and(vt100::Cell::is_wide_continuation) {
                        continue;
                    }
                    let text = cell
                        .map(vt100::Cell::contents)
                        .filter(|text| !text.is_empty())
                        .unwrap_or(" ");
                    let end =
                        absolute + column + usize::from(cell.is_some_and(vt100::Cell::is_wide));
                    line.push(text, absolute + column, end);
                }
                if !screen.row_wrapped(row as u16) || top + row + 1 == count {
                    line.find(&needle, &mut matches);
                    line.clear();
                }
            }
            first = top + height;
        }
        screen.set_scrollback(original_offset);
        matches
    }

    pub fn reveal_match(&self, matches: &Matches, index: usize) -> bool {
        let mut parser = self.inner.parser.lock().unwrap();
        if matches.revision != self.revision() {
            return false;
        }
        let Some(found) = matches.entries.get(index) else {
            return false;
        };
        let screen = parser.screen_mut();
        let (height, width) = screen.size();
        let row = found.start / usize::from(width.get());
        let top = row.saturating_sub(usize::from(height.get()) / 3);
        screen.set_scrollback(screen.scrollback_len().saturating_sub(top));
        self.mark_dirty();
        true
    }
}

#[derive(Default)]
struct Line {
    original: String,
    folded: String,
    cells: Vec<Offset>,
}

struct Offset {
    original: usize,
    folded: usize,
    start: usize,
    end: usize,
}

impl Line {
    fn push(&mut self, text: &str, start: usize, end: usize) {
        self.cells.push(Offset {
            original: self.original.len(),
            folded: self.folded.len(),
            start,
            end,
        });
        self.original.push_str(text);
        if text.is_ascii() {
            self.folded.extend(
                text.bytes()
                    .map(|byte| char::from(byte.to_ascii_lowercase())),
            );
        } else {
            self.folded
                .extend(text.chars().flat_map(char::to_lowercase));
        }
    }

    fn clear(&mut self) {
        self.original.clear();
        self.folded.clear();
        self.cells.clear();
    }

    fn find(&self, needle: &str, matches: &mut Matches) {
        for (start, text) in self.folded.match_indices(needle) {
            let first = self.cells.partition_point(|cell| cell.folded <= start) - 1;
            let after = self
                .cells
                .partition_point(|cell| cell.folded < start + text.len());
            let last = after - 1;
            let end = self
                .cells
                .get(after)
                .map_or(self.original.len(), |offset| offset.original);
            if matches.entries.len() == MAX_MATCHES {
                matches.entries.pop_front();
            }
            matches.total += 1;
            matches.entries.push_back(Match {
                start: self.cells[first].start,
                end: self.cells[last].end,
                text: self.original[self.cells[first].original..end].to_owned(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn searches_retained_output_without_changing_the_view_and_reveals_a_match() {
        let mut terminal = Terminal::new(3, 16);
        terminal
            .write_all("Error antiguo\r\nInicio\r\nDato\r\nERROR reciente\r\nFin".as_bytes())
            .unwrap();
        let before = terminal.frame().scrollback;
        let matches = terminal.find("error");
        assert_eq!(terminal.frame().scrollback, before);
        assert_eq!(matches.total, 2);
        assert_eq!(matches.entries[0].text, "Error");
        assert_eq!(matches.entries[1].text, "ERROR");
        assert!(matches.entries[0].visible(&terminal.frame()).is_none());
        assert!(terminal.reveal_match(&matches, 0));
        assert_eq!(
            matches.entries[0]
                .visible(&terminal.frame())
                .unwrap()
                .count(),
            5
        );
        terminal.write_all(b"!").unwrap();
        assert!(!terminal.reveal_match(&matches, 1));
    }

    #[test]
    fn searches_across_soft_wraps_and_keeps_unicode_cells_aligned() {
        let mut terminal = Terminal::new(5, 12);
        terminal
            .write_all("中 ÁRBOL https://ejemplo.test\r\nfin\r\nseparado".as_bytes())
            .unwrap();
        let matches = terminal.find("árbol https://ejemplo.test");
        assert_eq!(matches.total, 1);
        assert_eq!(matches.entries[0].text, "ÁRBOL https://ejemplo.test");
        assert!(terminal.find("fin separado").entries.is_empty());
        let wide = terminal.find("中");
        assert_eq!(
            wide.entries[0].visible(&terminal.frame()).unwrap().count(),
            2
        );
    }
}
