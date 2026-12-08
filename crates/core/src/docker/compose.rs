use super::{Docker, failed};
use crate::ports::{self, Endpoint, Protocol};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

const FILES: [&str; 4] = [
    "compose.yaml",
    "compose.yml",
    "docker-compose.yaml",
    "docker-compose.yml",
];

#[derive(Clone, Copy)]
pub enum ComposeAction {
    Up,
    Restart,
    Down,
}

impl ComposeAction {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "up" => Some(Self::Up),
            "restart" => Some(Self::Restart),
            "down" => Some(Self::Down),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Up => "Levantar",
            Self::Restart => "Reiniciar",
            Self::Down => "Bajar",
        }
    }

    pub fn effect(self) -> &'static str {
        match self {
            Self::Up => {
                "Crea o actualiza contenedores con imágenes locales. Puede reemplazar contenedores modificados."
            }
            Self::Restart => "Reinicia los servicios existentes.",
            Self::Down => {
                "Detiene y elimina los contenedores y redes del stack. Conserva las imágenes y volúmenes."
            }
        }
    }

    fn args(self) -> &'static [&'static str] {
        match self {
            Self::Up => &["up", "--detach", "--no-build", "--pull", "never"],
            Self::Restart => &["restart"],
            Self::Down => &["down"],
        }
    }
}

pub struct Compose {
    docker: Docker,
    pub file: PathBuf,
    config: Config,
    fingerprint: u64,
}

#[derive(Serialize)]
pub struct ComposeInfo<'a> {
    pub file: &'a Path,
    pub name: &'a str,
    pub services: Vec<&'a str>,
    pub endpoint: &'a str,
}

#[derive(Deserialize)]
struct Config {
    name: String,
    services: BTreeMap<String, Service>,
}

#[derive(Deserialize)]
struct Service {
    #[serde(default)]
    ports: Vec<Port>,
}

#[derive(Deserialize)]
struct Port {
    host_ip: Option<IpAddr>,
    published: Option<String>,
    target: u16,
    protocol: String,
}

#[derive(Serialize)]
pub struct PortCheck {
    pub service: String,
    pub host: String,
    pub target: u16,
    pub protocol: String,
    pub status: PortStatus,
    pub pid: Option<u32>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PortStatus {
    Occupied,
    Automatic,
    Unverified,
    NotObserved,
}

impl PortCheck {
    pub fn label(&self) -> String {
        format!(
            "{} · {} → {} / {}",
            self.service, self.host, self.target, self.protocol
        )
    }

