//! Bounded, opt-in task output and on-demand Docker log snapshots.
use crate::{docker, history, processes, usage::Day};
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;

const MAX_CAPTURE_BYTES: usize = 512 * 1024;
const MAX_MESSAGE_BYTES: usize = 2048;
const MAX_RECENT_SESSIONS: usize = 20;
pub const MAX_CONTAINERS: usize = 3;
const CAP_REACHED: &[u8] = b"{\"truncated\":true}\n";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Npm,
    Task,
    Docker,
}

impl Source {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "npm" => Some(Self::Npm),
            "task" => Some(Self::Task),
            "docker" => Some(Self::Docker),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Npm => "npm",
            Self::Task => "tareas",
            Self::Docker => "Docker",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    Stdout,
    Stderr,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Info,
    Warn,
    Error,
}

impl Level {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "info" => Some(Self::Info),
            "warn" => Some(Self::Warn),
            "error" => Some(Self::Error),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Info => "INFO",
            Self::Warn => "AVISO",
            Self::Error => "ERROR",
        }
    }

    fn infer(message: &str, channel: Channel) -> Self {
        let mut words = message
            .split(|ch: char| !ch.is_ascii_alphanumeric())
            .filter(|word| !word.is_empty());
        let first = words.next().unwrap_or_default();
        let level = if first.eq_ignore_ascii_case("npm") {
            words.next().unwrap_or_default()
        } else {
            first
        };
        if ["error", "err", "fatal", "panic"]
            .iter()
            .any(|marker| level.eq_ignore_ascii_case(marker))
        {
            Self::Error
        } else if ["warn", "warning", "aviso"]
            .iter()
            .any(|marker| level.eq_ignore_ascii_case(marker))
        {
            Self::Warn
        } else if level.eq_ignore_ascii_case("info") || channel == Channel::Stdout {
            Self::Info
        } else {
            Self::Warn
        }
    }
}

#[derive(Deserialize, Serialize)]
struct Captured {
    unix_ms: u64,
    step: String,
    channel: Channel,
    message: String,
}

pub(crate) struct Capture {
    file: File,
    remaining: usize,
}

impl Capture {
    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        Ok(Self {
            file: OpenOptions::new().write(true).create_new(true).open(path)?,
            remaining: MAX_CAPTURE_BYTES,
        })
    }

    pub(crate) fn append(&mut self, step: &str, channel: Channel, message: &str) -> io::Result<()> {
        if self.remaining == 0 {
            return Ok(());
        }
        let mut bytes = serde_json::to_vec(&Captured {
            unix_ms: processes::now_ms(),
            step: step.to_owned(),
            channel,
            message: clean(message),
        })
        .map_err(io::Error::other)?;
        bytes.push(b'\n');
        if bytes.len() + CAP_REACHED.len() > self.remaining {
            self.remaining = 0;
            return self.file.write_all(CAP_REACHED);
        }
        self.file.write_all(&bytes)?;
        self.remaining -= bytes.len();
        Ok(())
    }
}

#[derive(Debug, Serialize)]
pub struct Entry {
    pub unix_ms: Option<u64>,
    pub source: Source,
    pub session: String,
    pub name: String,
    pub channel: Channel,
    pub level: Level,
    pub message: String,
}

impl Entry {
    pub fn line(&self) -> String {
        let time = self.unix_ms.map_or_else(
            || "--:--:--".into(),
            |value| {
                let seconds = value / 1000 % 86400;
                format!(
                    "{:02}:{:02}:{:02}",
                    seconds / 3600,
                    seconds / 60 % 60,
                    seconds % 60
                )
            },
        );
        format!(
            "{time}  {:5}  {:6}  {} · {}",
            self.level.label(),
            self.source.label(),
            self.name,
            self.message
        )
    }
}

#[derive(Default)]
pub struct Batch {
    entries: Vec<Entry>,
    pub warnings: Vec<String>,
}

#[derive(Default)]
pub struct Filter<'a> {
    pub source: Option<Source>,
    pub level: Option<Level>,
    pub since_minutes: Option<u32>,
    pub session: Option<&'a str>,
    pub contains: &'a str,
}

