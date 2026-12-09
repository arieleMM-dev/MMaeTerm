//! On-demand checks of local services and MMaeTerm-owned process trees.
use crate::{history, http, ports, processes};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const FILE: &str = "mmaeterm.health.json";
const MAX_CHECKS: usize = 8;
const MAX_CONFIG: u64 = 64 * 1024;
const MAX_ALERTS: usize = 24;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    version: u8,
    interval_ms: Option<u64>,
    failure_threshold: Option<u8>,
    #[serde(default)]
    alerts: bool,
    checks: BTreeMap<String, Probe>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Probe {
    Http {
        url: String,
        status: Option<u16>,
        timeout_ms: Option<u64>,
    },
    Tcp {
        address: SocketAddr,
        timeout_ms: Option<u64>,
    },
    Task {
        task: String,
    },
    TaskPort {
        task: String,
        address: SocketAddr,
    },
}

impl Probe {
    fn validate(&self) -> io::Result<()> {
        match self {
            Self::Http {
                url,
                status,
                timeout_ms,
            } => {
                http::local_health_target(url)?;
                if status.is_some_and(|status| !(200..=599).contains(&status)) {
                    return Err(invalid("Indica un estado HTTP esperado entre 200 y 599."));
                }
                validate_timeout(*timeout_ms)?;
            }
            Self::Tcp {
                address,
                timeout_ms,
            } => {
                validate_address(*address)?;
                validate_timeout(*timeout_ms)?;
            }
            Self::Task { task } => validate_name(task)?,
            Self::TaskPort { task, address } => {
                validate_name(task)?;
                validate_address(*address)?;
            }
        }
        Ok(())
    }

    fn target(&self) -> String {
        match self {
            Self::Http { url, .. } => url.clone(),
            Self::Tcp { address, .. } => address.to_string(),
            Self::Task { task } => task.clone(),
            Self::TaskPort { task, address } => format!("{task} · {address}"),
        }
    }

    fn kind(&self) -> &'static str {
        match self {
            Self::Http { .. } => "http",
            Self::Tcp { .. } => "tcp",
            Self::Task { .. } => "task",
            Self::TaskPort { .. } => "task_port",
        }
    }

    fn task(&self) -> Option<&str> {
        match self {
            Self::Task { task } | Self::TaskPort { task, .. } => Some(task),
            _ => None,
        }
    }

    fn observe(&self, context: &Context, budget: Duration) -> (State, String) {
        let remaining =
            |timeout: Option<u64>| budget.min(Duration::from_millis(timeout.unwrap_or(1200)));
        match self {
            Self::Http {
                url,
                status,
                timeout_ms,
            } => match http::local_health_status(url, remaining(*timeout_ms)) {
                Ok(code) if status.map_or((200..=299).contains(&code), |status| status == code) => {
                    (State::Ready, format!("HTTP {code}"))
                }
                Ok(code) => (
                    State::Down,
                    format!(
                        "HTTP {code} · se esperaba {}",
                        status.map_or_else(|| "2xx".into(), |code| code.to_string())
                    ),
                ),
                Err(error) => (connection_state(&error), error.to_string()),
            },
            Self::Tcp {
                address,
                timeout_ms,
            } => match TcpStream::connect_timeout(
                address,
                remaining(*timeout_ms).max(Duration::from_millis(1)),
            ) {
                Ok(_) => (State::Ready, "Acepta conexiones TCP".into()),
                Err(error) => (connection_state(&error), format!("Conexión TCP · {error}")),
            },
            Self::Task { task } => context.task(task).process(),
            Self::TaskPort { task, address } => context.port(task, *address),
        }
    }
}

fn connection_state(error: &io::Error) -> State {
    match error.kind() {
        io::ErrorKind::TimedOut
        | io::ErrorKind::ConnectionRefused
        | io::ErrorKind::ConnectionAborted
        | io::ErrorKind::ConnectionReset => State::Down,
        _ => State::Unknown,
    }
}

fn validate_timeout(timeout: Option<u64>) -> io::Result<()> {
    if timeout.is_some_and(|ms| !(100..=5000).contains(&ms)) {
        return Err(invalid(
            "Cada comprobación admite un timeout entre 100 y 5000 ms.",
        ));
    }
    Ok(())
}

