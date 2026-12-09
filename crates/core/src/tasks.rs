use crate::history::Tracker;
use crate::job::{Cancel, Job};
use crate::logs::Channel;
use crate::ports::{self, Protocol};
use crate::{local_command, port_context, project};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::net::SocketAddr;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};
use winapi::um::winbase::{CREATE_NO_WINDOW, CREATE_SUSPENDED};

const CONFIG: &str = "mmaeterm.tasks.json";
const MAX_CONFIG: u64 = 256 * 1024;
const PARALLEL: usize = 4;
const DEFAULT_TIMEOUT: u32 = 300;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    version: u32,
    tasks: BTreeMap<String, Task>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Task {
    program: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    cwd: Option<PathBuf>,
    #[serde(default)]
    depends_on: Vec<String>,
    #[serde(default = "timeout_default")]
    timeout_seconds: u32,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    ports: Vec<u16>,
}

#[derive(Clone, Debug, Serialize)]
pub struct PortConflict {
    pub task: String,
    pub port: u16,
    pub protocol: Protocol,
    pub local: SocketAddr,
    pub pid: Option<u32>,
    pub process: Option<String>,
    pub origin: &'static str,
}

#[derive(Serialize)]
pub struct Plan {
    pub root: PathBuf,
    pub layers: Vec<Vec<String>>,
    pub steps: BTreeMap<String, Step>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub port_conflicts: Vec<PortConflict>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub port_warnings: Vec<String>,
}

#[derive(Serialize)]
pub struct Step {
    pub executable: PathBuf,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub timeout_seconds: u32,
    pub env_names: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ports: Vec<u16>,
    #[serde(skip)]
    env: BTreeMap<String, String>,
}

#[derive(Debug, Serialize)]
pub struct Outcome {
    pub task: String,
    pub status: String,
    pub elapsed_ms: u64,
    pub stdout_lines: u64,
    pub stderr_lines: u64,
}

pub struct ProjectTasks {
    root: PathBuf,
    config: Config,
}

impl ProjectTasks {
    pub fn load(directory: &Path) -> io::Result<Self> {
        let directory = fs::canonicalize(directory)?;
        if !directory.is_dir() {
            return Err(invalid("Selecciona una carpeta de proyecto."));
        }
        let root = directory
            .ancestors()
            .find(|dir| dir.join(CONFIG).is_file())
            .ok_or_else(|| {
                invalid("No se encontró mmaeterm.tasks.json en la carpeta o sus padres.")
            })?;
        let mut bytes = Vec::new();
        File::open(root.join(CONFIG))?
            .take(MAX_CONFIG + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_CONFIG {
            return Err(invalid("Configuración de tareas demasiado grande."));
        }
        let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes);
        let config: Config = serde_json::from_slice(bytes).map_err(io::Error::other)?;
        if config.version != 1 || config.tasks.is_empty() || config.tasks.len() > 128 {
            return Err(invalid(
                "La configuración requiere version 1 y entre 1 y 128 tareas.",
            ));
        }
        for (name, task) in &config.tasks {
            validate_name(name)?;
            task.validate()?;
            for dependency in &task.depends_on {
                if !config.tasks.contains_key(dependency) {
                    return Err(invalid(format!(
                        "{name}: dependencia inexistente {dependency}."
                    )));
                }
            }
        }
        // Validate the entire graph, including tasks outside the requested target.
        layers(&config.tasks, config.tasks.keys().cloned().collect())?;
        Ok(Self {
            root: root.to_path_buf(),
            config,
        })
    }

    pub fn names(&self) -> Vec<&str> {
        self.config.tasks.keys().map(String::as_str).collect()
    }

