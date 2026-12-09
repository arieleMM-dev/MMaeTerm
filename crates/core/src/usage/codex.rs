use super::{Context, Coverage, Day, Event, Tokens, input};
use serde::Deserialize;
use serde_json::value::RawValue;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, Metadata};
use std::io::{self, BufRead, BufReader, Read};
use std::os::windows::fs::MetadataExt;
use std::path::{Component, Path, PathBuf, Prefix};
use std::time::{Duration, Instant};

const MAX_ENTRIES: usize = 8_192;
const MAX_FILES: usize = 512;
const MAX_BYTES: u64 = 256 * 1024 * 1024;
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_LINE: usize = 1024 * 1024;
const MAX_EVENTS: usize = 32_768;
const MAX_CONTEXTS: usize = 8_192;

#[derive(Deserialize)]
struct Record<'a> {
    timestamp: &'a str,
    #[serde(rename = "type")]
    kind: &'a str,
    #[serde(borrow)]
    payload: &'a RawValue,
}

#[derive(Deserialize)]
struct Session {
    id: String,
    model_provider: Option<String>,
    forked_from_id: Option<String>,
}

#[derive(Deserialize)]
struct Turn {
    turn_id: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    model_provider: Option<String>,
}

#[derive(Deserialize)]
struct Response {
    thread_id: String,
    turn_id: String,
    response_id: String,
    usage: Tokens,
}

#[derive(Deserialize)]
struct Notification<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    info: Option<Accumulators>,
    turn_id: Option<&'a str>,
}

#[derive(Deserialize)]
struct Accumulators {
    total_token_usage: Tokens,
    last_token_usage: Option<Tokens>,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Identity {
    Response(String, String),
    Legacy(String, String, Tokens),
}

struct Rollout {
    owner: Option<Session>,
    active: Option<String>,
    current: Context,
    contexts: BTreeMap<String, Context>,
    previous: Option<Tokens>,
    inherited: bool,
}

impl Rollout {
    fn new() -> Self {
        Self {
            owner: None,
            active: None,
            current: Context::default(),
            contexts: BTreeMap::new(),
            previous: None,
            inherited: false,
        }
    }

    fn record(
        &mut self,
        line: &[u8],
        limits: (i64, i64),
        scan: &mut Scan<'_>,
    ) -> Option<(Identity, Event)> {
        let record: Record<'_> = match serde_json::from_slice(line) {
            Ok(record) => record,
            Err(_) => {
                if !line.iter().all(u8::is_ascii_whitespace) {
                    scan.coverage.dropped_lines += 1;
                }
                return None;
            }
        };
        match record.kind {
            "session_meta" => {
                if let Ok(session) = serde_json::from_str::<Session>(record.payload.get()) {
                    if let Some(owner) = &mut self.owner {
                        if owner.id != session.id {
                            self.inherited = true;
                        } else if session.model_provider.is_some() {
                            owner.model_provider = session.model_provider;
                        }
                    } else if identifier(&session.id) {
                        self.owner = Some(session);
                    }
                }
                return None;
            }
            "turn_context" => {
                if let Ok(turn) = serde_json::from_str::<Turn>(record.payload.get())
                    && let Some(owner) = &self.owner
                {
                    let provider = turn
                        .model_provider
                        .or_else(|| owner.model_provider.clone())
                        .filter(|label| safe_label(label));
                    self.current = (
                        provider,
                        turn.model.filter(|label| safe_label(label)),
                        turn.effort.filter(|label| safe_label(label)),
                    );
                    self.active = turn.turn_id.filter(|id| identifier(id));
                    if let Some(id) = &self.active {
                        if self.contexts.len() < MAX_CONTEXTS || self.contexts.contains_key(id) {
                            self.contexts.insert(id.clone(), self.current.clone());
                        } else {
                            scan.coverage.limited = true;
                        }
                    }
                }
                return None;
            }
            _ => (),
        }
        let owner = self.owner.as_ref()?;
        let (key, context, tokens) = match record.kind {
            "token_usage_record" => {
                let Ok(response) = serde_json::from_str::<Response>(record.payload.get()) else {
                    scan.coverage.skipped_usage += 1;
                    return None;
                };
                if response.thread_id != owner.id || !identifier(&response.response_id) {
                    scan.coverage.skipped_usage += 1;
                    return None;
                }
                scan.modern.insert(owner.id.clone());
                let context = self
                    .contexts
                    .get(&response.turn_id)
                    .cloned()
                    .unwrap_or_else(|| {
                        (
                            owner
                                .model_provider
                                .clone()
                                .filter(|label| safe_label(label)),
                            None,
                            None,
                        )
                    });
                (
                    Identity::Response(owner.id.clone(), response.response_id),
                    context,
                    response.usage.normalize(),
                )
            }
            "event_msg" => {
                let notification: Notification<'_> =
                    serde_json::from_str(record.payload.get()).ok()?;
                if matches!(notification.kind, "task_started" | "turn_started")
                    && let Some(turn) = notification.turn_id.filter(|id| identifier(id))
                    && self.active.as_deref() != Some(turn)
                {
                    self.current = self.contexts.get(turn).cloned().unwrap_or_else(|| {
                        (
                            owner
                                .model_provider
                                .clone()
                                .filter(|label| safe_label(label)),
                            None,
                            None,
                        )
                    });
                    self.active = Some(turn.into());
                    return None;
                }
                if notification.kind != "token_count" {
                    return None;
                }
                let info = notification.info?;
                scan.legacy.insert(owner.id.clone());
                if self.inherited
                    || owner.forked_from_id.is_some()
                    || self
                        .active
                        .as_deref()
                        .is_some_and(|turn| turn.starts_with("external-import-turn-"))
                {
                    scan.coverage.skipped_usage += 1;
                    return None;
                }
                let total = info.total_token_usage.normalize();
                if total.input.unwrap_or(0) == 0
                    && total.output.unwrap_or(0) == 0
                    && total.total.unwrap_or(0) > 0
                {
                    // The external transcript importer can store an estimate of context size.
                    scan.coverage.skipped_usage += 1;
                    return None;
                }
                let prior = self.previous.replace(total);
                if prior == Some(total) {
                    scan.coverage.duplicates += 1;
                    return None;
                }
                let delta = if let Some(prior) = prior {
                    if regressed(total, prior) {
                        scan.coverage.skipped_usage += 1;
                        return None;
                    }
                    total.combine(prior, u64::checked_sub).normalize()
                } else {
                    if info
                        .last_token_usage
                        .is_none_or(|last| last.normalize() != total)
                    {
                        scan.coverage.skipped_usage += 1;
                        return None;
                    }
                    total
                };
                (
                    Identity::Legacy(
                        owner.id.clone(),
                        record.timestamp.chars().take(48).collect(),
                        total,
                    ),
                    self.current.clone(),
                    delta,
                )
            }
            _ => return None,
        };
        if tokens == Tokens::default() || (matches!(key, Identity::Legacy(..)) && !tokens.any()) {
            return None;
        }
        let Some((date, day)) = utc_day(record.timestamp) else {
            scan.coverage.skipped_usage += 1;
            return None;
        };
        if !(limits.0..=limits.1).contains(&day.0) {
            return None;
        }
        Some((
            key,
            Event {
                date: date.into(),
                thread: owner.id.clone(),
                context,
                tokens,
            },
        ))
    }
}

