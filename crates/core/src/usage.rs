//! On-demand usage reports. Source adapters yield metadata and counters only.
mod codex;

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Tokens {
    #[serde(rename = "input_tokens")]
    pub input: Option<u64>,
    #[serde(rename = "cached_input_tokens")]
    pub cached: Option<u64>,
    #[serde(rename = "output_tokens")]
    pub output: Option<u64>,
    #[serde(rename = "reasoning_output_tokens")]
    pub reasoning: Option<u64>,
    #[serde(rename = "total_tokens")]
    pub total: Option<u64>,
}

impl Tokens {
    fn normalize(mut self) -> Self {
        if self
            .cached
            .zip(self.input)
            .is_some_and(|(part, all)| part > all)
        {
            self.cached = None;
        }
        if self
            .reasoning
            .zip(self.output)
            .is_some_and(|(part, all)| part > all)
        {
            self.reasoning = None;
        }
        if self.total.is_none() {
            self.total = self
                .input
                .zip(self.output)
                .and_then(|(input, output)| input.checked_add(output));
        }
        self
    }

    fn sum(self, other: Self) -> Self {
        self.combine(other, u64::checked_add)
    }

    fn combine(self, other: Self, action: impl Fn(u64, u64) -> Option<u64>) -> Self {
        let value = |left: Option<u64>, right: Option<u64>| {
            left.zip(right)
                .and_then(|(left, right)| action(left, right))
        };
        Self {
            input: value(self.input, other.input),
            cached: value(self.cached, other.cached),
            output: value(self.output, other.output),
            reasoning: value(self.reasoning, other.reasoning),
            total: value(self.total, other.total),
        }
    }

    fn any(self) -> bool {
        [
            self.input,
            self.output,
            self.cached,
            self.reasoning,
            self.total,
        ]
        .into_iter()
        .any(|value| value.is_some_and(|value| value != 0))
    }

    pub fn line(self) -> String {
        format!(
            "{} entrada · {} salida · {} caché",
            metric(self.input),
            metric(self.output),
            metric(self.cached)
        )
    }
}

