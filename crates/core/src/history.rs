//! Local run metadata and cancellation requests for MMaeTerm-owned tasks.
use crate::{
    logs::{Capture, Channel},
    processes,
    tasks::{Outcome, Plan},
};
use serde::{Deserialize, Serialize};
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const VERSION: u32 = 1;
const MAX_RECORD: u64 = 512 * 1024;
const RETAIN_FINISHED: usize = 200;

#[derive(Clone, Serialize, Deserialize)]
pub struct StepRecord {
    pub task: String,
    pub status: String,
    pub pid: Option<u32>,
    pub creation_id: Option<String>,
    pub elapsed_ms: u64,
    pub stdout_lines: u64,
    pub stderr_lines: u64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct RunRecord {
    pub version: u32,
    pub id: String,
    pub root: PathBuf,
    pub kind: String,
    pub target: String,
    pub status: String,
    pub started_unix_ms: u64,
    pub finished_unix_ms: Option<u64>,
    pub elapsed_ms: u64,
    pub runner_pid: u32,
    pub runner_creation: String,
    pub layers: Vec<Vec<String>>,
    pub steps: Vec<StepRecord>,
}

#[derive(Serialize)]
pub struct History {
    pub runs: Vec<RunRecord>,
    pub warnings: Vec<String>,
}

pub struct Tracker {
    folder: PathBuf,
    record_path: PathBuf,
    cancel_path: PathBuf,
    record: Mutex<RunRecord>,
    capture: Mutex<Option<Capture>>,
    start: Instant,
}

impl Tracker {
    pub fn start(plan: &Plan, kind: &str, target: &str) -> io::Result<Self> {
        let folder = folder()?;
        fs::create_dir_all(&folder)?;
        let pid = std::process::id();
        let creation = processes::identity(pid)?
            .ok_or_else(|| io::Error::other("No se pudo identificar el lanzador."))?;
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_nanos();
        let id = format!("{stamp}-{pid}");
        let record_path = folder.join(format!("{id}.json"));
        let cancel_path = folder.join(format!("{id}.cancel"));
        let record = RunRecord {
            version: VERSION,
            id,
            root: plan.root.clone(),
            kind: kind.into(),
            target: target.into(),
            status: "running".into(),
            started_unix_ms: processes::now_ms(),
            finished_unix_ms: None,
            elapsed_ms: 0,
            runner_pid: pid,
            runner_creation: creation,
            layers: plan.layers.clone(),
            steps: plan
                .layers
                .iter()
                .flatten()
                .map(|name| StepRecord {
                    task: name.clone(),
                    status: "pending".into(),
                    pid: None,
                    creation_id: None,
                    elapsed_ms: 0,
                    stdout_lines: 0,
                    stderr_lines: 0,
                })
                .collect(),
        };
        write_new(&record_path, &encode(&record)?)?;
        Ok(Self {
            folder,
            record_path,
            cancel_path,
            record: Mutex::new(record),
            capture: Mutex::new(None),
            start: Instant::now(),
        })
    }

    pub fn id(&self) -> String {
        self.record.lock().unwrap().id.clone()
    }

    pub fn enable_logs(&mut self) -> io::Result<()> {
        let capture = Capture::open(&self.record_path.with_extension("jsonl"))?;
        *self.capture.get_mut().unwrap() = Some(capture);
        Ok(())
    }

    pub(crate) fn output(&self, step: &str, channel: Channel, message: &str) {
        let mut capture = self.capture.lock().unwrap();
        if let Some(writer) = capture.as_mut()
            && let Err(error) = writer.append(step, channel, message)
        {
            *capture = None;
            eprintln!("MMaeTerm: se interrumpió la captura de registros: {error}");
        }
    }

    pub fn cancel_requested(&self) -> bool {
        self.cancel_path.is_file()
    }

    pub(crate) fn running(&self, name: &str, pid: u32) {
        self.update(|record| {
            if let Some(step) = record.steps.iter_mut().find(|step| step.task == name) {
                step.status = "running".into();
                step.pid = Some(pid);
                step.creation_id = processes::identity(pid).ok().flatten();
            }
        });
    }

    pub(crate) fn outcome(&self, outcome: &Outcome) {
        self.update(|record| set_outcome(record, outcome));
    }

    pub fn finish(&self, outcomes: Option<&[Outcome]>) {
        self.update(|record| {
            if let Some(outcomes) = outcomes {
                for outcome in outcomes {
                    set_outcome(record, outcome);
                }
                record.status = if outcomes.iter().all(|outcome| outcome.status == "ok") {
                    "ok"
                } else if outcomes.iter().any(|outcome| outcome.status == "cancelled") {
                    "cancelled"
                } else if outcomes.iter().any(|outcome| outcome.status == "timeout") {
                    "timeout"
                } else {
                    "failed"
                }
                .into();
            } else {
                record.status = "failed".into();
                for step in &mut record.steps {
                    if matches!(step.status.as_str(), "pending" | "running") {
                        step.status = "interrupted".into();
                    }
                }
            }
            record.finished_unix_ms = Some(processes::now_ms());
        });
        let _ = fs::remove_file(&self.cancel_path);
        prune(&self.folder);
    }

