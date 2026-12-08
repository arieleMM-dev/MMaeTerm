//! Persistent user library for favorites, snippets, aliases, and frequent commands.

use crate::command_history::{self, atomic_write, fuzzy_score, now_ms};
use serde::{Deserialize, Serialize};
use std::env;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

const VERSION: u32 = 1;
const MAX_ITEMS: usize = 500;
const MAX_STORE_BYTES: u64 = 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Favorite,
    Snippet,
    Alias,
}

impl Kind {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "favorite" | "favorito" | "fav" => Some(Self::Favorite),
            "snippet" | "receta" => Some(Self::Snippet),
            "alias" => Some(Self::Alias),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Favorite => "Favorito",
            Self::Snippet => "Snippet",
            Self::Alias => "Alias",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SavedItem {
    pub name: String,
    pub kind: Kind,
    pub command: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,
    pub created_unix_ms: u64,
    pub updated_unix_ms: u64,
    #[serde(default)]
    pub uses: u32,
}

#[derive(Clone, Debug, Serialize)]
pub struct FrequentItem {
    pub source: &'static str,
    pub title: String,
    pub command: String,
    pub uses: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Store {
    version: u32,
    items: Vec<SavedItem>,
}

impl Default for Store {
    fn default() -> Self {
        Self {
            version: VERSION,
            items: Vec::new(),
        }
    }
}

pub fn save(
    name: &str,
    kind: Kind,
    command: &str,
    description: &str,
    tags: Vec<String>,
    shell: Option<String>,
) -> io::Result<SavedItem> {
    let name = name.trim();
    validate_name(name)?;
    let command = command.trim();
    if command.is_empty() || command.chars().count() > 2048 || command.chars().any(char::is_control)
    {
        return Err(invalid(
            "El comando debe tener de 1 a 2048 caracteres en una sola línea.",
        ));
    }
    let description = description.trim();
    if description.chars().count() > 240 || description.chars().any(char::is_control) {
        return Err(invalid(
            "La descripción debe tener como máximo 240 caracteres sin controles.",
        ));
    }
    let mut clean_tags = Vec::new();
    for tag in tags.into_iter().take(12) {
        let tag = tag.trim().to_ascii_lowercase();
        if tag.is_empty() || tag.len() > 32 || tag.chars().any(char::is_control) {
            return Err(invalid("Etiqueta inválida (máximo 32 caracteres)."));
        }
        if !clean_tags.contains(&tag) {
            clean_tags.push(tag);
        }
    }
    let shell = shell
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    if let Some(shell) = &shell
        && !matches!(shell.as_str(), "cmd" | "powershell" | "pwsh" | "wsl")
    {
        return Err(invalid(
            "Shell desconocido. Usa cmd, powershell, pwsh o wsl.",
        ));
    }

    let mut store = load_store()?;
    let now = now_ms();
    let item = if let Some(existing) = store
        .items
        .iter_mut()
        .find(|item| item.name.eq_ignore_ascii_case(name))
    {
        existing.name = name.to_owned();
        existing.kind = kind;
        existing.command = command.to_owned();
        existing.description = description.to_owned();
        existing.tags = clean_tags;
        existing.shell = shell;
        existing.updated_unix_ms = now;
        existing.clone()
    } else {
        if store.items.len() >= MAX_ITEMS {
            return Err(invalid("Se alcanzó el límite de 500 elementos guardados."));
        }
        let item = SavedItem {
            name: name.to_owned(),
            kind,
            command: command.to_owned(),
            description: description.to_owned(),
            tags: clean_tags,
            shell,
            created_unix_ms: now,
            updated_unix_ms: now,
            uses: 0,
        };
        store.items.push(item.clone());
        item
    };
    save_store(&store)?;
    Ok(item)
}

pub fn list(kind: Option<Kind>, query: Option<&str>) -> io::Result<Vec<SavedItem>> {
    let store = load_store()?;
    let needle = query.map(str::trim).unwrap_or("");
    let mut ranked: Vec<(i32, SavedItem)> = store
        .items
        .into_iter()
        .filter(|item| kind.is_none_or(|wanted| item.kind == wanted))
        .filter_map(|item| {
            if needle.is_empty() {
                return Some((item.uses as i32, item));
            }
            let haystack = format!(
                "{} {} {} {}",
                item.name,
                item.command,
                item.description,
                item.tags.join(" ")
            );
            let score = fuzzy_score(needle, &haystack)?;
            Some((score + (item.uses.min(30) as i32), item))
        })
        .collect();
    ranked.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then(b.1.uses.cmp(&a.1.uses))
            .then(a.1.name.to_lowercase().cmp(&b.1.name.to_lowercase()))
    });
    Ok(ranked.into_iter().map(|(_, item)| item).collect())
}