    pub fn summary(&self) -> String {
        let label = match self.status {
            PortStatus::Occupied => "Ocupado en Windows · verifica si pertenece al stack",
            PortStatus::Automatic => "Asignación automática",
            PortStatus::Unverified => "Sin verificar",
            PortStatus::NotObserved => "Sin ocupación observada en Windows",
        };
        self.pid
            .map_or_else(|| label.into(), |pid| format!("{label} · PID {pid}"))
    }
}

impl Port {
    fn occupant<'a>(&self, published: &str, endpoints: &'a [Endpoint]) -> Option<&'a Endpoint> {
        let protocol = match self.protocol.as_str() {
            "tcp" => Protocol::Tcp,
            "udp" => Protocol::Udp,
            _ => return None,
        };
        let port = published.parse::<u16>().ok().filter(|port| *port != 0)?;
        endpoints.iter().find(|row| {
            let actual = row.local.ip();
            row.protocol == protocol
                && row.local.port() == port
                && self.host_ip.is_none_or(|host| {
                    host == actual
                        || (host.is_ipv4() == actual.is_ipv4()
                            && (host.is_unspecified() || actual.is_unspecified()))
                })
        })
    }

    fn check(&self, service: &str, inventory: &ports::Inventory) -> PortCheck {
        let published = self.published.as_deref().unwrap_or("automático");
        let host = match self.host_ip {
            Some(IpAddr::V6(ip)) => format!("[{ip}]:{published}"),
            Some(IpAddr::V4(ip)) => format!("{ip}:{published}"),
            None => format!("*:{published}"),
        };
        let occupant = self.occupant(published, &inventory.endpoints);
        let status = if occupant.is_some() {
            PortStatus::Occupied
        } else if self.published.is_none() || published == "0" {
            PortStatus::Automatic
        } else if published.parse::<u16>().is_err()
            || !matches!(self.protocol.as_str(), "tcp" | "udp")
            || !inventory.warnings.is_empty()
        {
            PortStatus::Unverified
        } else {
            PortStatus::NotObserved
        };
        PortCheck {
            service: service.into(),
            host,
            target: self.target,
            protocol: self.protocol.clone(),
            status,
            pid: occupant.and_then(|row| row.pid),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Stack {
    name: String,
    config_files: String,
}

impl Compose {
    pub fn detect(directory: &Path) -> Option<PathBuf> {
        FILES
            .iter()
            .map(|name| directory.join(name))
            .find(|file| file.is_file())
    }

    pub fn resolve(file: &Path) -> io::Result<Self> {
        let file = fs::canonicalize(file)?;
        if !file.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Indica un archivo Compose local.",
            ));
        }
        // The Docker CLI expects a conventional Windows path in Compose labels.
        let file = conventional(file);
        let docker = Docker::open()?;
        let (config, fingerprint) = render(&docker, &file)?;
        Ok(Self {
            docker,
            file,
            config,
            fingerprint,
        })
    }

    pub fn info(&self) -> ComposeInfo<'_> {
        ComposeInfo {
            file: &self.file,
            name: &self.config.name,
            services: self.config.services.keys().map(String::as_str).collect(),
            endpoint: &self.docker.host,
        }
    }

    pub fn port_checks(&self) -> Vec<PortCheck> {
        if self
            .config
            .services
            .values()
            .all(|service| service.ports.is_empty())
        {
            return Vec::new();
        }
        let inventory = ports::list(&ports::Filter::default());
        let inventory = &inventory;
        self.config
            .services
            .iter()
            .flat_map(|(name, service)| {
                service
                    .ports
                    .iter()
                    .map(move |port| port.check(name, inventory))
            })
            .collect()
    }

    pub fn prompt(&self, action: ComposeAction) -> String {
        let info = self.info();
        let mut prompt = format!(
            "{} el stack {}\nArchivo: {}\nMotor: {}\nServicios: {}\n\n{}",
            action.label(),
            info.name,
            info.file.display(),
            info.endpoint,
            info.services.join(", "),
            action.effect(),
        );
        if matches!(action, ComposeAction::Up) {
            let occupied: Vec<_> = self
                .port_checks()
                .into_iter()
                .filter(|port| port.status == PortStatus::Occupied)
                .collect();
            for port in occupied.iter().take(3) {
                prompt.push_str(&format!("\n{} · {}", port.label(), port.summary()));
            }
            if occupied.len() > 3 {
                prompt.push_str(&format!(
                    "\nY {} más. Consulta el plan para verlos.",
                    occupied.len() - 3
                ));
            }
        }
        prompt
    }

    pub fn apply(&self, action: ComposeAction) -> io::Result<()> {
        let (_, fingerprint) = render(&self.docker, &self.file)?;
        if fingerprint != self.fingerprint {
            return Err(io::Error::other(
                "La configuración cambió. Revisa el plan de nuevo.",
            ));
        }
        let listed = self
            .docker
            .run(&["compose", "ls", "--all", "--format", "json"], 1024 * 1024)?;
        if !listed.status.success() {
            return Err(failed(&listed));
        }
        let stacks: Vec<Stack> = serde_json::from_slice(&listed.stdout).map_err(|_| {
            io::Error::other("No se pudo verificar la identidad de los stacks Compose.")
        })?;
        verify_stack(&self.file, &self.config.name, &stacks, action)?;
        let mut args = arguments(&self.file)?;
        args.extend(["--project-name", &self.config.name]);
        args.extend(action.args());
        let output = self
            .docker
            .run_with_timeout(&args, 128 * 1024, Duration::from_secs(120))?;
        if !output.status.success() {
            return Err(failed(&output));
        }
        Ok(())
    }
}

fn conventional(path: PathBuf) -> PathBuf {
    let Some(value) = path.to_str() else {
        return path;
    };
    if let Some(unc) = value.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{unc}"));
    }
    value
        .strip_prefix(r"\\?\")
        .map_or_else(|| path.clone(), PathBuf::from)
}

