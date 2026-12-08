use mmaeterm_terminal::Frame;

const SPLITTER: usize = 7;
const MIN_PANE: usize = 120;
pub const INPUT_LIMIT: usize = 16 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Axis {
    SideBySide,
    Stacked,
}

#[derive(Clone, Copy, Default, Debug, Eq, PartialEq)]
pub struct Bounds {
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
}

impl Bounds {
    pub fn contains(self, x: usize, y: usize) -> bool {
        x >= self.x && x < self.x + self.width && y >= self.y && y < self.y + self.height
    }
}

#[derive(Clone, Copy)]
pub struct Split {
    pub axis: Axis,
    pub ratio: u16,
}

impl Split {
    pub fn new(axis: Axis) -> Self {
        Self { axis, ratio: 500 }
    }

    pub fn layout(self, area: Bounds) -> ([Bounds; 2], Bounds) {
        let length = match self.axis {
            Axis::SideBySide => area.width,
            Axis::Stacked => area.height,
        };
        let gap = SPLITTER.min(length.saturating_sub(2));
        let span = length - gap;
        let min = MIN_PANE.min(span / 2);
        let first = (span * usize::from(self.ratio) / 1000).clamp(min, span - min);
        let second = span - first;
        match self.axis {
            Axis::SideBySide => (
                [
                    Bounds {
                        width: first,
                        ..area
                    },
                    Bounds {
                        x: area.x + first + gap,
                        width: second,
                        ..area
                    },
                ],
                Bounds {
                    x: area.x + first,
                    width: gap,
                    ..area
                },
            ),
            Axis::Stacked => (
                [
                    Bounds {
                        height: first,
                        ..area
                    },
                    Bounds {
                        y: area.y + first + gap,
                        height: second,
                        ..area
                    },
                ],
                Bounds {
                    y: area.y + first,
                    height: gap,
                    ..area
                },
            ),
        }
    }

    pub fn adjust(&mut self, area: Bounds, advance: bool) -> bool {
        let divider = self.layout(area).1;
        let move_by = |point: usize, span: usize| {
            let step = (span / 20).max(10);
            if advance {
                point + step
            } else {
                point.saturating_sub(step)
            }
        };
        match self.axis {
            Axis::SideBySide => {
                self.drag(area, move_by(divider.x + divider.width / 2, area.width), 0)
            }
            Axis::Stacked => self.drag(
                area,
                0,
                move_by(divider.y + divider.height / 2, area.height),
            ),
        }
    }

    pub fn drag(&mut self, area: Bounds, x: usize, y: usize) -> bool {
        let (position, start, length) = match self.axis {
            Axis::SideBySide => (x, area.x, area.width),
            Axis::Stacked => (y, area.y, area.height),
        };
        let span = length.saturating_sub(SPLITTER);
        if span < 2 {
            return false;
        }
        let min = MIN_PANE.min(span / 2);
        let point = position
            .saturating_sub(start + SPLITTER / 2)
            .clamp(min, span - min);
        let ratio = (point * 1000 / span).clamp(50, 950) as u16;
        let changed = self.ratio != ratio;
        self.ratio = ratio;
        changed
    }
}

#[derive(Clone, Copy)]
pub struct Selection {
    pub anchor: usize,
    pub end: usize,
}

impl Selection {
    pub fn range(self) -> std::ops::RangeInclusive<usize> {
        self.anchor.min(self.end)..=self.anchor.max(self.end)
    }