pub fn get(name: &str) -> io::Result<Option<SavedItem>> {
    let name = name.trim();
    let store = load_store()?;
    Ok(store
        .items
        .into_iter()
        .find(|item| item.name.eq_ignore_ascii_case(name)))
}

pub fn resolve_alias(name: &str) -> io::Result<Option<String>> {
    Ok(get(name)?
        .filter(|item| item.kind == Kind::Alias)
        .map(|item| item.command))
}

pub fn record_use(name: &str) -> io::Result<bool> {
    let mut store = load_store()?;
    if let Some(item) = store
        .items
        .iter_mut()
        .find(|item| item.name.eq_ignore_ascii_case(name.trim()))
    {
        item.uses = item.uses.saturating_add(1);
        item.updated_unix_ms = now_ms();
        save_store(&store)?;
        return Ok(true);
    }
    Ok(false)
}

pub fn remove(name: &str) -> io::Result<bool> {
    let mut store = load_store()?;
    let before = store.items.len();
    store
        .items
        .retain(|item| !item.name.eq_ignore_ascii_case(name.trim()));
    let removed = store.items.len() != before;
    if removed {
        save_store(&store)?;
    }
    Ok(removed)
}

pub fn frequent(cwd: Option<&Path>, limit: usize) -> io::Result<Vec<FrequentItem>> {
    let limit = if limit == 0 { 15 } else { limit.min(100) };
    let mut items = Vec::new();
    for saved in list(None, None)? {
        if saved.uses > 0 || saved.kind == Kind::Favorite {
            items.push(FrequentItem {
                source: saved.kind.label(),
                title: saved.name,
                command: saved.command,
                uses: saved.uses.max(1),
            });
        }
    }
    let history = command_history::search(&command_history::Query {
        cwd: cwd.map(Path::to_path_buf),
        frequent: true,
        limit,
        ..Default::default()
    })?;
    for entry in history {
        if items
            .iter()
            .any(|existing| existing.command == entry.entry.command)
        {
            continue;
        }
        items.push(FrequentItem {
            source: "Historial",
            title: entry.entry.command.clone(),
            command: entry.entry.command,
            uses: entry.entry.count,
        });
    }
    items.sort_by(|a, b| b.uses.cmp(&a.uses).then(a.title.cmp(&b.title)));
    items.truncate(limit);
    Ok(items)
}

fn validate_name(name: &str) -> io::Result<()> {
    if name.is_empty()
        || name.len() > 64
        || name.starts_with('-')
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':' | b'.'))
    {
        return Err(invalid(
            "Usa un nombre de 1 a 64 caracteres alfanuméricos o - _ : . (sin guion inicial).",
        ));
    }
    Ok(())
}

fn store_path() -> io::Result<PathBuf> {
    env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .map(|path| path.join("MMaeTerm").join("library.json"))
        .ok_or_else(|| invalid("LOCALAPPDATA no está disponible."))
}

fn load_store() -> io::Result<Store> {
    let path = store_path()?;
    match File::open(&path) {
        Ok(file) => {
            let mut bytes = Vec::new();
            file.take(MAX_STORE_BYTES + 1).read_to_end(&mut bytes)?;
            if bytes.len() as u64 > MAX_STORE_BYTES {
                return Err(invalid(
                    "La biblioteca de snippets supera el tamaño máximo.",
                ));
            }
            let store: Store = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
            if store.version != VERSION {
                return Err(invalid("Versión de biblioteca incompatible."));
            }
            Ok(store)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Store::default()),
        Err(error) => Err(error),
    }
}

fn save_store(store: &Store) -> io::Result<()> {
    let path = store_path()?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let bytes = serde_json::to_vec_pretty(store).map_err(io::Error::other)?;
    atomic_write(&path, &bytes)
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_names_and_kinds() {
        assert!(validate_name("dev-api").is_ok());
        assert!(validate_name("git:sync_1").is_ok());
        assert!(validate_name("-bad").is_err());
        assert!(validate_name("with space").is_err());
        assert_eq!(Kind::parse("favorito"), Some(Kind::Favorite));
        assert_eq!(Kind::parse("snippet"), Some(Kind::Snippet));
        assert_eq!(Kind::parse("alias"), Some(Kind::Alias));
        assert_eq!(Kind::parse("other"), None);
    }
}