fn regressed(total: Tokens, prior: Tokens) -> bool {
    [
        total.input.zip(prior.input),
        total.output.zip(prior.output),
        total.total.zip(prior.total),
        total.cached.zip(prior.cached),
        total.reasoning.zip(prior.reasoning),
    ]
    .into_iter()
    .flatten()
    .any(|(now, before)| now < before)
}

fn identifier(value: &str) -> bool {
    value.len() <= 128
        && value
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && value
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || b"._:/-".contains(&ch))
}

fn safe_label(value: &str) -> bool {
    identifier(value)
        && !value.contains("://")
        && value.as_bytes().get(1..3) != Some(b":/")
        && !crate::command_history::contains_secret(value)
}

fn utc_day(timestamp: &str) -> Option<(&str, Day)> {
    let (date, time) = timestamp.split_once('T')?;
    let time = time
        .strip_suffix('Z')
        .or_else(|| time.strip_suffix("+00:00"))?;
    let (clock, fraction) = time
        .split_once('.')
        .map_or((time, None), |(clock, fraction)| (clock, Some(fraction)));
    let clock = clock.as_bytes();
    if clock.len() != 8
        || clock[2] != b':'
        || clock[5] != b':'
        || fraction.is_some_and(|part| {
            part.is_empty() || part.len() > 9 || !part.bytes().all(|digit| digit.is_ascii_digit())
        })
    {
        return None;
    }
    for (offset, max) in [(0, 23), (3, 59), (6, 60)] {
        let digits = &clock[offset..offset + 2];
        if !digits.iter().all(u8::is_ascii_digit)
            || (digits[0] - b'0') * 10 + digits[1] - b'0' > max
        {
            return None;
        }
    }
    Some((date, Day::parse(date).ok()?))
}

fn is_rollout(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with("rollout-") && name.ends_with(".jsonl"))
}

fn reparse(metadata: &Metadata) -> bool {
    metadata.file_attributes() & 0x400 != 0
}

pub(super) fn validate(source: &Path) -> io::Result<PathBuf> {
    let source = std::path::absolute(source)?;
    require_local_drive(&source)?;
    let metadata = fs::symlink_metadata(&source)?;
    if reparse(&metadata) || !(metadata.is_dir() || metadata.is_file() && is_rollout(&source)) {
        return Err(input(
            "Elige una carpeta o un archivo local rollout-*.jsonl de Codex.",
        ));
    }
    let source = fs::canonicalize(source)?;
    require_local_drive(&source)?;
    Ok(source)
}