impl Batch {
    pub fn collect(directory: &Path, containers: &[String], run: Option<&str>) -> io::Result<Self> {
        if containers.len() > MAX_CONTAINERS {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Elige hasta tres contenedores.",
            ));
        }
        let mut batch = Self::default();
        let scoped = std::fs::canonicalize(directory)?;
        let runs = if let Some(id) = run {
            let record = history::show(id)?;
            if !record.root.starts_with(&scoped) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "La ejecución no pertenece al proyecto seleccionado.",
                ));
            }
            vec![record]
        } else {
            let history = history::list(Some(&scoped), None, 1000)?;
            batch.warnings = history.warnings;
            history.runs
        };
        let mut captures = 0;
        for record in runs {
            if captures == MAX_RECENT_SESSIONS {
                break;
            }
            match history::log_file(&record.id)
                .and_then(|path| read_capture(&path, &record, &mut batch))
            {
                Ok(true) => captures += 1,
                Ok(false) => (),
                Err(_) => batch
                    .warnings
                    .push(format!("No se pudo leer la sesión {}.", record.id)),
            }
        }
        for name in containers {
            match docker::Container::resolve(name).and_then(|container| {
                let id = container.id().to_owned();
                container
                    .logs(&docker::LogFilter {
                        tail: 300,
                        ..docker::LogFilter::default()
                    })
                    .map(|lines| (container.name, id, lines))
            }) {
                Ok((name, id, lines)) => {
                    batch.entries.extend(lines.into_iter().map(|line| {
                        let channel = match line.stream {
                            docker::Stream::Stdout => Channel::Stdout,
                            docker::Stream::Stderr => Channel::Stderr,
                        };
                        let message = clean(&line.message);
                        Entry {
                            unix_ms: line.timestamp.as_deref().and_then(docker_time),
                            source: Source::Docker,
                            session: id.clone(),
                            name: clean(&name),
                            channel,
                            level: Level::infer(&message, channel),
                            message,
                        }
                    }));
                }
                Err(error) => batch.warnings.push(format!(
                    "Docker ({}) · {}",
                    clean(name),
                    clean(&error.to_string())
                )),
            }
        }
        // Stable ordering preserves arrival order for events in the same millisecond.
        batch.entries.sort_by_key(|entry| entry.unix_ms);
        Ok(batch)
    }

    pub fn matching(&self, filter: &Filter<'_>, limit: usize) -> Vec<&Entry> {
        let cutoff = filter
            .since_minutes
            .map(|minutes| processes::now_ms().saturating_sub(u64::from(minutes) * 60000));
        let query = filter.contains.to_lowercase();
        self.entries
            .iter()
            .rev()
            .filter(|entry| {
                filter.source.is_none_or(|value| value == entry.source)
                    && filter.level.is_none_or(|value| value == entry.level)
                    && filter.session.is_none_or(|value| value == entry.session)
                    && cutoff.is_none_or(|value| entry.unix_ms.is_some_and(|ts| ts >= value))
                    && (query.is_empty()
                        || entry.name.to_lowercase().contains(&query)
                        || entry.message.to_lowercase().contains(&query))
            })
            .take(limit)
            .collect()
    }
}

fn read_capture(path: &Path, run: &history::RunRecord, batch: &mut Batch) -> io::Result<bool> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let mut contents = Vec::new();
    file.take(MAX_CAPTURE_BYTES as u64 + 1)
        .read_to_end(&mut contents)?;
    if contents.len() > MAX_CAPTURE_BYTES {
        return Err(io::Error::other("Captura fuera de los límites."));
    }
    let mut lines = contents.split_inclusive(|byte| *byte == b'\n');
    for line in lines.by_ref().take_while(|line| line.ends_with(b"\n")) {
        if line == CAP_REACHED {
            batch.warnings.push(format!(
                "Sesión {} · se alcanzó el límite de 512 KiB.",
                run.id
            ));
            break;
        }
        if let Ok(line) = serde_json::from_slice::<Captured>(line) {
            let message = clean(&line.message);
            batch.entries.push(Entry {
                unix_ms: Some(line.unix_ms),
                source: if run.kind == "npm" {
                    Source::Npm
                } else {
                    Source::Task
                },
                name: clean(&line.step),
                session: run.id.clone(),
                channel: line.channel,
                level: Level::infer(&message, line.channel),
                message,
            });
        }
    }
    Ok(true)
}

fn clean(value: &str) -> String {
    let mut text = String::new();
    for ch in value.chars().filter(|ch| {
        !ch.is_control() && !matches!(*ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    }) {
        if text.len() + ch.len_utf8() > MAX_MESSAGE_BYTES {
            break;
        }
        text.push(ch);
    }
    text
}

fn docker_time(value: &str) -> Option<u64> {
    let (date, time) = value.strip_suffix('Z')?.split_once('T')?;
    let day = Day::parse(date).ok()?.unix_days();
    let (seconds, fraction) = time.split_once('.').unwrap_or((time, ""));
    let (hour, rest) = seconds.split_once(':')?;
    let (minute, second) = rest.split_once(':')?;
    let field = |value: &str| {
        (value.len() == 2)
            .then(|| value.parse::<u64>().ok())
            .flatten()
    };
    let (hour, minute, second) = (field(hour)?, field(minute)?, field(second)?);
    if hour >= 24
        || minute >= 60
        || second >= 60
        || fraction.len() > 9
        || !fraction.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let millis = fraction
        .bytes()
        .chain([b'0'; 3])
        .take(3)
        .fold(0, |value, digit| value * 10 + u64::from(digit - b'0'));
    Some((((day * 24 + hour) * 60 + minute) * 60 + second) * 1000 + millis)
}
