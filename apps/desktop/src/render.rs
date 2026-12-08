use crate::appearance::{Palette, Theme, mix};
use crate::panes::{Axis, Bounds, Selection};
use crate::tabs::{BAR_HEIGHT, TabBar, Tabs};
use fontdue::{Font, FontSettings, Metrics};
use mmaeterm_pty::Size;
use mmaeterm_terminal::{Cell, Color, Frame};
use std::collections::HashMap;

const TEXT_PX: f32 = 16.0;
const GUTTER: usize = 15;
const FOOTER: usize = 30;
pub fn body(width: usize, height: usize) -> Bounds {
    Bounds {
        x: 0,
        y: BAR_HEIGHT,
        width,
        height: height.saturating_sub(BAR_HEIGHT),
    }
}

pub struct PaneView<'a> {
    pub frame: &'a Frame,
    pub shell: &'a str,
    pub focused: bool,
    pub number: Option<usize>,
    pub selection: Option<Selection>,
    pub found: Option<Selection>,
}
const PALETTE: [u32; 16] = [
    0x202833, 0xff8585, 0x90dba2, 0xf1ce85, 0x92b8fa, 0xdfabec, 0x89ced9, 0xdce4ee, 0x77879a,
    0xffa2a2, 0xaef0bd, 0xffdf9c, 0xabceff, 0xf1c2fc, 0xa1ebef, 0xf7f9fb,
];
const LIGHT_ANSI: [u32; 16] = [
    0x17253a, 0x9e2336, 0x176436, 0x705315, 0x224f9e, 0x763377, 0x096673, 0x53627a, 0x465972,
    0xa52847, 0x10633a, 0x715211, 0x254bab, 0x73317e, 0x086878, 0x253754,
];

pub struct Renderer {
    pub palette: Palette,
    pub pure: bool,
    font: Font,
    bold: Option<Font>,
    italic: Option<Font>,
    cache: HashMap<(char, bool, bool), (Metrics, Vec<u8>)>,
    width: usize,
    height: usize,
    baseline: i32,
}