pub fn metric(value: Option<u64>) -> String {
    value.map_or_else(|| "N/D".into(), |value| value.to_string())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Day(i64);

impl Day {
    pub(crate) fn unix_days(self) -> u64 {
        self.0 as u64
    }

    pub fn parse(date: &str) -> io::Result<Self> {
        let invalid = || input("Fecha inválida. Usa AAAA-MM-DD.");
        let (year, rest) = date.split_once('-').ok_or_else(invalid)?;
        let (month, day) = rest.split_once('-').ok_or_else(invalid)?;
        if year.len() != 4
            || month.len() != 2
            || day.len() != 2
            || ![year, month, day]
                .iter()
                .all(|part| part.bytes().all(|ch| ch.is_ascii_digit()))
        {
            return Err(invalid());
        }
        let year = year.parse::<i64>().map_err(|_| invalid())?;
        let month = month.parse::<usize>().map_err(|_| invalid())?;
        let day = day.parse::<i64>().map_err(|_| invalid())?;
        let months = month_lengths(year);
        if !(1970..=9999).contains(&year)
            || !(1..=12).contains(&month)
            || !(1..=months[month - 1]).contains(&day)
        {
            return Err(invalid());
        }
        let past_year = year - 1;
        let leap_days = past_year / 4 - past_year / 100 + past_year / 400 - 477;
        Ok(Self(
            (year - 1970) * 365 + leap_days + months[..month - 1].iter().sum::<i64>() + day - 1,
        ))
    }
}

#[derive(Clone, Debug)]
pub enum Period {
    Days(u16),
    All,
    Range {
        from: Option<String>,
        until: Option<String>,
    },
}

impl Default for Period {
    fn default() -> Self {
        Self::Days(30)
    }
}

impl Period {
    pub fn label(&self) -> String {
        match self {
            Self::Days(days) => format!("Últimos {days} días"),
            Self::All => "Todo el historial disponible".into(),
            Self::Range { from, until } => format!(
                "{} a {}",
                from.as_deref().unwrap_or("inicio"),
                until.as_deref().unwrap_or("hoy")
            ),
        }
    }

    fn limits(&self, now_ms: u64) -> io::Result<(i64, i64)> {
        let today = (now_ms / 86_400_000) as i64;
        match self {
            Self::Days(days @ (7 | 30 | 90)) => Ok((today - i64::from(*days) + 1, today)),
            Self::Days(_) => Err(input("Selecciona 7, 30, 90 días o todo el historial.")),
            Self::All => Ok((i64::MIN, i64::MAX)),
            Self::Range { from, until } => {
                let from = from
                    .as_deref()
                    .map(Day::parse)
                    .transpose()?
                    .map_or(i64::MIN, |day| day.0);
                let until = until
                    .as_deref()
                    .map(Day::parse)
                    .transpose()?
                    .map_or(today, |day| day.0);
                if from > until {
                    return Err(input(
                        "El inicio debe ser anterior o igual al fin del rango.",
                    ));
                }
                Ok((from, until))
            }
        }
    }

    pub fn next(&self) -> Self {
        match self {
            Self::Days(7) => Self::Days(30),
            Self::Days(30) => Self::Days(90),
            Self::Days(90) => Self::All,
            _ => Self::Days(7),
        }
    }
}

#[derive(Default, Serialize)]
pub struct Coverage {
    pub files: usize,
    pub threads: usize,
    pub events: usize,
    pub duplicates: usize,
    pub dropped_lines: usize,
    pub skipped_usage: usize,
    pub mixed_threads: usize,
    pub limited: bool,
}

#[derive(Serialize)]
pub struct Report {
    pub status: &'static str,
    pub source: Option<&'static str>,
    pub scope: &'static str,
    pub quality: &'static str,
    pub read_at_unix_ms: u64,
    pub read_at_utc: String,
    pub period: String,
    pub timezone: &'static str,
    pub billing: Option<&'static str>,
    pub billed_cost: Option<u64>,
    pub totals: Tokens,
    pub coverage: Coverage,
    pub groups: Vec<Group>,
    pub days: Vec<Daily>,
}

#[derive(Serialize)]
pub struct Group {
    pub provider: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub threads: usize,
    pub tokens: Tokens,
}

#[derive(Serialize)]
pub struct Daily {
    pub date: String,
    pub tokens: Tokens,
}

impl Report {
    pub fn notes(&self) -> Vec<String> {
        let mut notes = Vec::new();
        if self.status == "unconfigured" {
            notes.push("Selecciona el historial local de Codex en tu consola.".into());
            notes.push("mmaeterm usage source set --codex-local".into());
            return notes;
        }
        notes.push(format!(
            "Codex local · observado · lectura {}",
            self.read_at_utc
        ));
        if self.coverage.events == 0 {
            notes.push("Sin eventos de uso válidos para este periodo.".into());
        }
        if self.coverage.limited {
            notes.push("Lectura parcial por límites de exploración, tiempo o tamaño. Reduce la carpeta o elige un archivo.".into());
        }
        if self.coverage.skipped_usage > 0
            || self.coverage.dropped_lines > 0
            || self.coverage.mixed_threads > 0
        {
            notes.push(format!("Cobertura parcial · {} eventos sin atribución · {} líneas omitidas · {} hilos con formatos mixtos.",
                self.coverage.skipped_usage, self.coverage.dropped_lines, self.coverage.mixed_threads));
        }
        notes
    }

    pub fn daily_chart(&self) -> Vec<(String, String)> {
        const CHART_DAYS: usize = 14;
        let start = self.days.len().saturating_sub(CHART_DAYS);
        let days = &self.days[start..];
        let max = days
            .iter()
            .flat_map(|day| [day.tokens.input, day.tokens.output, day.tokens.cached])
            .flatten()
            .max()
            .unwrap_or(0);
        let bar = |value: Option<u64>| match value {
            Some(value) if value > 0 && max > 0 => {
                let width = (u128::from(value) * 8).div_ceil(u128::from(max)) as usize;
                format!("{} {value}", "▰".repeat(width))
            }
            _ => metric(value),
        };
        days.iter()
            .rev()
            .map(|day| {
                (
                    day.date.clone(),
                    format!(
                        "Entrada {}   Salida {}   Caché {}",
                        bar(day.tokens.input),
                        bar(day.tokens.output),
                        bar(day.tokens.cached)
                    ),
                )
            })
            .collect()
    }
}

type Context = (Option<String>, Option<String>, Option<String>);

struct Event {
    date: String,
    thread: String,
    context: Context,
    tokens: Tokens,
}

#[derive(Default)]
struct Bucket {
    tokens: Option<Tokens>,
    threads: BTreeSet<String>,
}

impl Bucket {
    fn add(&mut self, event: &Event) {
        self.tokens = Some(
            self.tokens
                .map_or(event.tokens, |tokens| tokens.sum(event.tokens)),
        );
        self.threads.insert(event.thread.clone());
    }
}

pub fn report(source: Option<&Path>, period: &Period) -> io::Result<Report> {
    let now_ms = millis();
    let limits = period.limits(now_ms)?;
    let saved = if source.is_none() {
        configured_source()?
    } else {
        None
    };
    let source = source.or(saved.as_deref());
    let mut report = Report {
        status: if source.is_some() {
            "observed"
        } else {
            "unconfigured"
        },
        source: source.map(|_| "codex_rollout"),
        scope: "selected_local_source",
        quality: if source.is_some() {
            "observed_local"
        } else {
            "unavailable"
        },
        read_at_unix_ms: now_ms,
        read_at_utc: utc_readout(now_ms),
        period: period.label(),
        timezone: "UTC",
        billing: None,
        billed_cost: None,
        totals: Tokens::default(),
        coverage: Coverage::default(),
        groups: Vec::new(),
        days: Vec::new(),
    };
    let Some(source) = source else {
        return Ok(report);
    };
    let events = codex::read(source, limits, &mut report.coverage)?;
    let mut totals = Bucket::default();
    let mut groups = BTreeMap::<Context, Bucket>::new();
    let mut days = BTreeMap::<String, Option<Tokens>>::new();
    for event in events {
        totals.add(&event);
        groups.entry(event.context.clone()).or_default().add(&event);
        let daily = days.entry(event.date).or_default();
        *daily = Some(daily.map_or(event.tokens, |tokens| tokens.sum(event.tokens)));
        report.coverage.events += 1;
    }
    report.totals = totals.tokens.unwrap_or_default();
    report.coverage.threads = totals.threads.len();
    report.groups = groups
        .into_iter()
        .map(|((provider, model, effort), bucket)| Group {
            provider,
            model,
            effort,
            threads: bucket.threads.len(),
            tokens: bucket.tokens.unwrap_or_default(),
        })
        .collect();
    report
        .groups
        .sort_by_key(|group| std::cmp::Reverse(group.tokens.total));
    report.days = days
        .into_iter()
        .map(|(date, tokens)| Daily {
            date,
            tokens: tokens.unwrap_or_default(),
        })
        .collect();
    Ok(report)
}

pub fn default_source() -> io::Result<PathBuf> {
    env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("USERPROFILE").map(|home| PathBuf::from(home).join(".codex")))
        .filter(|path| path.is_absolute())
        .map(|home| home.join("sessions"))
        .ok_or_else(|| input("No se encontró la carpeta local de Codex. Indica su ruta."))
}

