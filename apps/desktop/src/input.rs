use crate::panes::Axis;
use minifb::{InputCallback, Key};
use mmaeterm_core::keybindings::Shortcut;
use std::cell::RefCell;
use std::rc::Rc;

pub type Events = Rc<RefCell<Vec<Input>>>;
const MAX_PENDING: usize = 16 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Input {
    Text(char),
    Arrow(u8),
    Vt(&'static [u8]),
    Open,
    Menu,
    Close,
    Cycle(bool),
    Rename,
    SaveWorkspace,
    Split(Axis),
    FocusPane,
    AdjustPane(Axis, bool),
    ClosePane,
    Copy,
    Paste,
    Tools,
    Find,
    Palette,
    Fullscreen,
}

pub struct Keyboard {
    events: Events,
    high_surrogate: Option<u16>,
    ctrl: [bool; 2],
    shift: [bool; 2],
    alt: [bool; 2],
    palette_shortcut: Shortcut,
}

impl Keyboard {
    #[cfg(test)]
    pub fn new(events: Events) -> Self {
        Self::with_palette_shortcut(events, Shortcut::default_palette())
    }

    pub fn with_palette_shortcut(events: Events, palette_shortcut: Shortcut) -> Self {
        Self {
            events,
            high_surrogate: None,
            ctrl: [false; 2],
            shift: [false; 2],
            alt: [false; 2],
            palette_shortcut,
        }
    }

    fn emit(&self, event: Input) {
        let mut queue = self.events.borrow_mut();
        if queue.len() < MAX_PENDING {
            queue.push(event);
        }
    }

    fn text(&self, ch: char) {
        let ctrl = self.ctrl.contains(&true);
        let shift = self.shift.contains(&true);
        let alt = self.alt.contains(&true);
        if ctrl == self.palette_shortcut.ctrl
            && shift == self.palette_shortcut.shift
            && alt == self.palette_shortcut.alt
            && self.palette_shortcut.control_char() == Some(ch)
        {
            return;
        }
        // Windows can emit WM_CHAR after a handled WM_KEYDOWN.
        if (ctrl && ch == '\t')
            || (ctrl
                && shift
                && matches!(
                    ch,
                    '\x03'
                        | '\x04'
                        | '\x06'
                        | '\x08'
                        | '\x0e'
                        | '\x0f'
                        | '\x12'
                        | '\x13'
                        | '\x14'
                        | '\x15'
                        | '\x16'
                        | '\x17'
                        | '\x18'
                ))
        {
            return;
        }
        self.emit(Input::Text(ch));
    }
}

impl InputCallback for Keyboard {
    fn add_char(&mut self, code: u32) {
        let high = self.high_surrogate.take();
        match code {
            0xd800..=0xdbff => {
                self.high_surrogate = Some(code as u16);
                if high.is_some() {
                    self.text(char::REPLACEMENT_CHARACTER);
                }
            }
            0xdc00..=0xdfff => {
                let ch = high.and_then(|hi| char::decode_utf16([hi, code as u16]).next()?.ok());
                self.text(ch.unwrap_or(char::REPLACEMENT_CHARACTER));
            }
            _ => {
                if high.is_some() {
                    self.text(char::REPLACEMENT_CHARACTER);
                }
                if let Some(ch) = char::from_u32(code) {
                    self.text(ch);
                }
            }
        }
    }

    fn set_key_state(&mut self, key: Key, down: bool) {
        match key {
            Key::LeftCtrl => self.ctrl[0] = down,
            Key::RightCtrl => self.ctrl[1] = down,
            Key::LeftShift => self.shift[0] = down,
            Key::RightShift => self.shift[1] = down,
            Key::LeftAlt => self.alt[0] = down,
            Key::RightAlt => self.alt[1] = down,
            _ => (),
        }
        if !down {
            return;
        }

        let ctrl = self.ctrl.contains(&true);
        let shift = self.shift.contains(&true);
        let alt = self.alt.contains(&true);
        if matches_shortcut(&self.palette_shortcut, key, ctrl, shift, alt) {
            self.emit(Input::Palette);
            return;
        }
        let event = match (key, ctrl, shift) {
            (Key::D, true, true) => Input::Split(Axis::SideBySide),
            (Key::H, true, true) => Input::Split(Axis::Stacked),
            (Key::O, true, true) => Input::FocusPane,
            (Key::X, true, true) => Input::ClosePane,
            (Key::C, true, true) => Input::Copy,
            (Key::V, true, true) => Input::Paste,
            (Key::T, true, true) => Input::Open,
            (Key::N, true, true) => Input::Menu,
            (Key::W, true, true) => Input::Close,
            (Key::R, true, true) => Input::Rename,
            (Key::S, true, true) => Input::SaveWorkspace,
            (Key::U, true, true) => Input::Tools,
            (Key::F, true, true) => Input::Find,
            (Key::F11, _, _) => Input::Fullscreen,
            (Key::Tab, true, _) => Input::Cycle(!shift),
            (Key::Left, true, true) => Input::AdjustPane(Axis::SideBySide, false),
            (Key::Right, true, true) => Input::AdjustPane(Axis::SideBySide, true),
            (Key::Up, true, true) => Input::AdjustPane(Axis::Stacked, false),
            (Key::Down, true, true) => Input::AdjustPane(Axis::Stacked, true),
            (Key::Up, _, _) => Input::Arrow(b'A'),
            (Key::Down, _, _) => Input::Arrow(b'B'),
            (Key::Right, _, _) => Input::Arrow(b'C'),
            (Key::Left, _, _) => Input::Arrow(b'D'),
            (Key::End, _, _) => Input::Arrow(b'F'),
            (Key::Home, _, _) => Input::Arrow(b'H'),
            (Key::Insert, _, _) => Input::Vt(b"\x1b[2~"),
            (Key::Delete, _, _) => Input::Vt(b"\x1b[3~"),
            (Key::PageUp, _, _) => Input::Vt(b"\x1b[5~"),
            (Key::PageDown, _, _) => Input::Vt(b"\x1b[6~"),
            (Key::F1, _, _) => Input::Vt(b"\x1bOP"),
            (Key::F2, _, _) => Input::Vt(b"\x1bOQ"),
            (Key::F3, _, _) => Input::Vt(b"\x1bOR"),
            (Key::F4, _, _) => Input::Vt(b"\x1bOS"),
            _ => return,
        };
        self.emit(event);
    }
}

fn matches_shortcut(shortcut: &Shortcut, key: Key, ctrl: bool, shift: bool, alt: bool) -> bool {
    if shortcut.ctrl != ctrl || shortcut.shift != shift || shortcut.alt != alt {
        return false;
    }
    key_name(key).is_some_and(|name| name == shortcut.key)
}

fn key_name(key: Key) -> Option<&'static str> {
    Some(match key {
        Key::A => "A",
        Key::B => "B",
        Key::C => "C",
        Key::D => "D",
        Key::E => "E",
        Key::F => "F",
        Key::G => "G",
        Key::H => "H",
        Key::I => "I",
        Key::J => "J",
        Key::K => "K",
        Key::L => "L",
        Key::M => "M",
        Key::N => "N",
        Key::O => "O",
        Key::P => "P",
        Key::Q => "Q",
        Key::R => "R",
        Key::S => "S",
        Key::T => "T",
        Key::U => "U",
        Key::V => "V",
        Key::W => "W",
        Key::X => "X",
        Key::Y => "Y",
        Key::Z => "Z",
        Key::F1 => "F1",
        Key::F2 => "F2",
        Key::F3 => "F3",
        Key::F4 => "F4",
        Key::F5 => "F5",
        Key::F6 => "F6",
        Key::F7 => "F7",
        Key::F8 => "F8",
        Key::F9 => "F9",
        Key::F10 => "F10",
        Key::F11 => "F11",
        Key::F12 => "F12",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tab_shortcuts_do_not_leak_control_bytes_into_the_shell() {
        let events = Events::default();
        let mut keyboard = Keyboard::new(events.clone());
        keyboard.set_key_state(Key::LeftCtrl, true);
        keyboard.set_key_state(Key::LeftShift, true);
        keyboard.set_key_state(Key::T, true);
        keyboard.add_char(0x14);
        keyboard.set_key_state(Key::Tab, true);
        keyboard.add_char(9);
        keyboard.set_key_state(Key::LeftShift, false);
        keyboard.add_char(3);
        assert_eq!(
            *events.borrow(),
            [Input::Open, Input::Cycle(false), Input::Text('\x03')]
        );
    }

    #[test]
    fn palette_shortcut_is_configurable_and_does_not_leak_control_char() {
        let events = Events::default();
        let mut keyboard = Keyboard::new(events.clone());
        keyboard.set_key_state(Key::LeftCtrl, true);
        keyboard.set_key_state(Key::K, true);
        keyboard.add_char(0x0b);
        assert_eq!(*events.borrow(), [Input::Palette]);

        let custom_events = Events::default();
        let mut custom = Keyboard::with_palette_shortcut(
            custom_events.clone(),
            Shortcut::parse("Ctrl+Shift+P").unwrap(),
        );
        custom.set_key_state(Key::LeftCtrl, true);
        custom.set_key_state(Key::K, true);
        custom.add_char(0x0b);
        custom.set_key_state(Key::LeftShift, true);
        custom.set_key_state(Key::P, true);
        custom.add_char(0x10);
        assert_eq!(
            *custom_events.borrow(),
            [Input::Text('\x0b'), Input::Palette]
        );
    }
}