impl Renderer {
    pub fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let root = std::env::var_os("SystemRoot").ok_or("No se encontró la carpeta de Windows")?;
        let fonts = std::path::PathBuf::from(root).join("Fonts");
        let load = |name: &str| {
            let bytes = std::fs::read(fonts.join(name))
                .map_err(|_| "No se encontró la fuente Consolas del sistema")?;
            Font::from_bytes(bytes, FontSettings::default())
        };
        let font = load("consola.ttf")?;
        let spacing = font
            .horizontal_line_metrics(TEXT_PX)
            .ok_or("No se pudo medir Consolas")?;
        let width = font.metrics('M', TEXT_PX).advance_width.ceil() as usize;
        Ok(Self {
            palette: Theme::default().palette(),
            pure: false,
            font,
            bold: load("consolab.ttf").ok(),
            italic: load("consolai.ttf").ok(),
            cache: HashMap::new(),
            width,
            height: spacing.new_line_size.ceil() as usize + 2,
            baseline: spacing.ascent.ceil() as i32 + 1,
        })
    }

    pub fn size(&self, area: Bounds) -> Size {
        Size {
            cols: (area.width.saturating_sub(GUTTER * 2) / self.width).clamp(1, 400) as u16,
            rows: (area
                .height
                .saturating_sub(GUTTER * 2 + self.footer_height())
                / self.height)
                .clamp(1, 240) as u16,
        }
    }

    fn footer_height(&self) -> usize {
        if self.pure { 0 } else { FOOTER }
    }

    pub fn cell_at(&self, area: Bounds, x: usize, y: usize, clamp: bool) -> Option<usize> {
        let size = self.size(area);
        let (left, top) = (area.x + GUTTER, area.y + GUTTER);
        let col = x.saturating_sub(left) / self.width;
        let row = y.saturating_sub(top) / self.height;
        let cols = usize::from(size.cols);
        let rows = usize::from(size.rows);
        if !clamp && (x < left || y < top || col >= cols || row >= rows || !area.contains(x, y)) {
            return None;
        }
        Some(row.min(rows - 1) * cols + col.min(cols - 1))
    }

    pub fn paint_pane(&mut self, surface: &mut Surface, area: Bounds, pane: PaneView<'_>) {
        if area.width == 0 || area.height < self.footer_height() {
            return;
        }
        let frame = pane.frame;
        self.draw_cells(surface, area, frame, pane.selection, pane.found);
        let footer = area.y + area.height - self.footer_height();
        if let Some((row, col)) = frame.cursor {
            let x = area.x + GUTTER + usize::from(col.min(frame.cols - 1)) * self.width;
            let y = area.y + GUTTER + (usize::from(row) + 1) * self.height - 2;
            if x + self.width <= area.x + area.width && y + 2 <= footer {
                surface.rect(
                    x,
                    y,
                    self.width,
                    2,
                    if pane.focused {
                        self.palette.accent
                    } else {
                        self.palette.muted
                    },
                );
            }
        }

        if self.pure {
            return;
        }
        surface.rect(
            area.x,
            footer,
            area.width,
            1,
            if pane.focused && pane.number.is_some() {
                self.palette.accent
            } else {
                self.palette.border
            },
        );
        let left = pane.number.map_or_else(
            || format!("{}  /  ConPTY", pane.shell),
            |number| format!("{number}  /  {}", pane.shell),
        );
        let right = if frame.scrollback == 0 {
            format!("{} × {}", frame.cols, frame.rows)
        } else {
            format!("Historial +{}", frame.scrollback)
        };
        let left_x = area.x + GUTTER;
        let right_x =
            (area.x + area.width).saturating_sub(GUTTER + right.chars().count() * self.width);
        let max_chars = area.width.saturating_sub(GUTTER * 2) / self.width;
        let shown: String = left.chars().take(max_chars).collect();
        if right_x > left_x + (shown.chars().count() + 1) * self.width {
            self.label(surface, &right, right_x, footer + 5, self.palette.muted);
        }
        self.label(
            surface,
            &shown,
            left_x,
            footer + 5,
            if pane.focused {
                self.palette.text
            } else {
                self.palette.muted
            },
        );
    }

    pub fn paint_divider(
        &mut self,
        surface: &mut Surface,
        area: Bounds,
        axis: Axis,
        dragging: bool,
    ) {
        surface.rect(area.x, area.y, area.width, area.height, self.palette.raised);
        let color = if dragging {
            self.palette.accent
        } else {
            self.palette.muted
        };
        match axis {
            Axis::SideBySide => surface.rect(
                area.x + area.width / 2,
                area.y + area.height.saturating_sub(34) / 2,
                1,
                area.height.min(34),
                color,
            ),
            Axis::Stacked => surface.rect(
                area.x + area.width.saturating_sub(34) / 2,
                area.y + area.height / 2,
                area.width.min(34),
                1,
                color,
            ),
        }
    }

    pub fn paint_tabs(
        &mut self,
        surface: &mut Surface,
        tabs: &Tabs,
        rename: Option<&str>,
        tools: bool,
    ) {
        let Palette {
            background,
            surface: chrome,
            border,
            accent,
            muted,
            text,
            selection,
            ..
        } = self.palette;
        surface.rect(0, 0, surface.width, BAR_HEIGHT, chrome);
        surface.rect(0, BAR_HEIGHT - 1, surface.width, 1, border);
        let bar = TabBar::new(surface.width, tabs.items.len(), tabs.active);
        if let Some(name) = rename {
            self.label(surface, "Nombre:", 16, 10, accent);
            let x = 16 + self.width * 8;
            let room = surface.width.saturating_sub(x + GUTTER) / self.width;
            let visible_name: String = name.chars().take(room.saturating_sub(1)).collect();
            self.label(surface, &visible_name, x, 10, text);
            surface.rect(
                x + visible_name.chars().count() * self.width,
                11,
                2,
                19,
                accent,
            );
            let hint = "Enter guarda   Esc cancela";
            if room > visible_name.chars().count() + hint.len() + 3 {
                self.label(
                    surface,
                    hint,
                    surface.width - GUTTER - hint.len() * self.width,
                    10,
                    muted,
                );
            }
            return;
        }
        for (index, rect) in bar.items() {
            let active = index == tabs.active;
            if active {
                surface.rect(rect.x, 5, rect.width, BAR_HEIGHT - 5, background);
                surface.rect(rect.x, BAR_HEIGHT - 2, rect.width, 2, accent);
            } else {
                surface.rect(rect.x + rect.width.saturating_sub(1), 11, 1, 18, border);
            }
            let close_space = if rect.width >= 62 { 30 } else { 6 };
            let available = rect.width.saturating_sub(close_space + 10) / self.width;
            let title = &tabs.items[index].title;
            let label = if title.chars().count() > available && available != 0 {
                title
                    .chars()
                    .take(available - 1)
                    .chain(['…'])
                    .collect::<String>()
            } else {
                title.chars().take(available).collect()
            };
            self.label(
                surface,
                &label,
                rect.x + 10,
                10,
                if active { text } else { muted },
            );
            if rect.width >= 62 {
                self.label(surface, "×", rect.x + rect.width - 18, 10, muted);
            }
        }
        if let Some(rect) = bar.previous {
            self.label(surface, "‹", rect.x + 9, 10, muted);
        }
        if let Some(rect) = bar.next {
            self.label(surface, "›", rect.x + 9, 10, muted);
        }
        for (region, axis) in bar.split.into_iter().zip([Axis::SideBySide, Axis::Stacked]) {
            if let Some(rect) = region {
                let x = rect.x + 9;
                let y = 13;
                let enabled = tabs.items[tabs.active]
                    .split
                    .is_some_and(|split| split.axis == axis);
                let color = if enabled { accent } else { muted };
                surface.rect(x, y, 16, 1, color);
                surface.rect(x, y + 12, 16, 1, color);
                surface.rect(x, y, 1, 13, color);
                surface.rect(x + 15, y, 1, 13, color);
                match axis {
                    Axis::SideBySide => surface.rect(x + 8, y, 1, 13, color),
                    Axis::Stacked => surface.rect(x, y + 6, 16, 1, color),
                }
            }
        }
        if let Some(rect) = bar.find {
            let label = if rect.width >= 78 { "Buscar" } else { "/" };
            self.label(
                surface,
                label,
                rect.x
                    + rect
                        .width
                        .saturating_sub(label.chars().count() * self.width)
                        / 2,
                10,
                text,
            );
        }
        if let Some(rect) = bar.tools {
            let label = if rect.width >= 132 {
                "Herramientas"
            } else {
                "≡"
            };
            if tools {
                surface.rect(rect.x + 2, 5, rect.width - 4, BAR_HEIGHT - 10, selection);
            }
            self.label(
                surface,
                label,
                rect.x
                    + rect
                        .width
                        .saturating_sub(label.chars().count() * self.width)
                        / 2,
                10,
                if tools { accent } else { text },
            );
        }
        self.label(
            surface,
            "+",
            bar.menu.x + bar.menu.width.saturating_sub(self.width) / 2,
            10,
            accent,
        );
    }

    fn draw_cells(
        &mut self,
        surface: &mut Surface,
        area: Bounds,
        frame: &Frame,
        selection: Option<Selection>,
        found: Option<Selection>,
    ) {
        let cols = usize::from(frame.cols);
        let bottom = area.y + area.height - self.footer_height();
        let (cell_width, cell_height) = (self.width, self.height);
        let position = |index| {
            (
                area.x + GUTTER + index % cols * cell_width,
                area.y + GUTTER + index / cols * cell_height,
            )
        };
        let selected = selection.map(Selection::range);
        let found = found.map(Selection::range);
        let palette = self.palette;
        let style_colors = |index, cell: &Cell| {
            if selected
                .as_ref()
                .is_some_and(|range| range.contains(&index))
                || found.as_ref().is_some_and(|range| range.contains(&index))
            {
                (palette.text, palette.selection)
            } else {
                colors(cell, palette)
            }
        };
        // Paint backgrounds before glyphs so wide characters survive the next cell.
        for (index, cell) in frame.cells.iter().enumerate() {
            let (x, y) = position(index);
            let (_, bg) = style_colors(index, cell);
            if (bg != palette.background
                || cell.background.is_some() && cell.background != Some(Color::Default))
                && x + self.width <= area.x + area.width
                && y + self.height <= bottom
            {
                surface.rect(x, y, self.width, self.height, bg);
            }
        }
        for (index, cell) in frame.cells.iter().enumerate() {
            let (x, y) = position(index);
            let width = self.width * if cell.wide { 2 } else { 1 };
            if x + width > area.x + area.width || y + self.height > bottom {
                continue;
            }
            let (foreground, _) = style_colors(index, cell);
            let style = GlyphStyle {
                color: foreground,
                bold: cell.bold,
                italic: cell.italic,
                width,
            };
            for char in cell.text.chars().filter(|ch| !ch.is_whitespace()) {
                self.glyph(surface, char, (x, y), style);
            }
            let highlighted = found.as_ref().is_some_and(|range| range.contains(&index));
            if cell.underline || highlighted {
                surface.rect(
                    x,
                    y + self.baseline as usize + 2,
                    width,
                    if highlighted { 2 } else { 1 },
                    if highlighted {
                        palette.accent
                    } else {
                        foreground
                    },
                );
            }
        }
    }

    fn label(&mut self, surface: &mut Surface, text: &str, x: usize, y: usize, color: u32) {
        let style = GlyphStyle {
            color,
            bold: false,
            italic: false,
            width: self.width,
        };
        for (i, ch) in text.chars().enumerate() {
            self.glyph(surface, ch, (x + i * self.width, y), style);
        }
    }

    pub(crate) fn clipped_label(
        &mut self,
        surface: &mut Surface,
        text: &str,
        area: Bounds,
        color: u32,
    ) {
        let limit = area.width / self.width;
        let mut text = text
            .chars()
            .map(|ch| if ch.is_control() { ' ' } else { ch });
        let mut shown: Vec<char> = text.by_ref().take(limit).collect();
        if text.next().is_some()
            && let Some(last) = shown.last_mut()
        {
            *last = '…';
        }
        self.label(
            surface,
            &shown.into_iter().collect::<String>(),
            area.x,
            area.y,
            color,
        );
    }

    fn glyph(
        &mut self,
        surface: &mut Surface,
        ch: char,
        (x, y): (usize, usize),
        style: GlyphStyle,
    ) {
        if self.cache.len() >= 2048 {
            self.cache.clear();
        }
        let (metrics, bitmap) = self
            .cache
            .entry((ch, style.bold, style.italic))
            .or_insert_with(|| {
                let font = if style.italic {
                    self.italic.as_ref()
                } else if style.bold {
                    self.bold.as_ref()
                } else {
                    None
                };
                font.unwrap_or(&self.font).rasterize(ch, TEXT_PX)
            });
        let start_x = x as i32 + metrics.xmin;
        let start_y = y as i32 + self.baseline - metrics.height as i32 - metrics.ymin;
        for gy in 0..metrics.height {
            for gx in 0..metrics.width {
                let px = start_x + gx as i32;
                let py = start_y + gy as i32;
                if px < x as i32
                    || px >= (x + style.width) as i32
                    || py < y as i32
                    || py >= (y + self.height) as i32
                {
                    continue;
                }
                surface.blend(
                    px as usize,
                    py as usize,
                    style.color,
                    bitmap[gy * metrics.width + gx],
                );
            }
        }
    }
}

