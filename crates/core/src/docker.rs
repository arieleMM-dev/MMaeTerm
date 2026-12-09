use crate::local_command::{self, Output};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::env;
use std::io;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::Command;
use std::thread;
use std::time::Duration;

mod compose;
pub use compose::{Compose, ComposeAction};

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Containers,
    Images,
    Networks,
    Volumes,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Containers => "Contenedores",
            Self::Images => "Imágenes",
            Self::Networks => "Redes",
            Self::Volumes => "Volúmenes",
        }
    }

    pub fn columns(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Containers => &[
                ("name", "Names"),
                ("id", "ID"),
                ("image", "Image"),
                ("state", "State"),
                ("status", "Status"),
                ("ports", "Ports"),
            ],
            Self::Images => &[
                ("repository", "Repository"),
                ("tag", "Tag"),
                ("id", "ID"),
                ("size", "Size"),
            ],
            Self::Networks => &[
                ("name", "Name"),
                ("id", "ID"),
                ("driver", "Driver"),
                ("scope", "Scope"),
            ],
            Self::Volumes => &[("name", "Name"), ("driver", "Driver"), ("scope", "Scope")],
        }
    }

    fn command(self) -> &'static [&'static str] {
        match self {
            Self::Containers => &["container", "ls", "--all"],
            Self::Images => &["image", "ls"],
            Self::Networks => &["network", "ls"],
            Self::Volumes => &["volume", "ls"],
        }
    }
}

#[derive(Clone, Copy)]
pub enum Query {
    Status,
    Inventory,
    List(Kind),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Start,
    Stop,
    Pause,
    Resume,
    Restart,
}

impl Action {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "start" => Some(Self::Start),
            "stop" => Some(Self::Stop),
            "pause" => Some(Self::Pause),
            "resume" | "unpause" => Some(Self::Resume),
            "restart" => Some(Self::Restart),
            _ => None,
        }
    }

    pub fn verb(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Pause => "pause",
            Self::Resume => "unpause",
            Self::Restart => "restart",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Start => "Iniciar",
            Self::Stop => "Detener",
            Self::Pause => "Pausar",
            Self::Resume => "Reanudar",
            Self::Restart => "Reiniciar",
        }
    }
}

pub struct Container {
    docker: Docker,
    id: String,
    pub name: String,
    platform: String,
}

