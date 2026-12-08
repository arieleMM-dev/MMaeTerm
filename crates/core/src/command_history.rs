//! Persistent command history with opt-out controls, secret filtering, and fuzzy search.

use crate::process_control;
use serde::{Deserialize, Serialize};
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const VERSION: u32 = 1;
const MAX_ENTRIES: usize = 2000;
const MAX_STORE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_COMMAND_CHARS: usize = 2048;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub ignore_leading_space: bool,
    #[serde(default = "default_true")]
    pub ignore_secrets: bool,
    #[serde(default)]
    pub ignore_patterns: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: VERSION,
            enabled: true,
            ignore_leading_space: true,
            ignore_secrets: true,
            ignore_patterns: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry {
    pub id: u64,
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,
    pub timestamp_unix_ms: u64,
    pub count: u32,
    #[serde(default)]
    pub pinned: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Store {
    version: u32,
    next_id: u64,
    entries: Vec<Entry>,
}

impl Default for Store {
    fn default() -> Self {
        Self {
            version: VERSION,
            next_id: 1,
            entries: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Query {
    pub text: Option<String>,
    pub cwd: Option<PathBuf>,
    pub shell: Option<String>,
    pub since_unix_ms: Option<u64>,
    pub frequent: bool,
    pub limit: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct Match {
    pub entry: Entry,
    pub score: i32,
}

#[derive(Clone, Debug, Serialize)]
pub struct RecordOutcome {
    pub recorded: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry: Option<Entry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skipped_reason: Option<&'static str>,
}

pub fn load_settings() -> io::Result<Settings> {
    let path = settings_path()?;
    match File::open(&path) {
        Ok(file) => {
            let mut bytes = Vec::new();
            file.take(64 * 1024 + 1).read_to_end(&mut bytes)?;
            if bytes.len() > 64 * 1024 {
                return Err(invalid(
                    "Archivo de configuración de historial demasiado grande.",
                ));
            }
            let mut settings: Settings =
                serde_json::from_slice(&bytes).map_err(io::Error::other)?;
            if settings.version != VERSION {
                return Err(invalid(
                    "Versión de configuración de historial incompatible.",
                ));
            }
            settings.ignore_patterns.truncate(64);
            Ok(settings)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(error) => Err(error),
    }
}

pub fn save_settings(settings: &Settings) -> io::Result<()> {
    if settings.ignore_patterns.len() > 64 {
        return Err(invalid("Demasiados patrones de exclusión (máximo 64)."));
    }
    for pattern in &settings.ignore_patterns {
        if pattern.trim().is_empty()
            || pattern.chars().count() > 120
            || pattern.chars().any(char::is_control)
        {
            return Err(invalid(
                "Cada patrón de exclusión debe tener de 1 a 120 caracteres sin controles.",
            ));
        }
    }
    let path = settings_path()?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let bytes = serde_json::to_vec_pretty(settings).map_err(io::Error::other)?;
    atomic_write(&path, &bytes)
}

pub fn record(
    raw_command: &str,
    cwd: Option<&Path>,
    shell: Option<&str>,
) -> io::Result<RecordOutcome> {
    if env::var("MMAETERM_HISTORY")
        .ok()
        .is_some_and(|v| matches!(v.trim(), "0" | "false" | "off" | "FALSE" | "OFF"))
    {
        return Ok(RecordOutcome {
            recorded: false,
            entry: None,
            skipped_reason: Some("disabled_by_env"),
        });
    }
    let settings = load_settings()?;
    if !settings.enabled {
        return Ok(RecordOutcome {
            recorded: false,
            entry: None,
            skipped_reason: Some("disabled"),
        });
    }
    if settings.ignore_leading_space && raw_command.starts_with(char::is_whitespace) {
        return Ok(RecordOutcome {
            recorded: false,
            entry: None,
            skipped_reason: Some("leading_space"),
        });
    }
    let command = raw_command.trim();
    if command.is_empty() {
        return Ok(RecordOutcome {
            recorded: false,
            entry: None,
            skipped_reason: Some("empty"),
        });
    }
    if command.chars().count() > MAX_COMMAND_CHARS || command.chars().any(char::is_control) {
        return Ok(RecordOutcome {
            recorded: false,
            entry: None,
            skipped_reason: Some("invalid_chars_or_length"),
        });
    }
    let lower = command.to_ascii_lowercase();
    if settings.ignore_patterns.iter().any(|pattern| {
        let needle = pattern.trim().to_ascii_lowercase();
        !needle.is_empty() && lower.contains(&needle)
    }) {
        return Ok(RecordOutcome {
            recorded: false,
            entry: None,
            skipped_reason: Some("excluded_pattern"),
        });
    }
    if settings.ignore_secrets && contains_secret(command) {
        return Ok(RecordOutcome {
            recorded: false,
            entry: None,
            skipped_reason: Some("contains_secret"),
        });
    }

    let normalized_cwd = cwd.and_then(|path| {
        fs::canonicalize(path)
            .ok()
            .or_else(|| path.is_absolute().then(|| path.to_path_buf()))
    });
    let normalized_shell = shell
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 32 && !s.chars().any(char::is_control))
        .map(str::to_ascii_lowercase);

    let mut store = load_store()?;
    let now = now_ms();
    let entry = if let Some(existing) = store.entries.iter_mut().find(|item| {
        item.command == command
            && item.shell == normalized_shell
            && same_opt_path(item.cwd.as_deref(), normalized_cwd.as_deref())
    }) {
        existing.timestamp_unix_ms = now;
        existing.count = existing.count.saturating_add(1);
        existing.clone()
    } else {
        let id = store.next_id;
        store.next_id = store.next_id.saturating_add(1);
        let item = Entry {
            id,
            command: command.to_owned(),
            cwd: normalized_cwd,
            shell: normalized_shell,
            timestamp_unix_ms: now,
            count: 1,
            pinned: false,
        };
        store.entries.push(item.clone());
        item
    };
    trim_store(&mut store);
    save_store(&store)?;
    Ok(RecordOutcome {
        recorded: true,
        entry: Some(entry),
        skipped_reason: None,
    })
}

pub fn search(query: &Query) -> io::Result<Vec<Match>> {
    let store = load_store()?;
    let limit = if query.limit == 0 {
        50
    } else {
        query.limit.min(MAX_ENTRIES)
    };
    let cwd_filter = query.cwd.as_deref().map(|path| {
        fs::canonicalize(path)
            .unwrap_or_else(|_| path.to_path_buf())
            .to_string_lossy()
            .to_ascii_lowercase()
    });
    let shell_filter = query.shell.as_deref().map(str::to_ascii_lowercase);
    let needle = query.text.as_deref().map(str::trim).unwrap_or("");

    let mut matches: Vec<Match> = store
        .entries
        .into_iter()
        .filter(|entry| {
            if let Some(since) = query.since_unix_ms
                && entry.timestamp_unix_ms < since
            {
                return false;
            }
            if let Some(shell) = &shell_filter
                && entry
                    .shell
                    .as_deref()
                    .is_none_or(|value| !value.eq_ignore_ascii_case(shell))
            {
                return false;
            }
            if let Some(cwd) = &cwd_filter {
                let matches_cwd = entry.cwd.as_ref().is_some_and(|entry_cwd| {
                    let normalized = entry_cwd.to_string_lossy().to_ascii_lowercase();
                    normalized == *cwd || normalized.starts_with(&format!("{cwd}\\"))
                });
                if !matches_cwd {
                    return false;
                }
            }
            true
        })
        .filter_map(|entry| {
            let base_score = if needle.is_empty() {
                0
            } else {
                fuzzy_score(needle, &entry.command)?
            };
            let freq_bonus = (entry.count.min(50) as i32) * if query.frequent { 6 } else { 1 };
            let pin_bonus = if entry.pinned { 20 } else { 0 };
            Some(Match {
                score: base_score + freq_bonus + pin_bonus,
                entry,
            })
        })
        .collect();

    matches.sort_by(|a, b| {
        if !needle.is_empty() {
            b.score
                .cmp(&a.score)
                .then(b.entry.timestamp_unix_ms.cmp(&a.entry.timestamp_unix_ms))
        } else if query.frequent {
            b.entry
                .count
                .cmp(&a.entry.count)
                .then(b.entry.timestamp_unix_ms.cmp(&a.entry.timestamp_unix_ms))
        } else {
            b.entry
                .timestamp_unix_ms
                .cmp(&a.entry.timestamp_unix_ms)
                .then(b.entry.id.cmp(&a.entry.id))
        }
    });
    matches.truncate(limit);
    Ok(matches)
}

pub fn remove(id: u64) -> io::Result<bool> {
    let mut store = load_store()?;
    let before = store.entries.len();
    store.entries.retain(|entry| entry.id != id);
    let removed = store.entries.len() != before;
    if removed {
        save_store(&store)?;
    }
    Ok(removed)
}

pub fn clear() -> io::Result<usize> {
    let mut store = load_store()?;
    let count = store.entries.len();
    store.entries.clear();
    save_store(&store)?;
    Ok(count)
}

/// Multi-term case-insensitive fuzzy scorer with prefix, boundary, and adjacency bonuses.
pub fn fuzzy_score(query: &str, candidate: &str) -> Option<i32> {
    let query = query.trim();
    if query.is_empty() {
        return Some(0);
    }
    let candidate_chars: Vec<char> = candidate.chars().collect();
    let candidate_lower: Vec<char> = candidate.to_lowercase().chars().collect();
    let candidate_text: String = candidate_lower.iter().collect();
    let mut total = 0i32;

    for term in query.split_whitespace() {
        let term_lower: Vec<char> = term.to_lowercase().chars().collect();
        if term_lower.is_empty() {
            continue;
        }
        let term_text: String = term_lower.iter().collect();
        let mut score = subsequence_score(&term_lower, &candidate_lower, &candidate_chars)?;
        if candidate_text.starts_with(&term_text) {
            score += 40;
        } else if candidate_text.contains(&term_text) {
            score += 25;
        }
        total += score;
    }
    // Slight preference for tighter candidates when match quality ties.
    total -= (candidate_chars.len().min(200) as i32) / 10;
    Some(total)
}

fn subsequence_score(needle: &[char], haystack: &[char], original: &[char]) -> Option<i32> {
    let mut best: Option<i32> = None;
    let first = needle[0];
    for start in 0..haystack.len() {
        if haystack[start] != first {
            continue;
        }
        let mut hi = start;
        let mut score = 0i32;
        let mut consecutive = 0i32;
        let mut matched_all = true;
        for (ni, &ch) in needle.iter().enumerate() {
            let mut found = None;
            while hi < haystack.len() {
                if haystack[hi] == ch {
                    found = Some(hi);
                    break;
                }
                hi += 1;
            }
            let Some(pos) = found else {
                matched_all = false;
                break;
            };
            if ni == 0 {
                if pos == 0 {
                    score += 20;
                } else if is_boundary(original[pos - 1]) {
                    score += 18;
                }
            } else if pos == hi {
                // Matched immediately at the expected next index -> consecutive run.
                consecutive += 1;
                score += 12 + consecutive * 2;
            } else {
                consecutive = 0;
                if is_boundary(original[pos - 1]) {
                    score += 16;
                }
                let gap = (pos - hi).min(20) as i32;
                score -= gap;
            }
            score += 10;
            hi = pos + 1;
        }
        if matched_all {
            best = Some(best.map_or(score, |prev| prev.max(score)));
        }
    }
    best
}

fn is_boundary(ch: char) -> bool {
    matches!(ch, ' ' | '-' | '_' | '/' | '\\' | ':' | '.' | '=' | '@')
}

pub fn contains_secret(command: &str) -> bool {
    let tokens: Vec<String> = command.split_whitespace().map(str::to_owned).collect();
    if tokens.is_empty() {
        return false;
    }
    let (_, redacted) = process_control::sanitize_args(&tokens);
    redacted > 0
}

fn trim_store(store: &mut Store) {
    if store.entries.len() <= MAX_ENTRIES {
        return;
    }
    store.entries.sort_by(|a, b| {
        b.pinned
            .cmp(&a.pinned)
            .then(b.timestamp_unix_ms.cmp(&a.timestamp_unix_ms))
            .then(b.id.cmp(&a.id))
    });
    store.entries.truncate(MAX_ENTRIES);
}

fn same_opt_path(a: Option<&Path>, b: Option<&Path>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a
            .to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy()),
        _ => false,
    }
}

fn load_store() -> io::Result<Store> {
    let path = store_path()?;
    match File::open(&path) {
        Ok(file) => {
            let mut bytes = Vec::new();
            file.take(MAX_STORE_BYTES + 1).read_to_end(&mut bytes)?;
            if bytes.len() as u64 > MAX_STORE_BYTES {
                return Err(invalid("El historial de comandos supera el tamaño máximo."));
            }
            let store: Store = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
            if store.version != VERSION {
                return Err(invalid("Versión del historial incompatible."));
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
    let bytes = serde_json::to_vec(store).map_err(io::Error::other)?;
    atomic_write(&path, &bytes)
}

fn base_dir() -> io::Result<PathBuf> {
    env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .map(|path| path.join("MMaeTerm"))
        .ok_or_else(|| invalid("LOCALAPPDATA no está disponible."))
}

fn store_path() -> io::Result<PathBuf> {
    Ok(base_dir()?.join("command-history.json"))
}

fn settings_path() -> io::Result<PathBuf> {
    Ok(base_dir()?.join("history-config.json"))
}

pub(crate) fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let temp = path.with_extension(format!("tmp-{}-{nonce}", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    let result = written.and_then(|()| fs::rename(&temp, path));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn default_version() -> u32 {
    VERSION
}

fn default_true() -> bool {
    true
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_ranks_prefix_and_word_boundaries_above_distant_subsequences() {
        let exact = fuzzy_score("git st", "git status").unwrap();
        let boundary = fuzzy_score("git st", "git stash list").unwrap();
        let noisy = fuzzy_score("git st", "g_i_t_something_tall").unwrap();
        assert!(exact > noisy);
        assert!(boundary > noisy);
        assert!(fuzzy_score("dkr cmp", "docker compose up").is_some());
        assert!(fuzzy_score("xyz", "docker compose up").is_none());
    }

    #[test]
    fn secret_filter_blocks_credentials_from_history() {
        assert!(contains_secret(
            "curl -H Authorization:Bearer-secret-token https://api.local"
        ));
        assert!(contains_secret(
            "psql postgres://user:pass@localhost:5432/db"
        ));
        assert!(contains_secret("tool --api-key=sk-1234567890abcdef"));
        assert!(!contains_secret("git status --short"));
        assert!(!contains_secret("cargo test --workspace --locked"));
    }
}