    pub fn text(self, frame: &Frame) -> String {
        let cols = usize::from(frame.cols);
        let range = self.range();
        let start = *range.start();
        let end = (*range.end()).min(frame.cells.len().saturating_sub(1));
        if cols == 0 || start > end || end >= frame.cells.len() {
            return String::new();
        }
        let mut text = String::new();
        for row in start / cols..=end / cols {
            let from = start.max(row * cols);
            let to = (end + 1).min((row + 1) * cols);
            let mut line = String::new();
            let mut i = if from > row * cols && frame.cells[from - 1].wide {
                from - 1
            } else {
                from
            };
            while i < to {
                let cell = &frame.cells[i];
                if cell.text.is_empty() {
                    line.push(' ');
                } else {
                    line.push_str(&cell.text);
                }
                i += if cell.wide { 2 } else { 1 };
            }
            let wrapped = row < end / cols && frame.wrapped.get(row).copied().unwrap_or(false);
            if wrapped {
                text.push_str(&line);
            } else {
                text.push_str(line.trim_end());
                if row < end / cols {
                    text.push_str("\r\n");
                }
            }
        }
        text
    }
}

pub struct Paste {
    pub bytes: Vec<u8>,
    pub multiline: bool,
}

impl Paste {
    pub fn from_text(text: &str, bracketed: bool) -> Option<Self> {
        let normalized = text
            .replace("\r\n", "\n")
            .replace(['\r', '\u{0085}', '\u{2028}', '\u{2029}'], "\n");
        let mut bytes = Vec::new();
        let multiline = normalized.contains('\n');
        if bracketed {
            bytes.extend_from_slice(b"\x1b[200~");
        }
        for ch in normalized.chars() {
            match ch {
                '\n' => bytes.push(if bracketed { b'\n' } else { b'\r' }),
                '\t' => bytes.push(if bracketed { b'\t' } else { b' ' }),
                ch if !ch.is_control() => {
                    bytes.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes())
                }
                _ => (),
            }
        }
        if bracketed {
            if bytes.len() == b"\x1b[200~".len() {
                return None;
            }
            bytes.extend_from_slice(b"\x1b[201~");
        }
        (!bytes.is_empty() && bytes.len() <= INPUT_LIMIT).then_some(Self { bytes, multiline })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copying_preserves_wrapped_links_and_separates_explicit_newlines() {
        use std::io::Write;
        let mut terminal = mmaeterm_terminal::Terminal::new(5, 10);
        terminal
            .write_all(b"https://ejemplo.test\r\nC:\\proyecto")
            .unwrap();
        let selection = Selection { anchor: 0, end: 39 };
        assert_eq!(
            selection.text(&terminal.frame()),
            "https://ejemplo.test\r\nC:\\proyecto"
        );
    }
    use mmaeterm_terminal::Terminal;
    use std::io::Write;

    #[test]
    fn divider_preserves_available_space_and_move_limits() {
        let area = Bounds {
            x: 0,
            y: 40,
            width: 960,
            height: 560,
        };
        let mut split = Split::new(Axis::SideBySide);
        assert!(split.drag(area, 640, 250));
        let ([a, b], gap) = split.layout(area);
        assert!(a.width > b.width && b.width >= MIN_PANE);
        assert_eq!(a.width + b.width + gap.width, area.width);
        assert_eq!(a.x + a.width, gap.x);
        assert_eq!(gap.x + gap.width, b.x);
        split.axis = Axis::Stacked;
        split.drag(area, 0, 3000);
        let ([a, b], gap) = split.layout(area);
        assert_eq!(a.height + b.height + gap.height, area.height);
        assert!(b.height >= MIN_PANE);
    }

    #[test]
    fn copying_selection_picks_visible_cells_and_preserves_lines() {
        let mut terminal = Terminal::new(4, 12);
        terminal.write_all(b"alpha\r\nbeta").unwrap();
        let selection = Selection { anchor: 14, end: 2 };
        assert_eq!(selection.text(&terminal.frame()), "pha\r\nbet");
    }

    #[test]
    fn clipboard_input_filters_control_sequences_and_detects_line_breaks() {
        let paste = Paste::from_text("echo test\r\n\x1b[201~echo next\u{2028}", true).unwrap();
        assert!(paste.multiline);
        assert_eq!(
            paste.bytes,
            b"\x1b[200~echo test\n[201~echo next\n\x1b[201~"
        );
        let paste = Paste::from_text("echo test\n", false).unwrap();
        assert!(paste.multiline);
        assert_eq!(paste.bytes, b"echo test\r");
    }
}