impl Container {
    pub fn resolve(reference: &str) -> io::Result<Self> {
        if reference.is_empty()
            || reference.len() > 255
            || !reference.as_bytes()[0].is_ascii_alphanumeric()
            || !reference
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Identificador de contenedor inválido.",
            ));
        }
        let docker = Docker::open()?;
        let output = docker.run(
            &[
                "container",
                "inspect",
                "--format",
                "{{json .Id}} {{json .Name}} {{json .Platform}}",
                "--",
                reference,
            ],
            16 * 1024,
        )?;
        if !output.status.success() {
            return Err(failed(&output));
        }
        let mut fields = serde_json::Deserializer::from_slice(&output.stdout).into_iter::<String>();
        let invalid = || io::Error::other("Docker no devolvió la identidad del contenedor.");
        let id = fields
            .next()
            .transpose()
            .map_err(io::Error::other)?
            .ok_or_else(invalid)?;
        let name = fields
            .next()
            .transpose()
            .map_err(io::Error::other)?
            .ok_or_else(invalid)?;
        let platform = fields
            .next()
            .transpose()
            .map_err(io::Error::other)?
            .ok_or_else(invalid)?;
        if id.len() != 64
            || !id.bytes().all(|byte| byte.is_ascii_hexdigit())
            || fields.next().is_some()
        {
            return Err(invalid());
        }
        Ok(Self {
            docker,
            id,
            name: name.trim_start_matches('/').to_owned(),
            platform,
        })
    }

    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    pub fn endpoint(&self) -> &str {
        &self.docker.host
    }

    pub fn apply(&self, action: Action) -> io::Result<()> {
        let output = self.docker.run_with_timeout(
            &["container", action.verb(), "--", &self.id],
            16 * 1024,
            Duration::from_secs(45),
        )?;
        if !output.status.success() {
            return Err(failed(&output));
        }
        Ok(())
    }

    pub fn logs(&self, filter: &LogFilter) -> io::Result<Vec<LogLine>> {
        filter.validate()?;
        let tail = filter.tail.to_string();
        let mut args = vec!["container", "logs", "--tail", &tail, "--timestamps"];
        if let Some(since) = &filter.since {
            args.extend(["--since", since]);
        }
        args.extend(["--", &self.id]);
        let output = self.docker.run(&args, 256 * 1024)?;
        if !output.status.success() {
            return Err(failed(&output));
        }
        if output.stderr.len() > 16 * 1024 {
            return Err(io::Error::other(
                "Los logs de stderr superan el límite. Reduce --tail.",
            ));
        }
        Ok(filter.collect(&output.stdout, &output.stderr))
    }

    pub fn stats(&self) -> io::Result<Stats> {
        let output = self.docker.run(
            &[
                "container",
                "stats",
                "--no-stream",
                "--format",
                "{{json .}}",
                "--",
                &self.id,
            ],
            16 * 1024,
        )?;
        if !output.status.success() {
            return Err(failed(&output));
        }
        let stats: Stats = serde_json::from_slice(&output.stdout)
            .map_err(|_| io::Error::other("Docker no devolvió una muestra para el contenedor."))?;
        Ok(stats)
    }

    pub fn terminal(&self, shell: Option<&str>) -> io::Result<std::process::ExitStatus> {
        let shell = match (shell, self.platform.as_str()) {
            (Some(shell @ ("sh" | "bash" | "cmd.exe" | "powershell.exe" | "pwsh")), _) => shell,
            (None, "windows") => "cmd.exe",
            (None, _) => "sh",
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "Shell no admitido.",
                ));
            }
        };
        self.docker
            .command()
            .args([
                "container",
                "exec",
                "--interactive",
                "--tty",
                "--",
                &self.id,
                shell,
            ])
            .status()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Stream {
    Stdout,
    Stderr,
}

pub struct LogFilter {
    pub tail: usize,
    pub since: Option<String>,
    pub contains: String,
    pub stream: Option<Stream>,
}

impl Default for LogFilter {
    fn default() -> Self {
        Self {
            tail: 100,
            since: None,
            contains: String::new(),
            stream: None,
        }
    }
}

impl LogFilter {
    pub fn validate(&self) -> io::Result<()> {
        if !(1..=1000).contains(&self.tail)
            || self.since.as_ref().is_some_and(|value| {
                value.is_empty()
                    || value.len() > 64
                    || value.starts_with('-')
                    || value.chars().any(char::is_control)
            })
            || self.contains.len() > 512
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Usa 1–1000 líneas, un valor --since válido y hasta 512 bytes de texto.",
            ));
        }
        Ok(())
    }

    fn collect(&self, stdout: &[u8], stderr: &[u8]) -> Vec<LogLine> {
        let needle = self.contains.to_lowercase();
        let mut lines = Vec::new();
        for (stream, bytes) in [(Stream::Stdout, stdout), (Stream::Stderr, stderr)] {
            if self.stream.is_some_and(|selected| selected != stream) {
                continue;
            }
            for line in String::from_utf8_lossy(bytes).lines() {
                let (timestamp, message) = line
                    .split_once(' ')
                    .filter(|(prefix, _)| {
                        prefix.len() >= 20
                            && prefix.as_bytes().get(10) == Some(&b'T')
                            && prefix.ends_with('Z')
                    })
                    .map_or((None, line), |(timestamp, message)| {
                        (Some(timestamp.to_owned()), message)
                    });
                if needle.is_empty() || message.to_lowercase().contains(&needle) {
                    lines.push(LogLine {
                        timestamp,
                        stream,
                        message: message.to_owned(),
                    });
                }
            }
        }
        lines.sort_by(|left, right| left.timestamp.cmp(&right.timestamp));
        lines
    }
}

#[derive(Serialize)]
pub struct LogLine {
    pub timestamp: Option<String>,
    pub stream: Stream,
    pub message: String,
}

impl LogLine {
    pub fn label(&self) -> String {
        let channel = if self.stream == Stream::Stderr {
            "stderr"
        } else {
            "stdout"
        };
        format!(
            "{} [{channel}] {}",
            self.timestamp.as_deref().unwrap_or("—"),
            self.message
        )
    }
}