fn validate_address(address: SocketAddr) -> io::Result<()> {
    if !address.ip().is_loopback() || address.port() == 0 {
        return Err(invalid(
            "Indica una IP de loopback con puerto, como 127.0.0.1:4321.",
        ));
    }
    Ok(())
}

fn validate_name(name: &str) -> io::Result<()> {
    if name.is_empty()
        || name.len() > 96
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.:".contains(&byte))
    {
        return Err(invalid(
            "Los nombres admiten letras, números, punto, dos puntos, guion y guion bajo.",
        ));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Ready,
    Down,
    Conflict,
    Unknown,
}

impl State {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ready => "Disponible",
            Self::Down => "No disponible",
            Self::Conflict => "Conflicto",
            Self::Unknown => "Sin verificar",
        }
    }
}

#[derive(Serialize)]
pub struct Item {
    pub name: String,
    pub kind: &'static str,
    pub target: String,
}

#[derive(Serialize)]
pub struct Sample {
    pub item: Item,
    pub state: State,
    pub detail: String,
    pub elapsed_ms: u64,
}

#[derive(Serialize)]
pub struct Report {
    pub observed_unix_ms: u64,
    pub elapsed_ms: u64,
    pub checks: Vec<Sample>,
}

impl Report {
    pub fn ready(&self) -> bool {
        self.checks.iter().all(|check| check.state == State::Ready)
    }
}

pub struct Plan {
    root: PathBuf,
    config: Config,
}

impl Plan {
    pub fn load(directory: &Path) -> io::Result<Self> {
        let directory = fs::canonicalize(directory)?;
        if !directory.is_dir() {
            return Err(invalid("Indica una carpeta de proyecto."));
        }
        let path = directory
            .ancestors()
            .take(32)
            .map(|directory| directory.join(FILE))
            .find(|path| path.is_file())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "Sin comprobaciones. Crea MMAeTerm Salud con mmaeterm health init.",
                )
            })?;
        let mut data = Vec::new();
        File::open(&path)?
            .take(MAX_CONFIG + 1)
            .read_to_end(&mut data)?;
        if data.len() as u64 > MAX_CONFIG {
            return Err(invalid("La configuración de Salud supera 64 KiB."));
        }
        let config: Config = serde_json::from_slice(
            data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&data),
        )
        .map_err(|error| {
            invalid(&format!(
                "Configuración de Salud inválida en línea {}, columna {}.",
                error.line(),
                error.column()
            ))
        })?;
        if config.version != 1 || !(1..=MAX_CHECKS).contains(&config.checks.len()) {
            return Err(invalid("Usa la versión 1 y entre 1 y 8 comprobaciones."));
        }
        if !(1000..=30000).contains(&config.interval_ms.unwrap_or(2500))
            || !(1..=5).contains(&config.failure_threshold.unwrap_or(2))
        {
            return Err(invalid(
                "Usa un intervalo entre 1000 y 30000 ms y un umbral de 1 a 5 muestras.",
            ));
        }
        for (name, probe) in &config.checks {
            validate_name(name)?;
            probe
                .validate()
                .map_err(|error| invalid(&format!("{name} · {error}")))?;
        }
        Ok(Self {
            root: path.parent().expect("config parent").into(),
            config,
        })
    }

    pub fn interval(&self) -> Duration {
        Duration::from_millis(self.config.interval_ms.unwrap_or(2500))
    }

    pub fn alerts_enabled(&self) -> bool {
        self.config.alerts
    }

    pub fn checks(&self) -> impl Iterator<Item = Item> + '_ {
        self.config
            .checks
            .iter()
            .map(|(name, probe)| item(name, probe))
    }

    pub fn sample(&self, budget: Duration) -> Report {
        let start = Instant::now();
        let observed_unix_ms = processes::now_ms();
        let context = Context::load(&self.root, self.config.checks.values());
        let checks = std::thread::scope(|scope| {
            self.config
                .checks
                .iter()
                .map(|(name, probe)| {
                    let context = &context;
                    let handle = scope.spawn(move || {
                        let started = Instant::now();
                        let remaining = budget.saturating_sub(start.elapsed());
                        let (state, detail) = if remaining.is_zero() {
                            (State::Unknown, "Se agotó el tiempo de la muestra.".into())
                        } else {
                            probe.observe(context, remaining)
                        };
                        Sample {
                            item: item(name, probe),
                            state,
                            detail,
                            elapsed_ms: started.elapsed().as_millis() as u64,
                        }
                    });
                    (name, probe, handle)
                })
                .collect::<Vec<_>>()
                .into_iter()
                .map(|(name, probe, handle)| {
                    handle.join().unwrap_or_else(|_| Sample {
                        item: item(name, probe),
                        state: State::Unknown,
                        detail: "La comprobación no terminó.".into(),
                        elapsed_ms: 0,
                    })
                })
                .collect()
        });
        Report {
            observed_unix_ms,
            elapsed_ms: start.elapsed().as_millis() as u64,
            checks,
        }
    }

    pub fn tracker(&self) -> Tracker {
        Tracker {
            enabled: self.config.alerts,
            threshold: self.config.failure_threshold.unwrap_or(2),
            states: BTreeMap::new(),
            alerts: VecDeque::new(),
        }
    }
}