    fn update(&self, change: impl FnOnce(&mut RunRecord)) {
        let mut record = self.record.lock().unwrap();
        change(&mut record);
        record.elapsed_ms = self.start.elapsed().as_millis() as u64;
        if let Err(error) = encode(&record).and_then(|bytes| replace(&self.record_path, &bytes)) {
            eprintln!("MMaeTerm: no se pudo actualizar el historial: {error}");
        }
    }
}

fn set_outcome(record: &mut RunRecord, outcome: &Outcome) {
    if let Some(step) = record
        .steps
        .iter_mut()
        .find(|step| step.task == outcome.task)
    {
        step.status.clone_from(&outcome.status);
        step.elapsed_ms = outcome.elapsed_ms;
        step.stdout_lines = outcome.stdout_lines;
        step.stderr_lines = outcome.stderr_lines;
    }
}

pub fn list(directory: Option<&Path>, status: Option<&str>, limit: usize) -> io::Result<History> {
    if !(1..=1000).contains(&limit) {
        return Err(invalid("El límite debe estar entre 1 y 1000."));
    }
    let root = directory.map(fs::canonicalize).transpose()?;
    let folder = folder()?;
    let mut report = records(&folder)?;
    report.runs.retain(|run| {
        root.as_ref().is_none_or(|root| run.root.starts_with(root))
            && status.is_none_or(|status| run.status == status)
    });
    report.runs.sort_by(|a, b| {
        (b.status == "running")
            .cmp(&(a.status == "running"))
            .then(b.started_unix_ms.cmp(&a.started_unix_ms))
            .then(b.id.cmp(&a.id))
    });
    report.runs.truncate(limit);
    Ok(report)
}

pub fn show(id: &str) -> io::Result<RunRecord> {
    let mut record = read(&record_path(&folder()?, id)?)?;
    effective_status(&mut record);
    Ok(record)
}

pub fn request_cancel(id: &str) -> io::Result<RunRecord> {
    let folder = folder()?;
    let path = record_path(&folder, id)?;
    let record = read(&path)?;
    if record.status != "running"
        || processes::identity(record.runner_pid)?.as_deref()
            != Some(record.runner_creation.as_str())
    {
        return Err(invalid("Esta ejecución ya no está activa."));
    }
    let marker = folder.join(format!("{id}.cancel"));
    // Signal only this run's own coordinator; never send a signal to a PID.
    match OpenOptions::new().write(true).create_new(true).open(marker) {
        Ok(_) => (),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
        Err(error) => return Err(error),
    }
    Ok(record)
}

fn folder() -> io::Result<PathBuf> {
    env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .map(|path| path.join("MMaeTerm").join("runs"))
        .ok_or_else(|| invalid("LOCALAPPDATA no está disponible."))
}

fn record_path(folder: &Path, id: &str) -> io::Result<PathBuf> {
    if id.is_empty() || id.len() > 64 || !id.bytes().all(|b| b.is_ascii_digit() || b == b'-') {
        return Err(invalid("Identificador de ejecución inválido."));
    }
    Ok(folder.join(format!("{id}.json")))
}

pub(crate) fn log_file(id: &str) -> io::Result<PathBuf> {
    Ok(record_path(&folder()?, id)?.with_extension("jsonl"))
}

fn records(folder: &Path) -> io::Result<History> {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(History {
                runs: Vec::new(),
                warnings: Vec::new(),
            });
        }
        Err(error) => return Err(error),
    };
    let mut report = History {
        runs: Vec::new(),
        warnings: Vec::new(),
    };
    for entry in entries.take(5000) {
        let entry = entry?;
        if !entry.file_type()?.is_file() || entry.path().extension().is_none_or(|ext| ext != "json")
        {
            continue;
        }
        match read(&entry.path()) {
            Ok(mut record) => {
                effective_status(&mut record);
                report.runs.push(record);
            }
            Err(_) => report
                .warnings
                .push("Se omitió un registro de historial inválido o inaccesible.".into()),
        }
    }
    report.runs.sort_by(|a, b| {
        b.started_unix_ms
            .cmp(&a.started_unix_ms)
            .then(b.id.cmp(&a.id))
    });
    Ok(report)
}

fn effective_status(record: &mut RunRecord) {
    if record.status == "running" {
        match processes::identity(record.runner_pid) {
            Ok(identity) if identity.as_deref() != Some(record.runner_creation.as_str()) => {
                record.status = "interrupted".into();
                for step in &mut record.steps {
                    if matches!(step.status.as_str(), "pending" | "running") {
                        step.status = "interrupted".into();
                    }
                }
            }
            Err(_) => record.status = "unknown".into(),
            _ => record.elapsed_ms = processes::now_ms().saturating_sub(record.started_unix_ms),
        }
    }
}

fn prune(folder: &Path) {
    if let Ok(report) = records(folder) {
        for record in report
            .runs
            .into_iter()
            .filter(|run| !matches!(run.status.as_str(), "running" | "unknown"))
            .skip(RETAIN_FINISHED)
        {
            if let Ok(path) = record_path(folder, &record.id) {
                if fs::remove_file(&path).is_ok() {
                    let _ = fs::remove_file(path.with_extension("jsonl"));
                }
                let _ = fs::remove_file(folder.join(format!("{}.cancel", record.id)));
            }
        }
    }
}

fn read(path: &Path) -> io::Result<RunRecord> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_RECORD + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_RECORD {
        return Err(invalid("Registro demasiado grande."));
    }
    let record: RunRecord = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    if record.version != VERSION
        || path.file_stem().and_then(|id| id.to_str()) != Some(record.id.as_str())
        || record_path(path.parent().unwrap_or(Path::new(".")), &record.id).is_err()
        || !record.root.is_absolute()
    {
        return Err(invalid("Registro de historial incompatible."));
    }
    Ok(record)
}

fn encode(record: &RunRecord) -> io::Result<Vec<u8>> {
    serde_json::to_vec(record).map_err(io::Error::other)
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

fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let temp = path.with_extension("tmp");
    write_new(&temp, bytes)?;
    let result = fs::rename(&temp, path);
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