fn arguments(file: &Path) -> io::Result<Vec<&str>> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "La ruta Compose no se puede representar en texto.",
        )
    };
    let directory = file.parent().and_then(Path::to_str).ok_or_else(invalid)?;
    Ok(vec![
        "compose",
        "--ansi",
        "never",
        "--project-directory",
        directory,
        "--file",
        file.to_str().ok_or_else(invalid)?,
    ])
}

fn render(docker: &Docker, file: &Path) -> io::Result<(Config, u64)> {
    let mut args = arguments(file)?;
    args.extend(["config", "--format", "json", "--no-env-resolution"]);
    let output = docker.run(&args, 1024 * 1024)?;
    if !output.status.success() {
        return Err(io::Error::other(
            "Compose no pudo validar el archivo. Revisa su sintaxis y variables requeridas con docker compose config --quiet.",
        ));
    }
    let config: Config = serde_json::from_slice(&output.stdout).map_err(|_| {
        io::Error::other("Compose no devolvió un nombre y una lista de servicios válidos.")
    })?;
    if config.services.is_empty() || !valid_name(&config.name) {
        return Err(io::Error::other(
            "Compose no devolvió un nombre y una lista de servicios válidos.",
        ));
    }
    let mut hash = DefaultHasher::new();
    output.stdout.hash(&mut hash);
    Ok((config, hash.finish()))
}

fn valid_name(name: &str) -> bool {
    name.as_bytes()
        .first()
        .is_some_and(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"-_".contains(&byte))
}

fn verify_stack(
    file: &Path,
    name: &str,
    stacks: &[Stack],
    action: ComposeAction,
) -> io::Result<()> {
    let matching = |stack: &Stack| {
        fs::canonicalize(&stack.config_files)
            .ok()
            .is_some_and(|path| conventional(path) == file)
    };
    match stacks.iter().find(|stack| stack.name == name) {
        Some(stack) if matching(stack) => Ok(()),
        Some(_) => Err(io::Error::other(
            "Ya existe un stack con ese nombre y otro archivo o combinación de archivos.",
        )),
        None if stacks.iter().any(matching) => Err(io::Error::other(
            "El archivo ya pertenece a un stack con otro nombre. Verifica el nombre del proyecto Compose.",
        )),
        None if matches!(action, ComposeAction::Up) => Ok(()),
        None => Err(io::Error::new(
            io::ErrorKind::NotFound,
            "El stack no está registrado en Docker.",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn compose_guard_refuses_name_or_file_collisions() {
        let file = conventional(fs::canonicalize("Cargo.toml").unwrap());
        let existing = Stack {
            config_files: file.display().to_string(),
            name: "project-a".into(),
        };
        let stacks = [existing];
        assert!(verify_stack(&file, "project-a", &stacks, ComposeAction::Down).is_ok());
        assert!(verify_stack(&file, "project-b", &stacks, ComposeAction::Up).is_err());
        assert!(
            verify_stack(
                Path::new("otra.yaml"),
                "project-a",
                &stacks,
                ComposeAction::Down
            )
            .is_err()
        );
        assert!(verify_stack(&file, "new-stack", &[], ComposeAction::Up).is_ok());
        assert!(verify_stack(&file, "new-stack", &[], ComposeAction::Restart).is_err());
    }

    #[test]
    fn compose_preflight_uses_address_family_and_protocol() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let inventory = ports::list(&ports::Filter {
            port: Some(address.port()),
            ..Default::default()
        });
        let mut port = Port {
            protocol: "tcp".into(),
            host_ip: Some(address.ip()),
            published: Some(address.port().to_string()),
            target: 80,
        };
        assert!(port.check("web", &inventory).status == PortStatus::Occupied);
        port.host_ip = Some("::1".parse().unwrap());
        assert!(port.check("web", &inventory).status != PortStatus::Occupied);
        port.protocol = "udp".into();
        port.host_ip = Some(address.ip());
        assert!(
            port.occupant(port.published.as_deref().unwrap(), &inventory.endpoints)
                .is_none_or(|row| row.protocol == Protocol::Udp)
        );
        port.published = Some("8000-8002".into());
        assert!(port.check("web", &inventory).status == PortStatus::Unverified);
    }
}
