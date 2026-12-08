//! Safe Windows process inspection and verified port-process termination.
#![allow(unsafe_code)]

use crate::ports::{self, Filter, Protocol};
use crate::shell::Shell;
use crate::{docker, history, local_command, port_context, processes};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::env;
use std::io;
use std::mem::{size_of, zeroed};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr;
use std::time::Duration;
use winapi::shared::minwindef::{BOOL, DWORD, FALSE, FILETIME, LPARAM, TRUE};
use winapi::shared::windef::HWND;
use winapi::shared::winerror::{ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, ERROR_NO_MORE_FILES};
use winapi::um::handleapi::{CloseHandle, INVALID_HANDLE_VALUE};
use winapi::um::processthreadsapi::{
    GetExitCodeProcess, GetProcessTimes, OpenProcess, OpenProcessToken, TerminateProcess,
};
use winapi::um::securitybaseapi::GetTokenInformation;
use winapi::um::shellapi::CommandLineToArgvW;
use winapi::um::synchapi::WaitForSingleObject;
use winapi::um::tlhelp32::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use winapi::um::winbase::{
    LocalFree, LookupAccountSidW, QueryFullProcessImageNameW, WAIT_OBJECT_0,
};
use winapi::um::winnt::{
    HANDLE, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, SID_NAME_USE, SYNCHRONIZE,
    TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use winapi::um::winuser::{EnumWindows, GetWindowThreadProcessId, PostMessageW, WM_CLOSE};

const STILL_ACTIVE: DWORD = 259;

const CRITICAL_PROCESS_NAMES: &[&str] = &[
    "system",
    "registry",
    "memory compression",
    "idle",
    "system idle process",
    "smss.exe",
    "csrss.exe",
    "wininit.exe",
    "services.exe",
    "lsass.exe",
    "lsaiso.exe",
    "winlogon.exe",
    "svchost.exe",
    "dwm.exe",
    "explorer.exe",
    "sihost.exe",
    "fontdrvhost.exe",
    "spoolsv.exe",
    "msmpeng.exe",
    "securityhealthservice.exe",
    "searchindexer.exe",
    "taskhostw.exe",
    "runtimebroker.exe",
    "ctfmon.exe",
    "audiodg.exe",
    "wmiprvse.exe",
    "trustedinstaller.exe",
    "tiworker.exe",
    "vmmem",
    "vmmemwsl",
    "wslservice.exe",
    "vmcompute.exe",
    "vmwp.exe",
];

const DOCKER_PROXY_NAMES: &[&str] = &[
    "com.docker.backend.exe",
    "com.docker.proxy.exe",
    "docker-proxy.exe",
    "docker-proxy",
    "vpnkit.exe",
];

const WSL_BRIDGE_NAMES: &[&str] = &["wslrelay.exe", "wslhost.exe"];

const SYSTEM_OWNER_PREFIXES: &[&str] = &[
    "nt authority\\",
    "nt service\\",
    "window manager\\",
    "font driver host\\",
    "builtin\\",
];

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: Every Handle owns a valid Win32 handle returned by OpenProcess,
        // OpenProcessToken, or CreateToolhelp32Snapshot.
        unsafe {
            CloseHandle(self.0);
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct ProcessDetails {
    pub pid: u32,
    pub parent_pid: Option<u32>,
    pub name: Option<String>,
    pub path: Option<PathBuf>,
    pub creation_id: Option<String>,
    pub owner: Option<String>,
    pub owner_status: &'static str,
    pub args: Option<Vec<String>>,
    pub args_status: &'static str,
    pub args_redacted: usize,
    pub status: &'static str,
    pub protected: bool,
    pub protection_reason: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct PortInspection {
    pub protocol: Protocol,
    pub local: SocketAddr,
    pub remote: Option<SocketAddr>,
    pub state: &'static str,
    pub origin: &'static str,
    pub label: Option<String>,
    pub project: Option<port_context::ProjectLabel>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub docker: Option<docker::PublishedPort>,
    pub process: Option<ProcessDetails>,
    pub stoppable: bool,
    pub stop_block_reason: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct InspectReport {
    pub port: u16,
    pub entries: Vec<PortInspection>,
    pub warnings: Vec<String>,
    pub notes: Vec<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StopMode {
    Graceful,
    Force,
}

impl StopMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::Graceful => "Detención controlada",
            Self::Force => "Terminación forzada",
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct StopTarget {
    pub protocol: Protocol,
    pub local: SocketAddr,
    pub pid: u32,
    pub creation_id: String,
    pub name: String,
    pub path: Option<PathBuf>,
    pub owner: Option<String>,
    pub origin: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub docker: Option<docker::PublishedPort>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StopStatus {
    Stopped,
    StillRunning,
    AlreadyExited,
}

#[derive(Clone, Debug, Serialize)]
pub struct StopReport {
    pub mode: StopMode,
    pub status: StopStatus,
    pub port: u16,
    pub local: SocketAddr,
    pub pid: u32,
    pub creation_id: String,
    pub process_name: String,
    pub method: &'static str,
    pub message: String,
    pub force_available: bool,
}

pub fn inspect_port(
    port: u16,
    protocol: Option<Protocol>,
    pid: Option<u32>,
) -> io::Result<InspectReport> {
    if port == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Indica un puerto entre 1 y 65535.",
        ));
    }
    let filter = Filter {
        protocol,
        port: Some(port),
        pid,
        recent: true,
        ..Filter::default()
    };
    let (_, mut inventory) = port_context::inventory_with_origin(None, &filter)?;
    inventory
        .endpoints
        .retain(|row| matches!(row.state, "LISTEN" | "BOUND"));
    let pids: BTreeSet<u32> = inventory
        .endpoints
        .iter()
        .filter_map(|row| row.pid)
        .collect();
    let parents = parent_map().unwrap_or_default();
    let ancestors = ancestor_pids(&parents, std::process::id());
    let commands = if pids.is_empty() {
        Ok(HashMap::new())
    } else {
        query_command_lines(&pids)
    };
    let command_map = match commands {
        Ok(map) => map,
        Err(error) => {
            inventory.notes.push(format!(
                "No se pudieron consultar los argumentos del proceso: {error}"
            ));
            HashMap::new()
        }
    };
    let mut details_cache = HashMap::new();
    let entries = inventory
        .endpoints
        .into_iter()
        .map(|endpoint| {
            let origin = endpoint.origin();
            let details = endpoint.pid.map(|pid| {
                details_cache
                    .entry(pid)
                    .or_insert_with(|| {
                        inspect_pid_with_context(
                            pid,
                            endpoint.process.as_ref(),
                            parents.get(&pid).copied(),
                            &ancestors,
                            command_map.get(&pid).and_then(|opt| opt.as_deref()),
                        )
                    })
                    .clone()
            });
            let (stoppable, stop_block_reason) =
                stop_eligibility(origin, endpoint.docker.as_ref(), details.as_ref());
            PortInspection {
                protocol: endpoint.protocol,
                local: endpoint.local,
                remote: endpoint.remote,
                state: endpoint.state,
                origin,
                label: endpoint.label,
                project: endpoint.project,
                docker: endpoint.docker,
                process: details,
                stoppable,
                stop_block_reason,
            }
        })
        .collect();
    Ok(InspectReport {
        port,
        entries,
        warnings: inventory.warnings,
        notes: inventory.notes,
    })
}

pub fn resolve_stop_target(
    port: u16,
    protocol: Option<Protocol>,
    pid: Option<u32>,
    expected_creation_id: Option<&str>,
) -> io::Result<StopTarget> {
    let report = inspect_port(port, protocol, pid)?;
    if report.entries.is_empty() {
        if let Some(warning) = report.warnings.first() {
            return Err(io::Error::other(format!(
                "No se pudo consultar el puerto {port}: {warning}"
            )));
        }
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("No hay ningún servicio activo escuchando en el puerto {port}."),
        ));
    }
    let unique_pids: BTreeSet<u32> = report
        .entries
        .iter()
        .filter_map(|entry| entry.process.as_ref().map(|process| process.pid))
        .collect();
    if unique_pids.len() > 1 && pid.is_none() {
        let list = unique_pids
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "Hay varios procesos ocupando el puerto {port} (PIDs: {list}). Especifica --pid."
            ),
        ));
    }
    let entry = report
        .entries
        .into_iter()
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "Puerto no encontrado."))?;
    let details = entry.process.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Windows no reportó un PID válido para este puerto.",
        )
    })?;
    if !entry.stoppable {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            entry
                .stop_block_reason
                .unwrap_or_else(|| "Este proceso está protegido y no puede detenerse.".into()),
        ));
    }
    let creation_id = details.creation_id.ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "No se pudo verificar la identidad temporal del proceso.",
        )
    })?;
    if let Some(expected) = expected_creation_id
        && expected != creation_id
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "La identidad del proceso cambió (posible reciclaje de PID). Actualiza la inspección antes de detenerlo.",
        ));
    }
    Ok(StopTarget {
        protocol: entry.protocol,
        local: entry.local,
        pid: details.pid,
        creation_id,
        name: details
            .name
            .unwrap_or_else(|| format!("PID {}", details.pid)),
        path: details.path,
        owner: details.owner,
        origin: entry.origin,
        docker: entry.docker,
    })
}