    pub fn plan(&self, name: &str) -> io::Result<Plan> {
        let mut selected = BTreeSet::new();
        let mut queue = vec![name.to_owned()];
        while let Some(name) = queue.pop() {
            let task = self
                .config
                .tasks
                .get(&name)
                .ok_or_else(|| invalid(format!("Tarea desconocida: {name}.")))?;
            if selected.insert(name) {
                queue.extend(task.depends_on.iter().cloned());
            }
        }
        let layers = layers(&self.config.tasks, selected.clone())?;
        let steps = selected
            .into_iter()
            .map(|name| {
                self.config.tasks[&name]
                    .resolve(&self.root)
                    .map(|step| (name, step))
            })
            .collect::<io::Result<BTreeMap<_, _>>>()?;
        let mut plan = Plan {
            root: self.root.clone(),
            layers,
            steps,
            port_conflicts: Vec::new(),
            port_warnings: Vec::new(),
        };
        plan.check_expected_ports();
        Ok(plan)
    }
}

impl Task {
    fn validate(&self) -> io::Result<()> {
        let program = self.program.strip_suffix(".exe").unwrap_or(&self.program);
        if program.is_empty()
            || !program
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
        {
            return Err(invalid("El programa debe ser un ejecutable de PATH o npm."));
        }
        if !(1..=86400).contains(&self.timeout_seconds) {
            return Err(invalid("timeout_seconds debe estar entre 1 y 86400."));
        }
        for (name, value) in &self.env {
            if name.is_empty()
                || !name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
                || value.contains('\0')
            {
                return Err(invalid("Variable de entorno inválida."));
            }
        }
        if self.args.len() > 128 || self.args.iter().any(|arg| arg.contains('\0')) {
            return Err(invalid("Argumentos inválidos de tarea."));
        }
        if self.ports.len() > 32 || self.ports.contains(&0) {
            return Err(invalid(
                "ports admite hasta 32 puertos válidos entre 1 y 65535.",
            ));
        }
        if self.cwd.as_ref().is_some_and(|cwd| {
            cwd.is_absolute()
                || cwd.has_root()
                || cwd.components().any(|component| {
                    matches!(
                        component,
                        std::path::Component::Prefix(_) | std::path::Component::ParentDir
                    )
                })
        }) {
            return Err(invalid(
                "cwd debe ser una ruta relativa dentro del proyecto.",
            ));
        }
        if self.program == "npm" {
            match self.args.as_slice() {
                [run, script] if run == "run" => validate_name(script)?,
                _ => {
                    return Err(invalid(
                        "npm admite argumentos [\"run\", \"nombre-script\"].",
                    ));
                }
            }
        }
        Ok(())
    }

    fn resolve(&self, root: &Path) -> io::Result<Step> {
        let cwd = fs::canonicalize(root.join(self.cwd.as_deref().unwrap_or(Path::new("."))))?;
        if !cwd.starts_with(root) || !cwd.is_dir() {
            return Err(invalid("La carpeta debe estar dentro del proyecto."));
        }
        let executable = if self.program == "npm" {
            let manifest = project::inspect(&cwd)?;
            if manifest.root != cwd || !manifest.scripts.contains(&self.args[1]) {
                return Err(invalid(format!(
                    "Script npm desconocido en {}: {}",
                    cwd.display(),
                    self.args[1]
                )));
            }
            local_command::find("npm.cmd")?
        } else {
            let name = self.program.strip_suffix(".exe").unwrap_or(&self.program);
            local_command::find(&format!("{name}.exe"))?
        };
        let mut ports = self.ports.clone();
        ports.sort_unstable();
        ports.dedup();
        Ok(Step {
            executable,
            cwd,
            args: self.args.clone(),
            timeout_seconds: self.timeout_seconds,
            env_names: self.env.keys().cloned().collect(),
            ports,
            env: self.env.clone(),
        })
    }
}

