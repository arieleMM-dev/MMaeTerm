//! Opt-in process context and locally stored labels for Port Manager.
#![allow(unsafe_code)]

use crate::ports::{self, Filter, Inventory, Protocol};
use crate::project;
use crate::shell::Shell;
use crate::{docker, local_command};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::net::SocketAddr;
use std::path::{Component, Path, PathBuf, Prefix};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use winapi::um::shellapi::CommandLineToArgvW;
use winapi::um::winbase::LocalFree;

#[derive(Clone, Debug, Serialize)]
pub struct ProjectLabel {
    pub name: String,
    pub root: PathBuf,
    pub source: &'static str,
}

pub fn local_http_url(address: SocketAddr) -> Option<String> {
    let host = if address.ip().is_loopback() {
        address.ip()
    } else if address.ip().is_unspecified() {
        match address {
            SocketAddr::V4(_) => std::net::Ipv4Addr::LOCALHOST.into(),
            SocketAddr::V6(_) => std::net::Ipv6Addr::LOCALHOST.into(),
        }
    } else {
        return None;
    };
    Some(format!("http://{}", SocketAddr::new(host, address.port())))
}

pub fn address_to_copy(address: SocketAddr) -> String {
    local_http_url(address).unwrap_or_else(|| address.to_string())
}

pub fn verify_http_listener(address: SocketAddr, pid: Option<u32>) -> io::Result<String> {
    let url = local_http_url(address)
        .ok_or_else(|| io::Error::other("El puerto no apunta a una dirección local."))?;
    let report = ports::list(&Filter {
        protocol: Some(Protocol::Tcp),
        port: Some(address.port()),
        ..Filter::default()
    });
    if !report
        .endpoints
        .iter()
        .any(|row| row.local == address && row.pid == pid && row.state == "LISTEN")
    {
        return Err(io::Error::other("El listener cambió. Actualiza la lista."));
    }
    Ok(url)
}

pub fn project_inventory(directory: &Path, filter: &Filter) -> io::Result<(PathBuf, Inventory)> {
    scoped_inventory(directory, filter, false)
}

/// Inventories listeners with Docker attribution. `None` keeps the full Windows scope.
pub fn inventory_with_origin(
    directory: Option<&Path>,
    filter: &Filter,
) -> io::Result<(Option<PathBuf>, Inventory)> {
    if let Some(directory) = directory {
        return scoped_inventory(directory, filter, true)
            .map(|(root, report)| (Some(root), report));
    }
    let mut report = ports::list(filter);
    add_context(&mut report, false);
    add_docker(&mut report, None);
    Ok((None, report))
}

fn scoped_inventory(
    directory: &Path,
    filter: &Filter,
    include_docker: bool,
) -> io::Result<(PathBuf, Inventory)> {
    let project = project::inspect(directory)?;
    let root = fs::canonicalize(&project.root)?;
    let active = crate::history::list(Some(&root), Some("running"), 1000);
    let mut report = ports::list(filter);
    let tracked = active.as_ref().map(|history| {
        history
            .runs
            .iter()
            .flat_map(|run| &run.steps)
            .filter(|step| step.status == "running")
            .filter_map(|step| step.pid.zip(step.creation_id.as_deref()))
            .collect::<Vec<_>>()
    });
    let pids = tracked
        .map_err(|error| io::Error::other(error.to_string()))
        .and_then(|roots| crate::processes::tracked_pids(&roots));
    let pids = match pids {
        Ok(pids) => pids,
        Err(error) => {
            report.notes.push(format!(
                "No se pudieron asociar tareas de MMaeTerm: {error}"
            ));
            BTreeSet::new()
        }
    };
    for row in &mut report.endpoints {
        if row.pid.is_some_and(|pid| pids.contains(&pid)) {
            row.project = Some(ProjectLabel {
                name: project.name.clone(),
                root: project.root.clone(),
                source: "mmaeterm_task",
            });
        }
    }
    add_context(&mut report, true);
    if include_docker {
        add_docker(&mut report, Some((&root, &project.name)));
    }
    let mut roots = HashMap::new();
    report.endpoints.retain(|row| {
        row.project.as_ref().is_some_and(|project| {
            *roots.entry(project.root.clone()).or_insert_with(|| {
                fs::canonicalize(&project.root).is_ok_and(|candidate| candidate.starts_with(&root))
            })
        })
    });
    if report.endpoints.is_empty() {
        report.notes.push("No hay puertos asociados al proyecto. Inicia el servicio con una tarea de MMaeTerm o consulta el inventario del sistema de forma explícita.".into());
    }
    Ok((project.root, report))
}