pub fn stop_target(
    target: &StopTarget,
    mode: StopMode,
    grace_timeout: Duration,
) -> io::Result<StopReport> {
    let parents = parent_map().unwrap_or_default();
    let ancestors = ancestor_pids(&parents, std::process::id());
    if let Some(reason) = classify_protection(
        target.pid,
        Some(target.name.as_str()),
        target.owner.as_deref(),
        "available",
        &ancestors,
    ) {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, reason));
    }
    if target.docker.is_some() || target.origin == "Docker" {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "El puerto pertenece a un contenedor Docker. Detén el contenedor con Docker en lugar de finalizar el proceso anfitrión.",
        ));
    }

    // Re-open with termination + query + wait rights first so the kernel object
    // stays pinned to this handle across identity re-validation and action.
    let access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | SYNCHRONIZE;
    // SAFETY: OpenProcess returns a handle or NULL; closed automatically via Handle::drop.
    let raw_handle = unsafe { OpenProcess(access, FALSE, target.pid) };
    if raw_handle.is_null() {
        let error = io::Error::last_os_error();
        return match error.raw_os_error().map(|code| code as u32) {
            Some(ERROR_INVALID_PARAMETER) => Ok(StopReport {
                mode,
                status: StopStatus::AlreadyExited,
                port: target.local.port(),
                local: target.local,
                pid: target.pid,
                creation_id: target.creation_id.clone(),
                process_name: target.name.clone(),
                method: "already_exited",
                message: "El proceso ya había finalizado antes de actuar.".into(),
                force_available: false,
            }),
            Some(ERROR_ACCESS_DENIED) => Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Permisos insuficientes para detener este proceso.",
            )),
            _ => Err(error),
        };
    }
    let handle = Handle(raw_handle);

    let live_creation = handle_creation_id(handle.0)?;
    if live_creation != target.creation_id {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "La identidad del proceso cambió (PID reciclado). Operación cancelada por seguridad.",
        ));
    }
    if !handle_still_active(handle.0)? {
        return Ok(StopReport {
            mode,
            status: StopStatus::AlreadyExited,
            port: target.local.port(),
            local: target.local,
            pid: target.pid,
            creation_id: target.creation_id.clone(),
            process_name: target.name.clone(),
            method: "already_exited",
            message: "El proceso ya había finalizado.".into(),
            force_available: false,
        });
    }
    let live_path = handle_image_path(handle.0).ok();
    if let (Some(expected), Some(actual)) = (&target.path, &live_path)
        && !paths_match(expected, actual)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "El ejecutable del PID no coincide con el inspeccionado. Operación cancelada.",
        ));
    }
    let live_name = live_path
        .as_ref()
        .and_then(|path| path.file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| target.name.clone());
    let (live_owner, _) = handle_owner(handle.0);
    if let Some(reason) = classify_protection(
        target.pid,
        Some(live_name.as_str()),
        live_owner.as_deref(),
        "available",
        &ancestors,
    ) {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, reason));
    }

    // Re-verify the socket still belongs to this PID on the inspected port.
    let current_ports = ports::list(&Filter {
        protocol: Some(target.protocol),
        port: Some(target.local.port()),
        pid: Some(target.pid),
        ..Filter::default()
    });
    if !current_ports
        .endpoints
        .iter()
        .any(|row| row.local == target.local && matches!(row.state, "LISTEN" | "BOUND"))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "El puerto ya no está ocupado por ese proceso. Actualiza la lista antes de actuar.",
        ));
    }

    match mode {
        StopMode::Graceful => {
            let mut signaled_task = false;
            if let Ok(runs) = history::list(None, Some("running"), 200) {
                for run in runs.runs {
                    let owns_target = run.steps.iter().any(|step| {
                        step.status == "running"
                            && step.pid == Some(target.pid)
                            && step.creation_id.as_deref() == Some(target.creation_id.as_str())
                    }) || (run.runner_pid == target.pid
                        && run.runner_creation == target.creation_id);
                    if owns_target && history::request_cancel(&run.id).is_ok() {
                        signaled_task = true;
                    }
                }
            }
            let closed_windows = send_wm_close(target.pid);
            let method = if signaled_task {
                "mmaeterm_task_cancel"
            } else if closed_windows > 0 {
                "wm_close"
            } else {
                "graceful_no_window"
            };
            let wait_ms = if signaled_task || closed_windows > 0 {
                grace_timeout.as_millis().clamp(200, 10_000) as u32
            } else {
                150
            };
            // SAFETY: handle is open with SYNCHRONIZE permission.
            let waited = unsafe { WaitForSingleObject(handle.0, wait_ms) };
            if waited == WAIT_OBJECT_0 {
                Ok(StopReport {
                    mode,
                    status: StopStatus::Stopped,
                    port: target.local.port(),
                    local: target.local,
                    pid: target.pid,
                    creation_id: target.creation_id.clone(),
                    process_name: live_name,
                    method,
                    message: "El proceso se detuvo de forma controlada.".into(),
                    force_available: false,
                })
            } else {
                let message = if signaled_task {
                    "Se solicitó cancelar la tarea de MMaeTerm, pero el proceso sigue activo. Puedes esperar o usar terminación forzada como segunda opción."
                } else if closed_windows > 0 {
                    "Se envió señal de cierre controlado (WM_CLOSE), pero el proceso sigue activo. Puedes usar terminación forzada como segunda opción."
                } else {
                    "El proceso no expone ventana para cierre controlado y no pertenece a una tarea cancelable de MMaeTerm. No se forzó su cierre; usa --force / terminación forzada como segunda opción si estás seguro."
                };
                Ok(StopReport {
                    mode,
                    status: StopStatus::StillRunning,
                    port: target.local.port(),
                    local: target.local,
                    pid: target.pid,
                    creation_id: target.creation_id.clone(),
                    process_name: live_name,
                    method,
                    message: message.into(),
                    force_available: true,
                })
            }
        }
        StopMode::Force => {
            // SAFETY: handle is open with PROCESS_TERMINATE and verified against creation_id,
            // executable path, protection rules, and active port ownership.
            if unsafe { TerminateProcess(handle.0, 1) } == FALSE {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: handle is open with SYNCHRONIZE permission.
            let waited = unsafe { WaitForSingleObject(handle.0, 2000) };
            let status = if waited == WAIT_OBJECT_0 {
                StopStatus::Stopped
            } else {
                StopStatus::StillRunning
            };
            Ok(StopReport {
                mode,
                status,
                port: target.local.port(),
                local: target.local,
                pid: target.pid,
                creation_id: target.creation_id.clone(),
                process_name: live_name,
                method: "terminate_process",
                message: if status == StopStatus::Stopped {
                    "Proceso finalizado de forma forzada tras revalidar su identidad.".into()
                } else {
                    "Se solicitó terminación forzada, pero Windows aún no confirmó el cierre."
                        .into()
                },
                force_available: false,
            })
        }
    }
}