pub fn npm_plan(
    directory: &Path,
    script: &str,
    timeout: Option<u32>,
    env: BTreeMap<String, String>,
) -> io::Result<Plan> {
    validate_name(script)?;
    let project = project::inspect(directory)?;
    let root = fs::canonicalize(project.root)?;
    let task = Task {
        program: "npm".into(),
        args: vec!["run".into(), script.into()],
        cwd: None,
        depends_on: Vec::new(),
        timeout_seconds: timeout.unwrap_or(DEFAULT_TIMEOUT),
        env,
        ports: Vec::new(),
    };
    task.validate()?;
    let step = task.resolve(&root)?;
    Ok(Plan {
        root,
        layers: vec![vec![script.to_owned()]],
        steps: BTreeMap::from([(script.to_owned(), step)]),
        port_conflicts: Vec::new(),
        port_warnings: Vec::new(),
    })
}

pub fn action_plan(directory: &Path, id: &str) -> io::Result<Plan> {
    let project = project::inspect(directory)?;
    let action = project
        .actions
        .iter()
        .find(|action| action.id == id)
        .ok_or_else(|| invalid("Acción no disponible para este proyecto."))?;
    let root = fs::canonicalize(&project.root)?;
    // Batch launchers receive only the fixed arguments from the action
    // catalogue; configuration files cannot supply arbitrary batch arguments.
    let executable = if matches!(action.program, "flutter" | "dart") {
        local_command::find(&format!("{}.exe", action.program))
            .or_else(|_| local_command::find(&format!("{}.bat", action.program)))?
    } else {
        local_command::find(&format!("{}.exe", action.program))?
    };
    let step = Step {
        executable,
        args: action.args.iter().map(|arg| (*arg).to_owned()).collect(),
        cwd: root.clone(),
        timeout_seconds: action.timeout_seconds,
        env_names: Vec::new(),
        ports: Vec::new(),
        env: BTreeMap::new(),
    };
    Ok(Plan {
        root,
        layers: vec![vec![id.to_owned()]],
        steps: BTreeMap::from([(id.to_owned(), step)]),
        port_conflicts: Vec::new(),
        port_warnings: Vec::new(),
    })
}

fn layers(
    tasks: &BTreeMap<String, Task>,
    mut remaining: BTreeSet<String>,
) -> io::Result<Vec<Vec<String>>> {
    let mut completed = BTreeSet::new();
    let mut layers = Vec::new();
    while !remaining.is_empty() {
        let ready: Vec<_> = remaining
            .iter()
            .filter(|name| {
                tasks[*name]
                    .depends_on
                    .iter()
                    .all(|dependency| completed.contains(dependency))
            })
            .cloned()
            .collect();
        if ready.is_empty() {
            return Err(invalid("Dependencias cíclicas en las tareas."));
        }
        for name in &ready {
            remaining.remove(name);
            completed.insert(name.clone());
        }
        layers.push(ready);
    }
    Ok(layers)
}

impl Plan {
    pub fn check_expected_ports(&mut self) {
        self.port_conflicts.clear();
        self.port_warnings.clear();
        let expected: BTreeSet<u16> = self
            .steps
            .values()
            .flat_map(|step| step.ports.iter().copied())
            .collect();
        if expected.is_empty() {
            return;
        }
        let mut owners: BTreeMap<u16, Vec<&str>> = BTreeMap::new();
        for (name, step) in &self.steps {
            for &port in &step.ports {
                owners.entry(port).or_default().push(name.as_str());
            }
        }
        for (port, tasks) in owners {
            if tasks.len() > 1 {
                self.port_warnings.push(format!(
                    "El puerto {port} está declarado en varias tareas del plan: {}.",
                    tasks.join(", ")
                ));
            }
        }
        match port_context::inventory_with_origin(None, &ports::Filter::default()) {
            Ok((_, inventory)) => {
                self.port_warnings.extend(inventory.warnings);
                self.port_conflicts = match_port_conflicts(&self.steps, &inventory.endpoints);
            }
            Err(error) => self.port_warnings.push(format!(
                "No se pudieron comprobar conflictos de puertos: {error}"
            )),
        }
    }