fn item(name: &str, probe: &Probe) -> Item {
    Item {
        name: name.into(),
        kind: probe.kind(),
        target: probe.target(),
    }
}

#[derive(Default)]
struct TaskState {
    roots: BTreeSet<u32>,
    family: BTreeSet<u32>,
    uncertain: bool,
}

impl TaskState {
    fn process(&self) -> (State, String) {
        if let Some(pid) = self.roots.first() {
            (State::Ready, format!("Tarea administrada · PID {pid}"))
        } else if self.uncertain {
            (
                State::Unknown,
                "No se pudo verificar la identidad de la tarea.".into(),
            )
        } else {
            (State::Down, "Sin proceso administrado activo.".into())
        }
    }
}

struct Context {
    tasks: BTreeMap<String, TaskState>,
    ports: Option<ports::Inventory>,
}

impl Context {
    fn load<'a>(root: &Path, probes: impl Iterator<Item = &'a Probe> + Clone) -> Self {
        let names: BTreeSet<_> = probes.clone().filter_map(Probe::task).collect();
        let history = (!names.is_empty()).then(|| history::list(Some(root), Some("running"), 201));
        let mut tasks = BTreeMap::new();
        for name in names {
            let with_port = probes
                .clone()
                .any(|probe| matches!(probe, Probe::TaskPort { task, .. } if task == name));
            let mut observed = TaskState::default();
            if let Some(Ok(report)) = &history {
                observed.uncertain = !report.warnings.is_empty() || report.runs.len() == 201;
                let steps = report
                    .runs
                    .iter()
                    .filter(|run| run.root == root)
                    .flat_map(|run| &run.steps)
                    .filter(|step| step.task == name && step.status == "running");
                let mut verified = Vec::new();
                for step in steps {
                    let Some((pid, identity)) = step.pid.zip(step.creation_id.as_deref()) else {
                        observed.uncertain = true;
                        continue;
                    };
                    match processes::identity(pid) {
                        Ok(Some(current)) if current == identity => {
                            observed.roots.insert(pid);
                            verified.push((pid, identity));
                        }
                        Ok(_) => (),
                        Err(_) => observed.uncertain = true,
                    }
                }
                if with_port {
                    match processes::tracked_pids(&verified) {
                        Ok(pids) => observed.family = pids,
                        Err(_) => observed.uncertain = true,
                    }
                }
            } else {
                observed.uncertain = true;
            }
            tasks.insert(name.to_owned(), observed);
        }
        let ports = probes
            .clone()
            .any(|probe| matches!(probe, Probe::TaskPort { .. }))
            .then(|| {
                ports::list(&ports::Filter {
                    protocol: Some(ports::Protocol::Tcp),
                    ..Default::default()
                })
            });
        Self { tasks, ports }
    }

    fn task(&self, name: &str) -> &TaskState {
        &self.tasks[name]
    }

    fn port(&self, name: &str, address: SocketAddr) -> (State, String) {
        let task = self.task(name);
        let Some(inventory) = &self.ports else {
            return (State::Unknown, "No se pudo leer el inventario TCP.".into());
        };
        let mut owned = false;
        let mut unknown = false;
        for endpoint in inventory.endpoints.iter().filter(|endpoint| {
            endpoint.local.port() == address.port()
                && (endpoint.local.ip() == address.ip()
                    || (endpoint.local.is_ipv4() == address.is_ipv4()
                        && endpoint.local.ip().is_unspecified()))
        }) {
            match endpoint.pid {
                Some(pid) if task.family.contains(&pid) => owned = true,
                Some(pid) if !task.uncertain => {
                    return (
                        State::Conflict,
                        format!("Puerto ocupado por PID {pid} fuera de la tarea {name}."),
                    );
                }
                _ => unknown = true,
            }
        }
        if unknown || !inventory.warnings.is_empty() {
            (
                State::Unknown,
                "Propietario del puerto sin verificar.".into(),
            )
        } else if owned {
            (State::Ready, format!("En escucha · tarea {name}"))
        } else {
            (State::Down, "Sin escucha TCP para la tarea.".into())
        }
    }
}