fn inspect_pid_with_context(
    pid: u32,
    known: Option<&ports::Process>,
    parent_pid: Option<u32>,
    ancestors: &BTreeSet<u32>,
    command_line: Option<&str>,
) -> ProcessDetails {
    let mut name = known.and_then(|p| p.name.clone());
    let mut path = known.and_then(|p| p.path.clone());
    let mut status = known.map_or("unavailable", |p| p.status);
    let mut creation_id = None;
    let mut owner = None;
    let owner_status;

    // SAFETY: Requests read-only process metadata; handle closed via Handle::drop.
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid) };
    if raw.is_null() {
        let error = error_status();
        status = error;
        owner_status = error;
    } else {
        let handle = Handle(raw);
        if path.is_none()
            && let Ok(found_path) = handle_image_path(handle.0)
        {
            name = found_path
                .file_name()
                .map(|file| file.to_string_lossy().into_owned());
            path = Some(found_path);
            status = "available";
        }
        if let Ok(id) = handle_creation_id(handle.0) {
            creation_id = Some(id);
            if status != "available" {
                status = "available";
            }
        }
        let (resolved_owner, resolved_owner_status) = handle_owner(handle.0);
        owner = resolved_owner;
        owner_status = resolved_owner_status;
    }

    let (args, args_status, args_redacted) = match command_line {
        Some(line) if !line.trim().is_empty() => {
            let parsed = split_argv(line);
            let raw_args = if parsed.len() > 1 {
                &parsed[1..]
            } else {
                &[][..]
            };
            let (sanitized, redacted) = sanitize_args(raw_args);
            (Some(sanitized), "available", redacted)
        }
        Some(_) => (Some(Vec::new()), "available", 0),
        None => (
            None,
            if status == "access_denied" {
                "access_denied"
            } else {
                "unavailable"
            },
            0,
        ),
    };

    let protection_reason =
        classify_protection(pid, name.as_deref(), owner.as_deref(), status, ancestors);
    ProcessDetails {
        pid,
        parent_pid,
        name,
        path,
        creation_id,
        owner,
        owner_status,
        args,
        args_status,
        args_redacted,
        status,
        protected: protection_reason.is_some(),
        protection_reason,
    }
}