    pub fn run(&self, tracker: Option<&Tracker>) -> io::Result<Vec<Outcome>> {
        let _cancel = Cancel::install()?;
        let mut outcomes = Vec::new();
        for layer in &self.layers {
            for batch in layer.chunks(PARALLEL) {
                if cancelled(tracker) {
                    return Ok(mark_skipped(self, outcomes, "cancelled"));
                }
                let results = thread::scope(|scope| {
                    batch
                        .iter()
                        .map(|name| {
                            let step = &self.steps[name];
                            scope.spawn(move || execute(name, step, tracker))
                        })
                        .collect::<Vec<_>>()
                        .into_iter()
                        .map(|worker| {
                            worker
                                .join()
                                .map_err(|_| io::Error::other("Error interno de ejecución."))
                        })
                        .collect::<io::Result<Vec<_>>>()
                })?;
                let failed = results.iter().any(|outcome| outcome.status != "ok");
                outcomes.extend(results);
                if failed {
                    let status = if cancelled(tracker) {
                        "cancelled"
                    } else {
                        "skipped"
                    };
                    return Ok(mark_skipped(self, outcomes, status));
                }
            }
        }
        Ok(outcomes)
    }
}

fn mark_skipped(plan: &Plan, mut outcomes: Vec<Outcome>, status: &str) -> Vec<Outcome> {
    for name in plan.layers.iter().flatten() {
        if !outcomes.iter().any(|outcome| &outcome.task == name) {
            outcomes.push(Outcome {
                task: name.clone(),
                status: status.into(),
                elapsed_ms: 0,
                stdout_lines: 0,
                stderr_lines: 0,
            });
        }
    }
    outcomes
}

fn cancelled(tracker: Option<&Tracker>) -> bool {
    Cancel::requested() || tracker.is_some_and(Tracker::cancel_requested)
}

fn execute(name: &str, step: &Step, tracker: Option<&Tracker>) -> Outcome {
    let start = Instant::now();
    let (status, stdout_lines, stderr_lines) = match execute_step(name, step, tracker) {
        Ok(result) => result,
        Err(error) => {
            if let Some(tracker) = tracker {
                tracker.output(name, Channel::Stderr, &format!("Error: {error}"));
            }
            eprintln!("[{name}] {error}");
            ("error".to_owned(), 0, 0)
        }
    };
    let outcome = Outcome {
        task: name.to_owned(),
        status,
        elapsed_ms: start.elapsed().as_millis() as u64,
        stdout_lines,
        stderr_lines,
    };
    if let Some(tracker) = tracker {
        tracker.outcome(&outcome);
    }
    outcome
}

fn execute_step(
    name: &str,
    step: &Step,
    tracker: Option<&Tracker>,
) -> io::Result<(String, u64, u64)> {
    if cancelled(tracker) {
        return Ok(("cancelled".into(), 0, 0));
    }
    let job = Job::new()?;
    let mut child = Command::new(&step.executable)
        .args(&step.args)
        .current_dir(&step.cwd)
        .envs(&step.env)
        .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Err(error) = job.start(&child) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(error);
    }
    if let Some(tracker) = tracker {
        tracker.running(name, child.id());
    }
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let deadline = Instant::now() + Duration::from_secs(step.timeout_seconds.into());
    thread::scope(|scope| {
        let output = scope.spawn(move || stream(name, stdout, Channel::Stdout, tracker));
        let errors = scope.spawn(move || stream(name, stderr, Channel::Stderr, tracker));
        let status = loop {
            if cancelled(tracker) {
                break Ok("cancelled".to_owned());
            }
            if Instant::now() >= deadline {
                break Ok("timeout".to_owned());
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    break Ok(if status.success() {
                        "ok".into()
                    } else {
                        format!("exit:{}", status.code().unwrap_or(1))
                    });
                }
                Ok(None) => thread::sleep(Duration::from_millis(25)),
                Err(error) => break Err(error),
            }
        };
        // Closing the job also terminates descendants holding output pipes open.
        drop(job);
        let _ = child.wait();
        let stdout_lines = output.join().unwrap_or(0);
        let stderr_lines = errors.join().unwrap_or(0);
        status.map(|status| (status, stdout_lines, stderr_lines))
    })
}