fn require_local_drive(source: &Path) -> io::Result<()> {
    if !matches!(source.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
    {
        return Err(input(
            "Selecciona una fuente en una unidad local de Windows.",
        ));
    }
    Ok(())
}

struct Scan<'a> {
    coverage: &'a mut Coverage,
    deadline: Instant,
    remaining: u64,
    modern: BTreeSet<String>,
    legacy: BTreeSet<String>,
    events: BTreeMap<Identity, Event>,
}

pub(super) fn read(
    source: &Path,
    limits: (i64, i64),
    coverage: &mut Coverage,
) -> io::Result<Vec<Event>> {
    let source = validate(source)?;
    let mut scan = Scan {
        coverage,
        deadline: Instant::now() + Duration::from_secs(6),
        remaining: MAX_BYTES,
        modern: BTreeSet::new(),
        legacy: BTreeSet::new(),
        events: BTreeMap::new(),
    };
    let single = source.is_file();
    let files = scan.files(source)?;
    for file in files {
        if scan.exhausted() {
            break;
        }
        if let Err(error) = scan.rollout(&file, limits) {
            if single {
                return Err(error);
            }
            scan.coverage.dropped_lines += 1;
        }
    }
    scan.coverage.mixed_threads = scan.legacy.intersection(&scan.modern).count();
    let mut events = Vec::new();
    for (key, event) in scan.events {
        if matches!(&key, Identity::Legacy(thread, _, _) if scan.modern.contains(thread)) {
            continue;
        }
        events.push(event);
    }
    Ok(events)
}

impl Scan<'_> {
    fn exhausted(&mut self) -> bool {
        let capped = self.remaining == 0
            || self.events.len() >= MAX_EVENTS
            || Instant::now() >= self.deadline;
        self.coverage.limited |= capped;
        capped
    }

    fn files(&mut self, source: PathBuf) -> io::Result<Vec<PathBuf>> {
        if source.is_file() {
            return Ok(vec![source]);
        }
        let mut files = Vec::new();
        let mut directories = vec![(source, 0)];
        let mut visited = 0;
        'scan: while let Some((directory, depth)) = directories.pop() {
            let entries = match fs::read_dir(&directory) {
                Ok(entries) => entries,
                Err(error) if depth == 0 => return Err(error),
                Err(_) => {
                    self.coverage.dropped_lines += 1;
                    continue;
                }
            };
            for entry in entries {
                if self.exhausted() || visited == MAX_ENTRIES {
                    self.coverage.limited = true;
                    break 'scan;
                }
                visited += 1;
                let Ok(entry) = entry else {
                    self.coverage.dropped_lines += 1;
                    continue;
                };
                let path = entry.path();
                let Ok(metadata) = fs::symlink_metadata(&path) else {
                    self.coverage.dropped_lines += 1;
                    continue;
                };
                if reparse(&metadata) {
                    continue;
                }
                if metadata.is_dir() {
                    if depth < 6 {
                        directories.push((path, depth + 1));
                    } else {
                        self.coverage.limited = true;
                    }
                } else if metadata.is_file() && is_rollout(&path) {
                    files.push(path);
                }
            }
        }
        files.sort_unstable_by(|left, right| {
            right
                .file_name()
                .cmp(&left.file_name())
                .then_with(|| left.cmp(right))
        });
        self.coverage.limited |= files.len() > MAX_FILES;
        files.truncate(MAX_FILES);
        Ok(files)
    }

    fn rollout(&mut self, path: &Path, limits: (i64, i64)) -> io::Result<()> {
        let metadata = fs::symlink_metadata(path)?;
        if reparse(&metadata) || !metadata.is_file() {
            return Ok(());
        }
        let limit = self.remaining.min(MAX_FILE_BYTES).min(metadata.len());
        self.coverage.limited |= limit < metadata.len();
        let mut reader = BufReader::with_capacity(32 * 1024, File::open(path)?.take(limit));
        self.coverage.files += 1;
        let mut rollout = Rollout::new();
        let mut line = Vec::new();
        let mut too_long = false;
        while !self.exhausted() {
            let bytes = reader.fill_buf()?;
            if bytes.is_empty() {
                break;
            }
            let (size, terminated) = bytes
                .iter()
                .position(|byte| *byte == b'\n')
                .map_or((bytes.len(), false), |newline| (newline + 1, true));
            too_long |= line.len() + size > MAX_LINE;
            if !too_long {
                line.extend_from_slice(&bytes[..size]);
            }
            reader.consume(size);
            self.remaining -= size as u64;
            if !terminated {
                continue;
            }
            if too_long {
                self.coverage.dropped_lines += 1;
            } else if let Some((key, event)) = rollout.record(&line, limits, self) {
                if let std::collections::btree_map::Entry::Vacant(entry) = self.events.entry(key) {
                    entry.insert(event);
                } else {
                    self.coverage.duplicates += 1;
                }
            }
            too_long = false;
            line.clear();
        }
        if !line.is_empty() || too_long {
            // Ignore a partial record while Codex is appending to this file.
            self.coverage.dropped_lines += 1;
        }
        Ok(())
    }
}