fn stop_eligibility(
    origin: &'static str,
    docker: Option<&docker::PublishedPort>,
    details: Option<&ProcessDetails>,
) -> (bool, Option<String>) {
    if let Some(mapping) = docker {
        return (
            false,
            Some(format!(
                "Puerto publicado por el contenedor Docker «{}». Detén el contenedor con `mmaeterm docker stop {}`.",
                mapping.container, mapping.container
            )),
        );
    }
    if origin == "Docker" {
        return (
            false,
            Some(
                "Puerto publicado por Docker. Detén el contenedor desde la vista de Docker.".into(),
            ),
        );
    }
    let Some(details) = details else {
        return (
            false,
            Some("Windows no reportó el proceso propietario de este puerto.".into()),
        );
    };
    if let Some(reason) = &details.protection_reason {
        return (false, Some(reason.clone()));
    }
    if details.creation_id.is_none() {
        return (
            false,
            Some("No se pudo confirmar la identidad temporal del proceso (creation_id).".into()),
        );
    }
    (true, None)
}

pub(crate) fn classify_protection(
    pid: u32,
    name: Option<&str>,
    owner: Option<&str>,
    status: &str,
    ancestors: &BTreeSet<u32>,
) -> Option<String> {
    if pid == 0 || pid == 4 {
        return Some("Proceso del núcleo de Windows (protegido).".into());
    }
    if ancestors.contains(&pid) {
        return Some(
            "Proceso de MMaeTerm o de la terminal anfitriona (protegido para evitar autocierre)."
                .into(),
        );
    }
    if status == "access_denied" {
        return Some(
            "Proceso protegido o sin privilegios suficientes (acceso denegado por Windows).".into(),
        );
    }
    if status != "available" {
        return Some("No se puede verificar el proceso antes de actuar.".into());
    }
    if let Some(name) = name {
        let lower = name.to_ascii_lowercase();
        if CRITICAL_PROCESS_NAMES.contains(&lower.as_str()) {
            return Some(format!(
                "Proceso crítico del sistema Windows ({name}): bloqueado por seguridad."
            ));
        }
        if DOCKER_PROXY_NAMES.contains(&lower.as_str()) {
            return Some(format!(
                "Proxy de red de Docker ({name}): detén el contenedor desde Docker en lugar de matar el proxy."
            ));
        }
        if WSL_BRIDGE_NAMES.contains(&lower.as_str()) {
            return Some(format!(
                "Proceso puente de WSL ({name}): detén el servicio dentro de la distribución WSL."
            ));
        }
    }
    if let Some(owner) = owner {
        let lower = owner.to_ascii_lowercase();
        if SYSTEM_OWNER_PREFIXES
            .iter()
            .any(|prefix| lower.starts_with(prefix))
        {
            return Some(format!(
                "Proceso propiedad de la cuenta del sistema ({owner}): requiere privilegios y protección explícita."
            ));
        }
    }
    None
}

