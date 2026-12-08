use crate::shell::Shell;
use serde::{Deserialize, Serialize};
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_TABS: usize = 12;
const MAX_FILE: u64 = 128 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub version: u32,
    pub name: String,
    pub default_shell: String,
    pub active_tab: usize,
    pub tabs: Vec<TabProfile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktop: Option<DesktopProfile>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TabProfile {
    pub shell: String,
    pub cwd: PathBuf,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub split: Option<SplitProfile>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DesktopProfile {
    pub width: u16,
    pub height: u16,
    pub appearance: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SplitAxis {
    SideBySide,
    Stacked,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SplitProfile {
    pub axis: SplitAxis,
    pub ratio: u16,
    pub focus: usize,
}

impl Profile {
    pub fn new(name: &str, cwd: &Path, shell: &str) -> io::Result<Self> {
        let profile = Self {
            version: 1,
            name: name.to_owned(),
            default_shell: shell.to_owned(),
            active_tab: 0,
            tabs: vec![TabProfile::new(cwd, shell, None)?],
            desktop: None,
        };
        profile.validate()?;
        Ok(profile)
    }

    pub fn validate(&self) -> io::Result<()> {
        profile_name(&self.name)?;
        if self.version != 1 {
            return Err(invalid("Versión de workspace incompatible."));
        }
        if Shell::from_name(&self.default_shell).is_none() {
            return Err(invalid("Shell predeterminado desconocido."));
        }
        if self.tabs.is_empty() || self.tabs.len() > MAX_TABS || self.active_tab >= self.tabs.len()
        {
            return Err(invalid(
                "Un workspace requiere entre 1 y 12 pestañas y un índice activo válido.",
            ));
        }
        for tab in &self.tabs {
            tab.validate()?;
        }
        if let Some(desktop) = &self.desktop
            && (!(360..=7680).contains(&desktop.width)
                || !(240..=4320).contains(&desktop.height)
                || !valid_appearance(&desktop.appearance)
                || desktop.tool.as_ref().is_some_and(|view| {
                    view.is_empty()
                        || view.len() > 24
                        || !view.bytes().all(|byte| byte.is_ascii_lowercase())
                }))
        {
            return Err(invalid("Configuración de ventana inválida."));
        }
        Ok(())
    }
}

impl TabProfile {
    pub fn new(cwd: &Path, shell: &str, title: Option<String>) -> io::Result<Self> {
        let tab = Self {
            shell: shell.to_owned(),
            cwd: std::path::absolute(cwd)?,
            title,
            split: None,
        };
        tab.validate()?;
        if !tab.cwd.is_dir() {
            return Err(invalid("La carpeta de la pestaña no existe."));
        }
        Ok(tab)
    }

    fn validate(&self) -> io::Result<()> {
        if Shell::from_name(&self.shell).is_none() || !self.cwd.is_absolute() {
            return Err(invalid(
                "Cada pestaña requiere un shell reconocido y una ruta absoluta.",
            ));
        }
        if let Some(title) = &self.title
            && (title.trim().is_empty()
                || title.chars().count() > 24
                || title.chars().any(char::is_control))
        {
            return Err(invalid(
                "El título debe tener de 1 a 24 caracteres en una línea.",
            ));
        }
        if self
            .split
            .is_some_and(|split| !(1..1000).contains(&split.ratio) || split.focus > 1)
        {
            return Err(invalid("Distribución de paneles inválida."));
        }
        Ok(())
    }
}

pub fn create(profile: &Profile) -> io::Result<()> {
    profile.validate()?;
    let path = profile_path(&profile.name)?;
    fs::create_dir_all(path.parent().unwrap())?;
    let bytes = encode(profile)?;
    write_new(&path, &bytes)
}

pub fn save(profile: &Profile) -> io::Result<()> {
    profile.validate()?;
    let path = profile_path(&profile.name)?;
    if !path.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "El workspace no existe.",
        ));
    }
    atomic_replace(&path, &encode(profile)?)
}

pub fn load(name: &str) -> io::Result<Profile> {
    let path = profile_path(name)?;
    let profile = read_profile(&path)?;
    if !profile.name.eq_ignore_ascii_case(name) {
        return Err(invalid(
            "El nombre del archivo y del workspace no coinciden.",
        ));
    }
    Ok(profile)
}

pub fn list() -> io::Result<Vec<Profile>> {
    let directory = folder()?;
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut profiles = Vec::new();
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_file()
            && entry.path().extension().is_some_and(|ext| ext == "json")
            && let Some(name) = entry.path().file_stem().and_then(|name| name.to_str())
        {
            profiles.push(load(name)?);
        }
    }
    profiles.sort_by_key(|profile| profile.name.to_ascii_lowercase());
    Ok(profiles)
}