fn stream(name: &str, mut reader: impl Read, channel: Channel, tracker: Option<&Tracker>) -> u64 {
    let mut chunk = [0u8; 4096];
    let mut line = Vec::with_capacity(4096);
    let mut lines = 0u64;
    let mut emit = |line: &[u8]| {
        let text: String = String::from_utf8_lossy(line)
            .chars()
            .filter(|ch| *ch == '\t' || !ch.is_control())
            .collect();
        if !text.is_empty() {
            println!("[{name}] {text}");
            if let Some(tracker) = tracker {
                tracker.output(name, channel, &text);
            }
            lines += 1;
        }
    };
    while let Ok(count) = reader.read(&mut chunk) {
        if count == 0 {
            break;
        }
        for byte in &chunk[..count] {
            if *byte == b'\n' || line.len() >= 8192 {
                emit(&line);
                line.clear();
            }
            if *byte != b'\n' {
                line.push(*byte);
            }
        }
    }
    emit(&line);
    lines
}

fn validate_name(name: &str) -> io::Result<()> {
    if name.is_empty()
        || name.len() > 80
        || name.starts_with('-')
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b':' | b'.'))
    {
        return Err(invalid("Nombre de tarea o script inválido."));
    }
    Ok(())
}
fn timeout_default() -> u32 {
    DEFAULT_TIMEOUT
}
fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

fn match_port_conflicts(
    steps: &BTreeMap<String, Step>,
    endpoints: &[ports::Endpoint],
) -> Vec<PortConflict> {
    let mut conflicts = Vec::new();
    for (task, step) in steps {
        for &port in &step.ports {
            for endpoint in endpoints
                .iter()
                .filter(|row| row.local.port() == port && matches!(row.state, "LISTEN" | "BOUND"))
            {
                conflicts.push(PortConflict {
                    task: task.clone(),
                    port,
                    protocol: endpoint.protocol,
                    local: endpoint.local,
                    pid: endpoint.pid,
                    process: endpoint
                        .process
                        .as_ref()
                        .and_then(|process| process.name.clone()),
                    origin: endpoint.origin(),
                });
            }
        }
    }
    conflicts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_conflicts_only_for_active_listeners_on_expected_ports() {
        let step = Step {
            executable: PathBuf::from("node.exe"),
            args: vec!["server.js".into()],
            cwd: PathBuf::from("."),
            timeout_seconds: 60,
            env_names: Vec::new(),
            ports: vec![3000, 5432],
            env: BTreeMap::new(),
        };
        let steps = BTreeMap::from([("api".into(), step)]);
        let endpoints = vec![
            ports::Endpoint {
                protocol: Protocol::Tcp,
                local: ([127, 0, 0, 1], 3000).into(),
                remote: None,
                state: "LISTEN",
                pid: Some(4242),
                process: Some(ports::Process {
                    name: Some("node.exe".into()),
                    path: None,
                    status: "available",
                }),
                opened_unix_ms: None,
                label: None,
                project: None,
                docker: None,
            },
            ports::Endpoint {
                protocol: Protocol::Tcp,
                local: ([127, 0, 0, 1], 5432).into(),
                remote: Some(([127, 0, 0, 1], 55555).into()),
                state: "ESTABLISHED",
                pid: Some(1111),
                process: None,
                opened_unix_ms: None,
                label: None,
                project: None,
                docker: None,
            },
        ];
        let conflicts = match_port_conflicts(&steps, &endpoints);
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].task, "api");
        assert_eq!(conflicts[0].port, 3000);
        assert_eq!(conflicts[0].pid, Some(4242));
        assert_eq!(conflicts[0].process.as_deref(), Some("node.exe"));
    }
}