pub fn sanitize_args(args: &[String]) -> (Vec<String>, usize) {
    let mut sanitized = Vec::with_capacity(args.len().min(32));
    let mut redacted = 0usize;
    let mut redact_next = false;

    for raw in args.iter().take(32) {
        let cleaned = clean_text(raw);
        if redact_next {
            sanitized.push("[REDACTED]".into());
            redacted += 1;
            redact_next = false;
            continue;
        }
        if is_sensitive_flag(&cleaned) {
            sanitized.push(cleaned);
            redact_next = true;
            continue;
        }
        let (value, changed) = sanitize_token(&cleaned);
        if changed {
            redacted += 1;
        }
        sanitized.push(truncate_arg(&value, 160));
    }
    if args.len() > 32 {
        sanitized.push(format!("… (+{} argumentos)", args.len() - 32));
    }
    (sanitized, redacted)
}

fn clean_text(input: &str) -> String {
    input
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect()
}

fn truncate_arg(input: &str, max_chars: usize) -> String {
    if input.chars().count() <= max_chars {
        return input.to_owned();
    }
    let mut result: String = input.chars().take(max_chars.saturating_sub(1)).collect();
    result.push('…');
    result
}

fn is_sensitive_flag(arg: &str) -> bool {
    let lower = arg.to_ascii_lowercase();
    if matches!(lower.as_str(), "-p" | "-k" | "-a") {
        return true;
    }
    if let Some(flag) = lower.strip_prefix("--").or_else(|| lower.strip_prefix('-')) {
        if flag.contains('=') || flag.contains(':') {
            return false;
        }
        return contains_secret_keyword(flag);
    }
    false
}

fn contains_secret_keyword(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    [
        "pass",
        "pwd",
        "secret",
        "token",
        "apikey",
        "api_key",
        "api-key",
        "access_key",
        "access-key",
        "private_key",
        "private-key",
        "auth",
        "bearer",
        "cookie",
        "credential",
        "jwt",
        "dsn",
        "database_url",
        "database-url",
        "db_url",
        "db-url",
        "connection_string",
        "connection-string",
        "session_id",
        "session-id",
    ]
    .iter()
    .any(|word| lower.contains(word))
}