#[derive(Clone, Copy)]
struct GlyphStyle {
    color: u32,
    bold: bool,
    italic: bool,
    width: usize,
}

pub struct Surface {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u32>,
}

impl Surface {
    pub fn clear(&mut self, palette: Palette) {
        if let Some(bottom) = palette.gradient.filter(|_| self.width != 0) {
            let rows = self.height.saturating_sub(1).max(1);
            for (y, row) in self.pixels.chunks_exact_mut(self.width).enumerate() {
                row.fill(mix(palette.background, bottom, y, rows));
            }
        } else {
            self.pixels.fill(palette.background);
        }
    }
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            pixels: vec![Theme::default().palette().background; width * height],
        }
    }

    pub(crate) fn rect(&mut self, x: usize, y: usize, width: usize, height: usize, color: u32) {
        if x >= self.width || y >= self.height {
            return;
        }
        let end = (x + width).min(self.width);
        for row in y..(y + height).min(self.height) {
            self.pixels[row * self.width + x..row * self.width + end].fill(color);
        }
    }

    fn blend(&mut self, x: usize, y: usize, color: u32, alpha: u8) {
        if alpha == 0 || x >= self.width || y >= self.height {
            return;
        }
        let dest = &mut self.pixels[y * self.width + x];
        let alpha = u32::from(alpha);
        let mix = |shift: u32| {
            ((color >> shift & 255u32) * alpha + (*dest >> shift & 255u32) * (255 - alpha)) / 255u32
        };
        *dest = mix(16) << 16 | mix(8) << 8 | mix(0);
    }
}