#[derive(Deserialize, Serialize)]
pub struct Stats {
    #[serde(rename(deserialize = "CPUPerc"))]
    pub cpu: Option<String>,
    #[serde(rename(deserialize = "MemUsage"))]
    pub memory: Option<String>,
    #[serde(rename(deserialize = "MemPerc"))]
    pub memory_percent: Option<String>,
    #[serde(rename(deserialize = "NetIO"))]
    pub network: Option<String>,
    #[serde(rename(deserialize = "BlockIO"))]
    pub block_io: Option<String>,
    #[serde(rename(deserialize = "PIDs"))]
    pub pids: Option<String>,
}

impl Stats {
    pub fn fields(&self) -> [(&'static str, &str); 6] {
        [
            ("CPU", self.cpu.as_deref().unwrap_or("N/D")),
            ("Memoria / límite", self.memory.as_deref().unwrap_or("N/D")),
            (
                "% de memoria",
                self.memory_percent.as_deref().unwrap_or("N/D"),
            ),
            (
                "Recibido / enviado",
                self.network.as_deref().unwrap_or("N/D"),
            ),
            (
                "Lecturas / escrituras de disco",
                self.block_io.as_deref().unwrap_or("N/D"),
            ),
            ("Procesos", self.pids.as_deref().unwrap_or("N/D")),
        ]
    }
}

#[derive(Serialize)]
pub struct Report {
    pub status: &'static str,
    pub endpoint: Option<String>,
    pub engine_version: Option<String>,
    pub sections: Vec<Section>,
    pub warnings: Vec<String>,
}

#[derive(Serialize)]
pub struct Section {
    pub kind: Kind,
    pub items: Vec<BTreeMap<String, String>>,
}

#[derive(Clone, Debug, Serialize)]
pub struct PublishedPort {
    pub container: String,
    pub container_port: u16,
    #[serde(skip)]
    pub(crate) project_dir: Option<PathBuf>,
}

pub(crate) struct PublishedPorts {
    pub bindings: Vec<(crate::ports::Protocol, SocketAddr, PublishedPort)>,
    pub partial: bool,
}

#[derive(Deserialize)]
struct PortMapping {
    name: String,
    running: bool,
    directory: Option<PathBuf>,
    ports: Option<BTreeMap<String, Option<Vec<Binding>>>>,
}

#[derive(Deserialize)]
struct Binding {
    #[serde(rename = "HostIp")]
    ip: String,
    #[serde(rename = "HostPort")]
    port: String,
}

pub(crate) fn published_ports() -> io::Result<PublishedPorts> {
    let docker = Docker::open_with_timeout(Duration::from_secs(1))?;
    let listed = docker.run_with_timeout(
        &["container", "ls", "--no-trunc", "--format", "{{.ID}}"],
        1024 * 1024,
        Duration::from_secs(2),
    )?;
    if !listed.status.success() {
        return Err(failed(&listed));
    }
    let ids = std::str::from_utf8(&listed.stdout)
        .map_err(io::Error::other)?
        .lines()
        .filter(|id| !id.is_empty())
        .collect::<Vec<_>>();
    if ids
        .iter()
        .any(|id| id.len() != 64 || !id.bytes().all(|byte| byte.is_ascii_hexdigit()))
    {
        return Err(io::Error::other(
            "Docker devolvió un identificador inesperado.",
        ));
    }
    let mut published = PublishedPorts {
        bindings: Vec::new(),
        partial: false,
    };
    const FIELDS: &str = r#"{"name":{{json .Name}},"running":{{json .State.Running}},"directory":{{json (index .Config.Labels "com.docker.compose.project.working_dir")}},"ports":{{json .NetworkSettings.Ports}}}"#;
    // One bounded inspection avoids a latency budget that grows with the container count.
    if !ids.is_empty() {
        const MAX_INSPECTED: usize = 250;
        published.partial = ids.len() > MAX_INSPECTED;
        let mut args = vec!["container", "inspect", "--format", FIELDS, "--"];
        args.extend(ids.into_iter().take(MAX_INSPECTED));
        let output = docker.run_with_timeout(&args, 4 * 1024 * 1024, Duration::from_secs(2))?;
        published.partial |= !output.status.success();
        for line in String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter(|line| !line.is_empty())
        {
            match serde_json::from_str::<PortMapping>(line) {
                Ok(mapping) => mapping.append(&mut published.bindings),
                Err(_) => published.partial = true,
            }
        }
    }
    Ok(published)
}

impl PortMapping {
    fn append(self, bindings: &mut Vec<(crate::ports::Protocol, SocketAddr, PublishedPort)>) {
        use crate::ports::Protocol;
        if !self.running {
            return;
        }
        for (port, hosts) in self.ports.into_iter().flatten() {
            let Some((port, protocol)) = port.split_once('/') else {
                continue;
            };
            let Ok(container_port) = port.parse::<u16>() else {
                continue;
            };
            let protocol = match protocol {
                "tcp" => Protocol::Tcp,
                "udp" => Protocol::Udp,
                _ => continue,
            };
            for host in hosts.into_iter().flatten() {
                // A routed binding has an empty HostPort and no Windows listener to attribute.
                let Some(host_port) = host.port.parse::<u16>().ok().filter(|port| *port != 0)
                else {
                    continue;
                };
                let Ok(address) = host.ip.parse() else {
                    continue;
                };
                bindings.push((
                    protocol,
                    SocketAddr::new(address, host_port),
                    PublishedPort {
                        container: self.name.trim_start_matches('/').to_owned(),
                        container_port,
                        project_dir: self.directory.clone(),
                    },
                ));
            }
        }
    }
}

pub fn query(query: Query) -> Report {
    let mut report = Report {
        status: "unavailable",
        endpoint: None,
        engine_version: None,
        sections: Vec::new(),
        warnings: Vec::new(),
    };
    let docker = match Docker::open() {
        Ok(docker) => docker,
        Err(error) => {
            report.warnings.push(error.to_string());
            return report;
        }
    };
    report.endpoint = Some(docker.host.clone());
    match docker.version() {
        Ok(version) => report.engine_version = Some(version),
        Err(error) => {
            report
                .warnings
                .push(format!("Docker Engine local no responde: {error}"));
            return report;
        }
    }

    report.status = "available";
    let kinds = match query {
        Query::Status => return report,
        Query::List(kind) => vec![kind],
        Query::Inventory => vec![
            Kind::Containers,
            Kind::Images,
            Kind::Networks,
            Kind::Volumes,
        ],
    };
    let sections = thread::scope(|scope| {
        let workers: Vec<_> = kinds
            .into_iter()
            .map(|kind| {
                let docker = &docker;
                (kind, scope.spawn(move || docker.list(kind)))
            })
            .collect();
        workers
            .into_iter()
            .map(|(kind, worker)| {
                (
                    kind,
                    worker
                        .join()
                        .unwrap_or_else(|_| Err(io::Error::other("Falló la consulta."))),
                )
            })
            .collect::<Vec<_>>()
    });
    for (kind, result) in sections {
        match result {
            Ok(section) => report.sections.push(section),
            Err(error) => report.warnings.push(format!("{}: {error}", kind.name())),
        }
    }
    if !report.warnings.is_empty() {
        report.status = "partial";
    }
    report
}

struct Docker {
    exe: PathBuf,
    directory: PathBuf,
    host: String,
}

impl Docker {
    fn open() -> io::Result<Self> {
        Self::open_with_timeout(Duration::from_secs(8))
    }