fn sanitize_token(token: &str) -> (String, bool) {
    if let Some((prefix, rest)) = split_auth_scheme(token)
        && !rest.trim().is_empty()
    {
        return (format!("{prefix} [REDACTED]"), true);
    }
    if let Some((key, value)) = token.split_once('=')
        && !key.contains("://")
    {
        if !value.is_empty() && contains_secret_keyword(key) {
            return (format!("{key}=[REDACTED]"), true);
        }
        if let Some(redacted_url) = redact_url_credentials(value) {
            return (format!("{key}={redacted_url}"), true);
        }
        if looks_like_secret_value(value) {
            return (format!("{key}=[REDACTED]"), true);
        }
    }
    if let Some(redacted_url) = redact_url_credentials(token) {
        return (redacted_url, true);
    }
    if let Some((key, value)) = token.split_once(':')
        && !key.contains('\\')
        && !key.contains('/')
        && key.len() > 1
        && !value.is_empty()
        && contains_secret_keyword(key)
    {
        return (format!("{key}:[REDACTED]"), true);
    }
    if looks_like_secret_value(token) {
        return ("[REDACTED]".into(), true);
    }
    (token.to_owned(), false)
}

fn split_auth_scheme(token: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = token.split_once(' ')?;
    if scheme.eq_ignore_ascii_case("bearer") || scheme.eq_ignore_ascii_case("basic") {
        Some((scheme, rest))
    } else {
        None
    }
}

fn redact_url_credentials(token: &str) -> Option<String> {
    let scheme_end = token.find("://")?;
    let authority_start = scheme_end + 3;
    let rest = &token[authority_start..];
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let at = authority.rfind('@')?;
    let userinfo = &authority[..at];
    if userinfo.is_empty() {
        return None;
    }
    Some(format!(
        "{}[REDACTED]@{}",
        &token[..authority_start],
        &rest[at + 1..]
    ))
}

fn looks_like_secret_value(value: &str) -> bool {
    let prefixes = [
        "ghp_",
        "gho_",
        "github_pat_",
        "sk-",
        "sk_",
        "pk_live_",
        "AKIA",
        "ASIA",
        "AIza",
        "xoxb-",
        "xoxp-",
    ];
    if prefixes.iter().any(|prefix| value.starts_with(prefix)) && value.len() >= 12 {
        return true;
    }
    if value.starts_with("eyJ") && value.matches('.').count() == 2 && value.len() >= 24 {
        return true;
    }
    false
}

fn paths_match(a: &Path, b: &Path) -> bool {
    a.to_string_lossy()
        .eq_ignore_ascii_case(&b.to_string_lossy())
}

fn handle_creation_id(handle: HANDLE) -> io::Result<String> {
    let (mut creation, mut exit, mut kernel, mut user): (FILETIME, FILETIME, FILETIME, FILETIME) =
        unsafe { zeroed() };
    // SAFETY: handle is open with PROCESS_QUERY_LIMITED_INFORMATION.
    if unsafe { GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user) } == FALSE
    {
        return Err(io::Error::last_os_error());
    }
    let ticks = (u64::from(creation.dwHighDateTime) << 32) | u64::from(creation.dwLowDateTime);
    Ok(ticks.to_string())
}

fn handle_still_active(handle: HANDLE) -> io::Result<bool> {
    let mut code: DWORD = 0;
    // SAFETY: handle is open with PROCESS_QUERY_LIMITED_INFORMATION.
    if unsafe { GetExitCodeProcess(handle, &mut code) } == FALSE {
        return Err(io::Error::last_os_error());
    }
    Ok(code == STILL_ACTIVE)
}

fn handle_image_path(handle: HANDLE) -> io::Result<PathBuf> {
    let mut buffer = vec![0u16; 32768];
    let mut length = buffer.len() as DWORD;
    // SAFETY: handle is open with PROCESS_QUERY_LIMITED_INFORMATION; buffer is writable UTF-16.
    if unsafe { QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut length) } == FALSE {
        return Err(io::Error::last_os_error());
    }
    Ok(PathBuf::from(String::from_utf16_lossy(
        &buffer[..length as usize],
    )))
}