fn add_docker(report: &mut Inventory, project: Option<(&Path, &str)>) {
    let published = match docker::published_ports() {
        Ok(bindings) => bindings,
        Err(error) => {
            report.notes.push(format!("Docker local: {error}"));
            return;
        }
    };
    if published.partial {
        report
            .notes
            .push("Docker local: consulta parcial de puertos publicados.".into());
    }
    correlate_docker(report, published.bindings, project);
}

fn correlate_docker(
    report: &mut Inventory,
    bindings: Vec<(Protocol, SocketAddr, docker::PublishedPort)>,
    project: Option<(&Path, &str)>,
) {
    let mut indexed = HashMap::new();
    for (protocol, address, binding) in bindings {
        indexed
            .entry((protocol, address.ip(), address.port()))
            .and_modify(|entry| *entry = None)
            .or_insert(Some(binding));
    }
    for row in report
        .endpoints
        .iter_mut()
        .filter(|row| matches!(row.state, "LISTEN" | "BOUND"))
    {
        let key = (row.protocol, row.local.ip(), row.local.port());
        let Some(Some(binding)) = indexed.get(&key) else {
            continue;
        };
        if let Some((root, name)) = project
            && binding
                .project_dir
                .as_ref()
                .is_some_and(|path| directory_is_inside(path, root))
        {
            row.project = Some(ProjectLabel {
                name: name.to_owned(),
                root: root.to_path_buf(),
                source: "docker_compose",
            });
        }
        row.docker = Some(binding.clone());
    }
}