    fn open_with_timeout(timeout: Duration) -> io::Result<Self> {
        let exe = local_command::find("docker.exe")?;
        let directory = env::var_os("SystemRoot")
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute() && dir.is_dir())
            .ok_or_else(|| io::Error::other("No se encontró la carpeta del sistema."))?;
        let mut docker = Self {
            exe,
            directory,
            host: String::new(),
        };
        let explicit_context = env::var_os("DOCKER_CONTEXT").is_some_and(|value| !value.is_empty());
        if let Some(host) = env::var_os("DOCKER_HOST").filter(|host| !host.is_empty())
            && !explicit_context
        {
            docker.host = local_host(&host.to_string_lossy())?;
        } else {
            let output = docker.run_with_timeout(
                &[
                    "context",
                    "inspect",
                    "--format",
                    "{{json .Endpoints.docker.Host}}",
                ],
                16 * 1024,
                timeout,
            )?;
            if !output.status.success() {
                return Err(failed(&output));
            }
            let host: String = serde_json::from_slice(&output.stdout)
                .map_err(|_| io::Error::other("Docker no devolvió un endpoint válido."))?;
            docker.host = local_host(&host)?;
        }
        Ok(docker)
    }

    fn version(&self) -> io::Result<String> {
        let output = self.run(&["version", "--format", "{{.Server.Version}}"], 16 * 1024)?;
        if !output.status.success() {
            return Err(failed(&output));
        }
        let version = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        if version.is_empty() || version == "<no value>" {
            return Err(io::Error::other("El servidor no devolvió su versión."));
        }
        Ok(version)
    }