pub fn remove(name: &str) -> io::Result<()> {
    fs::remove_file(profile_path(name)?)?;
    if last()?.is_some_and(|last| last.eq_ignore_ascii_case(name)) {
        fs::remove_file(folder()?.join("last.txt"))?;
    }
    Ok(())
}

pub fn export(name: &str, file: &Path) -> io::Result<()> {
    write_new(file, &encode(&load(name)?)?)
}

pub fn import(file: &Path, name: Option<&str>) -> io::Result<Profile> {
    let mut profile = read_profile(file)?;
    if let Some(name) = name {
        profile.name = name.to_owned();
    }
    create(&profile)?;
    Ok(profile)
}

pub fn record_last(name: &str) -> io::Result<()> {
    load(name)?;
    let directory = folder()?;
    fs::create_dir_all(&directory)?;
    atomic_replace(&directory.join("last.txt"), name.as_bytes())
}

pub fn last() -> io::Result<Option<String>> {
    let bytes = match read_limited(&folder()?.join("last.txt"), 128) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let name = String::from_utf8(bytes).map_err(io::Error::other)?;
    profile_name(&name)?;
    Ok(Some(name))
}

fn folder() -> io::Result<PathBuf> {
    Ok(data_folder()?.join("workspaces"))
}

fn data_folder() -> io::Result<PathBuf> {
    env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .map(|path| path.join("MMaeTerm"))
        .ok_or_else(|| invalid("LOCALAPPDATA no está disponible."))
}

pub fn read_appearance() -> io::Result<String> {
    String::from_utf8(read_limited(&data_folder()?.join("appearance.txt"), 64)?)
        .map_err(io::Error::other)
}

pub fn save_appearance(name: &str) -> io::Result<()> {
    if !valid_appearance(name) {
        return Err(invalid("Nombre de tema inválido."));
    }
    let folder = data_folder()?;
    fs::create_dir_all(&folder)?;
    atomic_replace(&folder.join("appearance.txt"), name.as_bytes())
}

fn valid_appearance(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && !name.chars().any(char::is_control)
}

fn profile_path(name: &str) -> io::Result<PathBuf> {
    profile_name(name)?;
    Ok(folder()?.join(format!("{}.json", name.to_ascii_lowercase())))
}

fn profile_name(name: &str) -> io::Result<()> {
    let reserved = name.to_ascii_uppercase();
    let device = matches!(reserved.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((reserved.starts_with("COM") || reserved.starts_with("LPT"))
            && reserved.len() == 4
            && reserved.as_bytes()[3].is_ascii_digit());
    if name.is_empty()
        || name.len() > 48
        || device
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Err(invalid(
            "Usa un nombre de workspace de 1 a 48 letras, números, guiones o guiones bajos.",
        ));
    }
    Ok(())
}

fn read_profile(path: &Path) -> io::Result<Profile> {
    let bytes = read_limited(path, MAX_FILE)?;
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
    let profile: Profile = serde_json::from_slice(bytes).map_err(io::Error::other)?;
    profile.validate()?;
    Ok(profile)
}

fn encode(profile: &Profile) -> io::Result<Vec<u8>> {
    serde_json::to_vec_pretty(profile).map_err(io::Error::other)
}

fn read_limited(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(invalid("El archivo supera el tamaño de un workspace."));
    }
    Ok(bytes)
}

fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    let result = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    if result.is_err() {
        let _ = fs::remove_file(path);
    }
    result
}

fn atomic_replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_nanos();
    let tmp = path.with_extension(format!("{}-{time}.tmp", std::process::id()));
    write_new(&tmp, bytes)?;
    let result = fs::rename(&tmp, path);
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_profiles_and_desktop_layouts_are_compatible() {
        let legacy = r#"{"version":1,"name":"dev","default_shell":"cmd","active_tab":0,"tabs":[{"shell":"cmd","cwd":"C:\\dev"}]}"#;
        let mut profile: Profile = serde_json::from_str(legacy).unwrap();
        profile.validate().unwrap();
        assert!(profile.desktop.is_none());
        assert!(profile.tabs[0].split.is_none());
        profile.desktop = Some(DesktopProfile {
            width: 1080,
            height: 720,
            appearance: "Órbita Azul|7ea5f3".into(),
            tool: Some("workspaces".into()),
        });
        let split = SplitProfile {
            axis: SplitAxis::Stacked,
            ratio: 630,
            focus: 1,
        };
        profile.tabs[0].split = Some(split);
        let mut restored: Profile = serde_json::from_slice(&encode(&profile).unwrap()).unwrap();
        restored.validate().unwrap();
        assert_eq!(restored.tabs[0].split, Some(split));
        let desktop = restored.desktop.as_mut().unwrap();
        assert_eq!(desktop.appearance, "Órbita Azul|7ea5f3");
        desktop.width = 0;
        assert!(restored.validate().is_err());
        profile.tabs[0].split.as_mut().unwrap().focus = 2;
        assert!(profile.validate().is_err());
    }
}