fn colors(cell: &Cell, palette: Palette) -> (u32, u32) {
    let indexed = if palette.light { &LIGHT_ANSI } else { &PALETTE };
    let fg = color(cell.foreground, palette.text, indexed);
    let bg = color(cell.background, palette.background, indexed);
    if cell.inverse { (bg, fg) } else { (fg, bg) }
}

fn color(color: Option<Color>, default: u32, indexed: &[u32; 16]) -> u32 {
    let rgb = |r: u8, g: u8, b: u8| (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b);
    match color {
        None | Some(Color::Default) => default,
        Some(Color::Rgb(r, g, b)) => rgb(r, g, b),
        Some(Color::Idx(index @ 0..=15)) => indexed[usize::from(index)],
        Some(Color::Idx(index @ 16..=231)) => {
            let index = index - 16;
            let axis = |n| if n == 0 { 0 } else { 55 + 40 * n };
            rgb(axis(index / 36), axis(index / 6 % 6), axis(index % 6))
        }
        Some(Color::Idx(index)) => {
            let gray = 8 + 10 * (index - 232);
            rgb(gray, gray, gray)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mmaeterm_terminal::Terminal;
    use std::io::Write;

    #[test]
    fn paints_indexed_and_rgb_backgrounds_and_clears_cells() {
        let mut terminal = Terminal::new(4, 20);
        let mut renderer = Renderer::new().unwrap();
        let mut surface = Surface::new(450, 300);
        terminal
            .write_all(b"\x1b[48;5;196mX\x1b[48;2;50;130;210mY\x1b[0m\x1b[?25l")
            .unwrap();
        renderer.paint_pane(
            &mut surface,
            body(450, 300),
            PaneView {
                frame: &terminal.frame(),
                shell: "CMD",
                focused: true,
                number: None,
                selection: None,
                found: None,
            },
        );
        let index = (BAR_HEIGHT + GUTTER + renderer.height - 1) * surface.width + GUTTER;
        assert_eq!(surface.pixels[index], 0xff0000);
        assert_eq!(surface.pixels[index + renderer.width], 0x3282d2);
        terminal.write_all(b"\x1b[2J").unwrap();
        surface.clear(renderer.palette);
        renderer.paint_pane(
            &mut surface,
            body(450, 300),
            PaneView {
                frame: &terminal.frame(),
                shell: "CMD",
                focused: true,
                number: None,
                selection: None,
                found: None,
            },
        );
        assert_eq!(surface.pixels[index], renderer.palette.background);
        assert!(terminal.frame().cursor.is_none());
    }
}