fn handle_owner(handle: HANDLE) -> (Option<String>, &'static str) {
    let mut token: HANDLE = ptr::null_mut();
    // SAFETY: Requests read-only TOKEN_QUERY access; token is closed via Handle::drop.
    if unsafe { OpenProcessToken(handle, TOKEN_QUERY, &mut token) } == FALSE || token.is_null() {
        return (None, error_status());
    }
    let token = Handle(token);
    let mut required: DWORD = 0;
    // SAFETY: First call queries required buffer size for TokenUser.
    unsafe {
        GetTokenInformation(token.0, TokenUser, ptr::null_mut(), 0, &mut required);
    }
    if required == 0 || required > 64 * 1024 {
        return (None, "unavailable");
    }
    let mut buffer = vec![0u8; required as usize];
    // SAFETY: Buffer has exact byte length returned by Windows.
    if unsafe {
        GetTokenInformation(
            token.0,
            TokenUser,
            buffer.as_mut_ptr().cast(),
            required,
            &mut required,
        )
    } == FALSE
    {
        return (None, error_status());
    }
    if (required as usize) < size_of::<TOKEN_USER>() {
        return (None, "unavailable");
    }
    // SAFETY: TokenUser buffer starts with a properly populated TOKEN_USER structure.
    let sid = unsafe { (*(buffer.as_ptr().cast::<TOKEN_USER>())).User.Sid };
    if sid.is_null() {
        return (None, "unavailable");
    }
    let mut name_len: DWORD = 0;
    let mut domain_len: DWORD = 0;
    let mut use_kind: SID_NAME_USE = 0;
    // SAFETY: Queries required UTF-16 lengths for account name and domain.
    unsafe {
        LookupAccountSidW(
            ptr::null(),
            sid,
            ptr::null_mut(),
            &mut name_len,
            ptr::null_mut(),
            &mut domain_len,
            &mut use_kind,
        );
    }
    if name_len == 0 || name_len > 1024 || domain_len > 1024 {
        return (None, "unavailable");
    }
    let mut name_buf = vec![0u16; name_len as usize];
    let mut domain_buf = vec![0u16; domain_len.max(1) as usize];
    // SAFETY: Buffers match queried UTF-16 lengths.
    if unsafe {
        LookupAccountSidW(
            ptr::null(),
            sid,
            name_buf.as_mut_ptr(),
            &mut name_len,
            domain_buf.as_mut_ptr(),
            &mut domain_len,
            &mut use_kind,
        )
    } == FALSE
    {
        return (None, error_status());
    }
    let account = String::from_utf16_lossy(&name_buf[..name_len as usize]);
    let domain = String::from_utf16_lossy(&domain_buf[..domain_len as usize]);
    let full = if domain.is_empty() {
        account
    } else {
        format!("{domain}\\{account}")
    };
    (Some(full), "available")
}

fn error_status() -> &'static str {
    if io::Error::last_os_error().raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) {
        "access_denied"
    } else {
        "unavailable"
    }
}

fn parent_map() -> io::Result<HashMap<u32, u32>> {
    // SAFETY: Snapshot handle is checked against INVALID_HANDLE_VALUE and closed via Handle::drop.
    let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if raw == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    let handle = Handle(raw);
    let mut entry: PROCESSENTRY32W = unsafe { zeroed() };
    entry.dwSize = size_of::<PROCESSENTRY32W>() as DWORD;
    let mut ok = unsafe { Process32FirstW(handle.0, &mut entry) };
    let mut parents = HashMap::new();
    while ok != FALSE {
        parents.insert(entry.th32ProcessID, entry.th32ParentProcessID);
        entry.dwSize = size_of::<PROCESSENTRY32W>() as DWORD;
        ok = unsafe { Process32NextW(handle.0, &mut entry) };
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() != Some(ERROR_NO_MORE_FILES as i32) {
        return Err(error);
    }
    Ok(parents)
}

fn ancestor_pids(parents: &HashMap<u32, u32>, start: u32) -> BTreeSet<u32> {
    let mut set = BTreeSet::new();
    let mut current = start;
    for _ in 0..64 {
        if !set.insert(current) {
            break;
        }
        let Some(&parent) = parents.get(&current) else {
            break;
        };
        if parent == 0 || parent == current {
            break;
        }
        current = parent;
    }
    set
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct CimProcess {
    process_id: u32,
    command_line: Option<String>,
}

fn query_command_lines(pids: &BTreeSet<u32>) -> io::Result<HashMap<u32, Option<String>>> {
    let values = pids
        .iter()
        .take(32)
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(" OR ProcessId = ");
    let filter = format!("ProcessId = {values}");
    // Static script except for decimal Win32 PIDs; raw command lines are sanitized in Rust
    // and never persisted or logged.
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
        return Err(io::Error::other("Consulta CIM de procesos no disponible."));
    }
    let rows: Vec<CimProcess> = serde_json::from_slice(&output.stdout).map_err(io::Error::other)?;
    Ok(rows
        .into_iter()
        .filter(|row| pids.contains(&row.process_id))
        .map(|row| (row.process_id, row.command_line))
        .collect())
}

fn split_argv(line: &str) -> Vec<String> {
    if line.is_empty() || line.contains('\0') {
        return Vec::new();
    }
    let input: Vec<u16> = line.encode_utf16().chain([0]).collect();
    let mut length = 0;
    // SAFETY: Input is NUL-terminated UTF-16; LocalFree releases the returned array.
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

struct CloseContext {
    pid: u32,
    sent: usize,
}

unsafe extern "system" fn enum_close_window(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let mut window_pid: DWORD = 0;
    // SAFETY: hwnd is supplied by EnumWindows; lparam points to a live CloseContext on the stack.
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut window_pid);
        let ctx = &mut *(lparam as *mut CloseContext);
        if window_pid == ctx.pid && PostMessageW(hwnd, WM_CLOSE, 0, 0) != FALSE {
            ctx.sent += 1;
        }
    }
    TRUE
}