#[derive(Serialize, Deserialize)]
struct Setting {
    source: PathBuf,
}

pub fn configured_source() -> io::Result<Option<PathBuf>> {
    let config = config_path()?;
    let file = match File::open(config) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut data = Vec::new();
    file.take(16 * 1024 + 1).read_to_end(&mut data)?;
    if data.len() > 16 * 1024 {
        return Err(input(
            "La configuración de consumo supera el tamaño admitido.",
        ));
    }
    let setting: Setting = serde_json::from_slice(&data).map_err(|_| {
        input("Configuración de consumo inválida. Vuelve a seleccionar una fuente.")
    })?;
    Ok(Some(setting.source))
}

pub fn use_source(source: &Path) -> io::Result<()> {
    let path = config_path()?;
    let source = codex::validate(source)?;
    fs::create_dir_all(path.parent().expect("configuration directory"))?;
    let temp = path.with_extension(format!(
        "{}.{}.tmp",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&temp)?;
    let result = serde_json::to_writer(&mut file, &Setting { source })
        .map_err(io::Error::other)
        .and_then(|()| file.flush());
    drop(file);
    let result = result.and_then(|()| fs::rename(&temp, &path));
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

pub fn clear_source() -> io::Result<()> {
    match fs::remove_file(config_path()?) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn config_path() -> io::Result<PathBuf> {
    env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .map(|path| path.join("MMaeTerm").join("usage-source.json"))
        .ok_or_else(|| input("LOCALAPPDATA no está disponible."))
}

fn millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn month_lengths(year: i64) -> [i64; 12] {
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    [
        31,
        28 + i64::from(leap),
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ]
}

fn utc_readout(ms: u64) -> String {
    let mut remaining = (ms / 86_400_000) as i64;
    let mut year = 1970;
    let (month, day) = 'date: loop {
        for (index, length) in month_lengths(year).into_iter().enumerate() {
            if remaining < length {
                break 'date (index + 1, remaining + 1);
            }
            remaining -= length;
        }
        year += 1;
    };
    let hours = ms / 3_600_000 % 24;
    let minutes = ms / 60_000 % 60;
    format!("{year:04}-{month:02}-{day:02} {hours:02}:{minutes:02} UTC")
}

fn input(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