fn directory_is_inside(path: &Path, root: &Path) -> bool {
    fn local_key(path: &Path) -> Option<String> {
        if !path.is_absolute()
            || !matches!(path.components().next(), Some(Component::Prefix(prefix))
                if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
            || path
                .components()
                .any(|component| component == Component::ParentDir)
        {
            return None;
        }
        let normalized = path.to_str()?.replace('/', "\\").to_lowercase();
        Some(
            normalized
                .trim_start_matches(r"\\?\")
                .trim_end_matches('\\')
                .to_owned(),
        )
    }
    local_key(path)
        .zip(local_key(root))
        .is_some_and(|(path, root)| {
            path == root
                || path
                    .strip_prefix(&root)
                    .is_some_and(|rest| rest.starts_with('\\'))
        })
}

pub fn add_context(report: &mut Inventory, detect_projects: bool) {
    let mut labels = HashMap::new();
    let folder = label_folder().ok();
    for endpoint in &mut report.endpoints {
        let key = (endpoint.protocol, endpoint.local.port());
        endpoint.label = labels
            .entry(key)
            .or_insert_with(|| read_label(folder.as_deref()?, key.0, key.1))
            .clone();
    }
    if !detect_projects {
        return;
    }

    let pids: BTreeSet<_> = report
        .endpoints
        .iter()
        .filter(|row| {
            row.project.is_none()
                && row
                    .process
                    .as_ref()
                    .and_then(|process| process.name.as_deref())
                    .is_some_and(|name| name.eq_ignore_ascii_case("node.exe"))
        })
        .filter_map(|row| row.pid)
        .collect();
    if pids.is_empty() {
        return;
    }

    let detected = node_projects(&pids);
    let Ok(detected) = detected else {
        report.notes.push(
            "Windows no permitió consultar el proyecto de Node. Puedes usar una etiqueta manual."
                .into(),
        );
        return;
    };
    for endpoint in &mut report.endpoints {
        if endpoint.project.is_none() {
            endpoint.project = endpoint.pid.and_then(|pid| detected.get(&pid).cloned());
        }
    }
    if detected.len() < pids.len() {
        report.notes.push("Algunos procesos Node solo exponen rutas relativas o inaccesibles. Puedes etiquetar su puerto.".into());
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct NodeProcess {
    process_id: u32,
    command_line: Option<String>,
}

fn node_projects(pids: &BTreeSet<u32>) -> io::Result<HashMap<u32, ProjectLabel>> {
    let values = pids
        .iter()
        .take(32)
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(" OR ProcessId = ");
    let filter = format!("(ProcessId = {values}) AND Name = 'node.exe'");
    // The expression is static except for decimal process IDs from Windows.
    // No arguments are printed or persisted; only matching local JS paths are considered.
    let script = format!(
        r#"$ErrorActionPreference='Stop'; [Console]::OutputEncoding=[Text.UTF8Encoding]::new(); $filter="{filter}"; $result=@(Get-CimInstance -ClassName Win32_Process -Filter $filter -Property ProcessId,CommandLine | Select-Object ProcessId,CommandLine); ConvertTo-Json -InputObject $result -Compress"#
    );
    let exe = Shell::PowerShell.executable()?;
    let root = env::var_os("SystemRoot")
        .ok_or_else(|| io::Error::other("Windows no devolvió SystemRoot."))?;
    let mut command = Command::new(exe);
    let output = local_command::capture(
        command.current_dir(root).args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &script,
        ]),
        Duration::from_secs(4),
        512 * 1024,
    )?;
    if !output.status.success() {
        return Err(io::Error::other("Consulta de procesos no disponible."));
    }
    let rows: Vec<NodeProcess> =
        serde_json::from_slice(&output.stdout).map_err(io::Error::other)?;
    Ok(rows
        .into_iter()
        .filter(|row| pids.contains(&row.process_id))
        .filter_map(|row| {
            let project = project_from_command(row.command_line.as_deref()?)?;
            Some((row.process_id, project))
        })
        .collect())
}

fn project_from_command(line: &str) -> Option<ProjectLabel> {
    let mut possible = BTreeMap::new();
    for arg in argv(line).into_iter().skip(1).take(32) {
        let path = Path::new(&arg);
        if !path.is_absolute()
            || !matches!(path.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
            || !path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| {
                    matches!(
                        ext.to_ascii_lowercase().as_str(),
                        "js" | "cjs" | "mjs" | "ts" | "tsx"
                    )
                })
            || !path.is_file()
        {
            continue;
        }
        let mut base = path.parent()?;
        if let Some(dependency_root) = base
            .ancestors()
            .find(|dir| {
                dir.file_name()
                    .is_some_and(|name| name.eq_ignore_ascii_case("node_modules"))
            })
            .and_then(Path::parent)
        {
            base = dependency_root;
        }
        if let Some(root) = base
            .ancestors()
            .find(|dir| dir.join("package.json").is_file())
            && let Ok(report) = project::inspect(root)
        {
            possible.insert(report.root, report.name);
        }
    }
    if possible.len() != 1 {
        return None;
    }
    let (root, name) = possible.into_iter().next()?;
    Some(ProjectLabel {
        name,
        root,
        source: "node_script_path",
    })
}

fn argv(line: &str) -> Vec<String> {
    if line.is_empty() || line.contains('\0') {
        return Vec::new();
    }
    let input: Vec<u16> = line.encode_utf16().chain([0]).collect();
    let mut length = 0;
    // SAFETY: The input is NUL-terminated. Win32 supplies the array length
    // and its terminated strings; LocalFree releases the single allocation.
    unsafe {
        let args = CommandLineToArgvW(input.as_ptr(), &mut length);
        if args.is_null() {
            return Vec::new();
        }
        let result = std::slice::from_raw_parts(args, length as usize)
            .iter()
            .map(|&arg| {
                let len = (0..).take_while(|&index| *arg.add(index) != 0).count();
                String::from_utf16_lossy(std::slice::from_raw_parts(arg, len))
            })
            .collect();
        LocalFree(args.cast());
        result
    }
}

fn label_folder() -> io::Result<PathBuf> {
    env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .map(|path| path.join("MMaeTerm").join("port-labels"))
        .ok_or_else(|| io::Error::other("No hay una carpeta local para guardar etiquetas."))
}

fn label_file(folder: &Path, protocol: Protocol, port: u16) -> PathBuf {
    folder.join(format!(
        "{}-{port}.txt",
        protocol.name().to_ascii_lowercase()
    ))
}

fn read_label(folder: &Path, protocol: Protocol, port: u16) -> Option<String> {
    let mut text = String::new();
    File::open(label_file(folder, protocol, port))
        .ok()?
        .take(512)
        .read_to_string(&mut text)
        .ok()?;
    (!text.is_empty() && text.chars().count() <= 60 && !text.chars().any(char::is_control))
        .then_some(text)
}

pub fn set_label(protocol: Protocol, port: u16, label: &str) -> io::Result<()> {
    let label = label.trim();
    if label.is_empty() || label.chars().count() > 60 || label.chars().any(char::is_control) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Usa una etiqueta de 1 a 60 caracteres en una sola línea.",
        ));
    }
    let folder = label_folder()?;
    fs::create_dir_all(&folder)?;
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_nanos();
    let tmp = folder.join(format!("label-{}-{nonce}.tmp", std::process::id()));
    let mut file = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
    let written = file.write_all(label.as_bytes());
    drop(file);
    let result = written.and_then(|()| fs::rename(&tmp, label_file(&folder, protocol, port)));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