fn send_wm_close(pid: u32) -> usize {
    let mut ctx = CloseContext { pid, sent: 0 };
    // SAFETY: ctx lives for the entire synchronous EnumWindows call.
    unsafe {
        EnumWindows(Some(enum_close_window), ptr::from_mut(&mut ctx) as LPARAM);
    }
    ctx.sent
}

pub fn current_identity(pid: u32) -> io::Result<Option<String>> {
    processes::identity(pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_secret_flags_env_pairs_tokens_and_urls() {
        let args = vec![
            "server.js".into(),
            "--port".into(),
            "3000".into(),
            "--password".into(),
            "super-secret-value".into(),
            "--api-key=sk-1234567890abcdef".into(),
            "DATABASE_URL=postgres://admin:pa55word@localhost:5432/app".into(),
            "Authorization:Bearer eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.signature123".into(),
            "Bearer my-secret-jwt".into(),
            "ghp_1234567890abcdef1234".into(),
        ];
        let (clean, redacted) = sanitize_args(&args);
        assert_eq!(clean[0], "server.js");
        assert_eq!(clean[1], "--port");
        assert_eq!(clean[2], "3000");
        assert_eq!(clean[3], "--password");
        assert_eq!(clean[4], "[REDACTED]");
        assert_eq!(clean[5], "--api-key=[REDACTED]");
        assert_eq!(clean[6], "DATABASE_URL=[REDACTED]");
        assert_eq!(clean[7], "Authorization:[REDACTED]");
        assert_eq!(clean[8], "Bearer [REDACTED]");
        assert_eq!(clean[9], "[REDACTED]");
        assert_eq!(redacted, 6);
        let joined = clean.join(" ");
        assert!(!joined.contains("super-secret-value"));
        assert!(!joined.contains("sk-1234567890abcdef"));
        assert!(!joined.contains("pa55word"));
        assert!(!joined.contains("my-secret-jwt"));
        assert!(!joined.contains("ghp_1234567890abcdef1234"));
    }

    #[test]
    fn redacts_embedded_url_credentials_even_without_sensitive_key() {
        let args = vec![
            "--upstream".into(),
            "https://deploy:topsecret@registry.internal/v2".into(),
            "redis://:redispass@127.0.0.1:6379/0".into(),
        ];
        let (clean, redacted) = sanitize_args(&args);
        assert_eq!(clean[1], "https://[REDACTED]@registry.internal/v2");
        assert_eq!(clean[2], "redis://[REDACTED]@127.0.0.1:6379/0");
        assert_eq!(redacted, 2);
    }

    #[test]
    fn protects_system_self_docker_and_wsl_bridge_processes() {
        let ancestors = BTreeSet::from([9999u32, 8888u32]);
        assert!(classify_protection(4, Some("System"), None, "available", &ancestors).is_some());
        assert!(
            classify_protection(
                9999,
                Some("mmaeterm.exe"),
                Some("PC\\user"),
                "available",
                &ancestors
            )
            .is_some()
        );
        assert!(
            classify_protection(
                1234,
                Some("svchost.exe"),
                Some("NT AUTHORITY\\SYSTEM"),
                "available",
                &ancestors
            )
            .is_some()
        );
        assert!(
            classify_protection(
                1234,
                Some("custom.exe"),
                Some("NT AUTHORITY\\LOCAL SERVICE"),
                "available",
                &ancestors
            )
            .is_some()
        );
        assert!(
            classify_protection(
                1234,
                Some("com.docker.backend.exe"),
                Some("PC\\user"),
                "available",
                &ancestors
            )
            .is_some()
        );
        assert!(
            classify_protection(
                1234,
                Some("wslrelay.exe"),
                Some("PC\\user"),
                "available",
                &ancestors
            )
            .is_some()
        );
        assert!(classify_protection(1234, None, None, "access_denied", &ancestors).is_some());
        assert!(
            classify_protection(
                4321,
                Some("node.exe"),
                Some("PC\\user"),
                "available",
                &ancestors
            )
            .is_none()
        );
    }

    #[test]
    fn rejects_stop_when_pid_identity_was_recycled() {
        let pid = std::process::id();
        let target = StopTarget {
            protocol: Protocol::Tcp,
            local: ([127, 0, 0, 1], 45678).into(),
            pid,
            creation_id: "0".into(),
            name: "other.exe".into(),
            path: None,
            owner: None,
            origin: "Local",
            docker: None,
        };
        let error = stop_target(&target, StopMode::Graceful, Duration::from_millis(100))
            .expect_err("must reject self or recycled pid");
        assert!(matches!(
            error.kind(),
            io::ErrorKind::PermissionDenied | io::ErrorKind::InvalidData
        ));
    }
}
