//! Configurable keyboard shortcuts for global actions (including the Ctrl+K palette).

use crate::command_history::atomic_write;
use serde::{Deserialize, Serialize};
use std::env;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::PathBuf;

const VERSION: u32 = 1;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Shortcut {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub key: String,
}

impl Shortcut {
    pub fn default_palette() -> Self {
        Self {
            ctrl: true,
            shift: false,
            alt: false,
            key: "K".into(),
        }
    }

    pub fn parse(spec: &str) -> io::Result<Self> {
        let mut ctrl = false;
        let mut shift = false;
        let mut alt = false;
        let mut key: Option<String> = None;

        for part in spec.split('+').map(str::trim).filter(|p| !p.is_empty()) {
            let upper = part.to_ascii_uppercase();
            match upper.as_str() {
                "CTRL" | "CONTROL" => ctrl = true,
                "SHIFT" => shift = true,
                "ALT" => alt = true,
                _ => {
                    if key.is_some() {
                        return Err(invalid(
                            "Especifica una sola tecla principal (por ejemplo: Ctrl+K o Ctrl+Shift+P).",
                        ));
                    }
                    let normalized = normalize_key(&upper)?;
                    key = Some(normalized);
                }
            }
        }
        let Some(key) = key else {
            return Err(invalid(
                "Falta la tecla principal del atajo (por ejemplo: Ctrl+K).",
            ));
        };
        let is_fn_key = key.starts_with('F') && key.len() >= 2;
        if !ctrl && !alt && !is_fn_key {
            return Err(invalid(
                "El atajo global requiere Ctrl, Alt o una tecla de función (F1–F12).",
            ));
        }
        let shortcut = Self {
            ctrl,
            shift,
            alt,
            key,
        };
        if let Some(conflict) = reserved_conflict(&shortcut) {
            return Err(invalid(&format!(
                "El atajo {} entra en conflicto con una acción reservada ({conflict}).",
                shortcut.display()
            )));
        }
        Ok(shortcut)
    }

    pub fn display(&self) -> String {
        let mut parts = Vec::new();
        if self.ctrl {
            parts.push("Ctrl");
        }
        if self.alt {
            parts.push("Alt");
        }
        if self.shift {
            parts.push("Shift");
        }
        parts.push(&self.key);
        parts.join("+")
    }

    /// Returns the ASCII control byte emitted by Windows WM_CHAR for Ctrl+<A..Z>, if applicable.
    pub fn control_char(&self) -> Option<char> {
        if self.ctrl && !self.alt && self.key.len() == 1 {
            let b = self.key.as_bytes()[0];
            if b.is_ascii_uppercase() {
                return Some((b - b'A' + 1) as char);
            }
        }
        None
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Shortcuts {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default = "Shortcut::default_palette")]
    pub palette: Shortcut,
}

impl Default for Shortcuts {
    fn default() -> Self {
        Self {
            version: VERSION,
            palette: Shortcut::default_palette(),
        }
    }
}

pub fn load() -> Shortcuts {
    let Ok(path) = store_path() else {
        return Shortcuts::default();
    };
    let Ok(file) = File::open(path) else {
        return Shortcuts::default();
    };
    let mut bytes = Vec::new();
    if file.take(32 * 1024 + 1).read_to_end(&mut bytes).is_err() || bytes.len() > 32 * 1024 {
        return Shortcuts::default();
    }
    let Ok(parsed) = serde_json::from_slice::<Shortcuts>(&bytes) else {
        return Shortcuts::default();
    };
    if parsed.version != VERSION || Shortcut::parse(&parsed.palette.display()).is_err() {
        return Shortcuts::default();
    }
    parsed
}

pub fn save(shortcuts: &Shortcuts) -> io::Result<()> {
    Shortcut::parse(&shortcuts.palette.display())?;
    let path = store_path()?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let bytes = serde_json::to_vec_pretty(shortcuts).map_err(io::Error::other)?;
    atomic_write(&path, &bytes)
}

fn normalize_key(upper: &str) -> io::Result<String> {
    if upper.len() == 1 && upper.as_bytes()[0].is_ascii_uppercase() {
        return Ok(upper.to_owned());
    }
    if let Some(num) = upper.strip_prefix('F')
        && let Ok(n) = num.parse::<u8>()
        && (1..=12).contains(&n)
    {
        return Ok(format!("F{n}"));
    }
    Err(invalid(
        "Tecla no soportada para atajo global. Usa una letra A–Z o F1–F12.",
    ))
}

fn reserved_conflict(shortcut: &Shortcut) -> Option<&'static str> {
    if !shortcut.ctrl && !shortcut.shift && !shortcut.alt && shortcut.key == "F11" {
        return Some("Pantalla completa");
    }
    if shortcut.ctrl
        && !shortcut.shift
        && !shortcut.alt
        && matches!(shortcut.key.as_str(), "C" | "D" | "Z")
    {
        return Some("Señal estándar de terminal");
    }
    if shortcut.ctrl && shortcut.shift && !shortcut.alt {
        return match shortcut.key.as_str() {
            "T" => Some("Nueva pestaña"),
            "N" => Some("Selector de shells"),
            "W" => Some("Cerrar pestaña"),
            "R" => Some("Renombrar pestaña"),
            "S" => Some("Guardar workspace"),
            "D" => Some("Dividir paneles laterales"),
            "H" => Some("Dividir paneles apilados"),
            "O" => Some("Cambiar foco de panel"),
            "X" => Some("Cerrar panel"),
            "C" => Some("Copiar selección"),
            "V" => Some("Pegar texto"),
            "U" => Some("Abrir panel Herramientas"),
            "F" => Some("Buscar en la salida"),
            _ => None,
        };
    }
    None
}

fn store_path() -> io::Result<PathBuf> {
    env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .map(|path| path.join("MMaeTerm").join("shortcuts.json"))
        .ok_or_else(|| invalid("LOCALAPPDATA no está disponible."))
}

fn default_version() -> u32 {
    VERSION
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_shortcuts_and_detects_conflicts() {
        let default = Shortcut::parse("ctrl+k").unwrap();
        assert_eq!(default.display(), "Ctrl+K");
        assert_eq!(default.control_char(), Some('\x0b'));

        let custom = Shortcut::parse("Ctrl+Shift+P").unwrap();
        assert_eq!(custom.display(), "Ctrl+Shift+P");

        assert!(Shortcut::parse("K").is_err());
        assert!(Shortcut::parse("Ctrl+C").is_err());
        assert!(Shortcut::parse("Ctrl+Shift+T").is_err());
        assert!(Shortcut::parse("F11").is_err());
    }
}