pub fn clear_label(protocol: Protocol, port: u16) -> io::Result<()> {
    match fs::remove_file(label_file(&label_folder()?, protocol, port)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn endpoint(ip: &str, protocol: Protocol, state: &'static str) -> ports::Endpoint {
        ports::Endpoint {
            protocol,
            local: SocketAddr::new(ip.parse().unwrap(), 4321),
            remote: None,
            state,
            pid: Some(123),
            process: None,
            opened_unix_ms: None,
            label: None,
            project: None,
            docker: None,
        }
    }

    #[test]
    fn docker_matches_only_the_published_address_protocol_and_listener() {
        let mut report = Inventory {
            endpoints: vec![
                endpoint("127.0.0.1", Protocol::Tcp, "LISTEN"),
                endpoint("::1", Protocol::Tcp, "LISTEN"),
                endpoint("127.0.0.1", Protocol::Udp, "BOUND"),
                endpoint("127.0.0.1", Protocol::Tcp, "ESTABLISHED"),
            ],
            warnings: vec![],
            notes: vec![],
        };
        let binding = docker::PublishedPort {
            container: "portfolio".into(),
            container_port: 3000,
            project_dir: Some(PathBuf::from(r"C:\Dev\Portfolio\api")),
        };
        let published = (Protocol::Tcp, "127.0.0.1:4321".parse().unwrap(), binding);
        correlate_docker(
            &mut report,
            vec![published.clone()],
            Some((Path::new(r"\\?\C:\dev\portfolio"), "portfolio")),
        );
        let first = &report.endpoints[0];
        assert_eq!(first.origin(), "Docker");
        assert_eq!(first.project.as_ref().unwrap().source, "docker_compose");
        assert_eq!(first.docker.as_ref().unwrap().container_port, 3000);
        assert!(
            report.endpoints[1..]
                .iter()
                .all(|row| row.origin() == "Local")
        );
        report.endpoints[0].docker = None;
        correlate_docker(&mut report, vec![published.clone(), published], None);
        assert_eq!(report.endpoints[0].origin(), "Local");
        assert!(!directory_is_inside(
            Path::new(r"C:\Dev\PortfolioNext"),
            Path::new(r"C:\Dev\Portfolio")
        ));
        assert!(!directory_is_inside(
            Path::new(r"C:\Dev\Portfolio\..\private"),
            Path::new(r"C:\Dev\Portfolio")
        ));
    }
}