#[derive(Clone, Serialize)]
pub struct Alert {
    pub name: String,
    pub state: State,
    pub observed_unix_ms: u64,
    pub detail: String,
}

impl Alert {
    pub fn line(&self) -> String {
        let status = if self.state == State::Ready {
            "Recuperada"
        } else {
            self.state.label()
        };
        format!("{} · {} · {}", self.name, status, self.detail)
    }
}

#[derive(Default)]
struct Streak {
    stable: Option<State>,
    pending: Option<State>,
    samples: u8,
}

pub struct Tracker {
    enabled: bool,
    threshold: u8,
    states: BTreeMap<String, Streak>,
    alerts: VecDeque<Alert>,
}

impl Tracker {
    pub fn observe(&mut self, report: &Report) -> Vec<Alert> {
        let mut new = Vec::new();
        if !self.enabled {
            return new;
        }
        for check in &report.checks {
            let streak = self.states.entry(check.item.name.clone()).or_default();
            if check.state == State::Unknown || streak.stable == Some(check.state) {
                streak.pending = None;
                streak.samples = 0;
                continue;
            }
            if streak.pending == Some(check.state) {
                streak.samples = streak.samples.saturating_add(1);
            } else {
                streak.pending = Some(check.state);
                streak.samples = 1;
            }
            if check.state != State::Ready && streak.samples < self.threshold {
                continue;
            }
            let previous = streak.stable.replace(check.state);
            streak.pending = None;
            streak.samples = 0;
            if previous.is_none() && check.state == State::Ready {
                continue;
            }
            let alert = Alert {
                name: check.item.name.clone(),
                state: check.state,
                observed_unix_ms: report.observed_unix_ms,
                detail: check.detail.clone(),
            };
            if self.alerts.len() == MAX_ALERTS {
                self.alerts.pop_back();
            }
            self.alerts.push_front(alert.clone());
            new.push(alert);
        }
        new
    }

    pub fn alerts(&self) -> impl Iterator<Item = &Alert> {
        self.alerts.iter()
    }
}

pub fn init(directory: &Path) -> io::Result<PathBuf> {
    let path = directory.join(FILE);
    let template = r#"{
  "version": 1,
  "interval_ms": 2500,
  "failure_threshold": 2,
  "alerts": true,
  "checks": {
    "web": { "type": "http", "url": "http://127.0.0.1:4321/health", "timeout_ms": 1200 },
    "puerto_web": { "type": "tcp", "address": "127.0.0.1:4321", "timeout_ms": 500 }
  }
}"#;
    let mut out = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    writeln!(out, "{template}")?;
    Ok(path)
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alerts_require_consecutive_failures_and_report_recovery_once() {
        let mut tracker = Tracker {
            enabled: true,
            threshold: 2,
            states: BTreeMap::new(),
            alerts: VecDeque::new(),
        };
        let report = |state| Report {
            observed_unix_ms: 1,
            elapsed_ms: 0,
            checks: vec![Sample {
                item: Item {
                    name: "api".into(),
                    kind: "tcp",
                    target: "127.0.0.1:4321".into(),
                },
                state,
                detail: state.label().into(),
                elapsed_ms: 1,
            }],
        };
        for state in [State::Ready, State::Down, State::Unknown, State::Down] {
            assert!(tracker.observe(&report(state)).is_empty());
        }
        assert_eq!(tracker.observe(&report(State::Down))[0].state, State::Down);
        assert!(tracker.observe(&report(State::Down)).is_empty());
        assert!(tracker.observe(&report(State::Unknown)).is_empty());
        assert_eq!(
            tracker.observe(&report(State::Ready))[0].state,
            State::Ready
        );
        assert!(tracker.observe(&report(State::Ready)).is_empty());
        assert_eq!(
            tracker
                .alerts()
                .map(|alert| alert.state)
                .collect::<Vec<_>>(),
            [State::Ready, State::Down]
        );
    }
}