    fn list(&self, kind: Kind) -> io::Result<Section> {
        let fields = kind
            .columns()
            .iter()
            .map(|(key, field)| format!(r#""{key}":{{{{json .{field}}}}}"#))
            .collect::<Vec<_>>()
            .join(",");
        let template = format!("{{{fields}}}");
        let mut args = kind.command().to_vec();
        if matches!(kind, Kind::Containers) {
            args.push("--no-trunc");
        }
        args.extend(["--format", &template]);
        let output = self.run(&args, 8 * 1024 * 1024)?;
        if !output.status.success() {
            return Err(failed(&output));
        }
        let text = std::str::from_utf8(&output.stdout).map_err(io::Error::other)?;
        let items = text
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| {
                serde_json::from_str::<BTreeMap<String, String>>(line).map_err(|error| {
                    io::Error::other(format!("Formato de inventario inesperado: {error}"))
                })
            })
            .collect::<io::Result<Vec<_>>>()?;
        Ok(Section { kind, items })
    }

    fn run(&self, args: &[&str], limit: usize) -> io::Result<Output> {
        self.run_with_timeout(args, limit, Duration::from_secs(8))
    }

    fn run_with_timeout(
        &self,
        args: &[&str],
        limit: usize,
        timeout: Duration,
    ) -> io::Result<Output> {
        local_command::capture(self.command().args(args), timeout, limit)
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.exe);
        command.current_dir(&self.directory);
        if !self.host.is_empty() {
            // Force the already validated endpoint; an ambient context must not
            // override it between discovery and the API call.
            command
                .env_remove("DOCKER_CONTEXT")
                .env_remove("DOCKER_HOST")
                .args(["--host", &self.host]);
        }
        command
    }
}

fn local_host(host: &str) -> io::Result<String> {
    const PREFIX: &str = "npipe:////./pipe/";
    let valid = host.strip_prefix(PREFIX).is_some_and(|name| {
        !name.is_empty()
            && name.len() <= 160
            && !matches!(name, "." | "..")
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
    });
    if valid {
        Ok(host.into())
    } else {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "El contexto Docker no apunta a una canalización local de Windows. Elige un contexto local.",
        ))
    }
}

fn failed(output: &Output) -> io::Error {
    io::Error::other(local_command::error_detail(output))
}

#[cfg(test)]
mod tests {
    use super::{LogFilter, Stream};

    #[test]
    fn log_filters_preserve_the_channel_and_merge_timestamps() {
        let stdout = b"2026-12-04T00:00:02.000000000Z Transaccion inicio\n";
        let stderr = b"2026-12-04T00:00:01.000000000Z Aviso\n2026-12-04T00:00:03.000000000Z transaccion error\n";
        let lines = LogFilter::default().collect(stdout, stderr);
        assert_eq!(
            lines
                .iter()
                .map(|line| line.message.as_str())
                .collect::<Vec<_>>(),
            ["Aviso", "Transaccion inicio", "transaccion error"]
        );
        let filter = LogFilter {
            contains: "TRANSACCION".into(),
            stream: Some(Stream::Stderr),
            ..Default::default()
        };
        let lines = filter.collect(stdout, stderr);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].message, "transaccion error");
        assert!(lines[0].stream == Stream::Stderr);
    }
}
