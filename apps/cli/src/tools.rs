use mmaeterm_core::{doctor, ports, process_control, project};
use std::env;
use std::error::Error;
use std::ffi::OsString;
use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;
use std::time::Duration;

type ResultCode = Result<i32, Box<dyn Error>>;

pub fn ports(args: &[OsString]) -> ResultCode {
    if let Some((action, rest)) = args.split_first() {
        match action.to_str() {
            Some("label" | "unlabel") => return port_label(action == "label", rest),
            Some("inspect") => return port_inspect(rest),
            Some("stop") => return port_stop(rest),
            _ => (),
        }
    }
    let mut filter = ports::Filter::default();
    let mut limit = None;
    let mut application: Option<String> = None;
    let mut details = false;
    let mut json = false;
    let mut state: Option<String> = None;
    let mut directory = None;
    let mut system = false;
    let mut origin = false;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let arg = arg.to_str().unwrap_or("");
        match arg {
            "--json" => json = true,
            "--all" => filter.all = true,
            "--recent" => filter.recent = true,
            "--details" => details = true,
            "--origin" if !origin => origin = true,
            "--system" if !system => system = true,
            "--cwd" if directory.is_none() => {
                let Some(path) = args.next().filter(|value| {
                    !value.is_empty() && !value.to_string_lossy().starts_with("--")
                }) else {
                    return bad("Usa --cwd seguido de una carpeta.");
                };
                directory = Some(PathBuf::from(path));
            }
            "--project" if application.is_none() => {
                application = args
                    .next()
                    .and_then(|value| value.to_str())
                    .filter(|value| !value.trim().is_empty() && !value.starts_with("--"))
                    .map(|value| value.to_lowercase());
                if application.is_none() {
                    return bad("Usa --project con un nombre de proyecto o etiqueta.");
                }
            }
            "--limit" if limit.is_none() => {
                limit = args
                    .next()
                    .and_then(|value| value.to_str())
                    .and_then(|value| value.parse::<usize>().ok())
                    .filter(|&n| (1..=10000).contains(&n));
                if limit.is_none() {
                    return bad("Usa --limit con un número de 1 a 10000.");
                }
            }
            "--tcp" | "--udp" if filter.protocol.is_none() => {
                filter.protocol = Some(if arg == "--tcp" {
                    ports::Protocol::Tcp
                } else {
                    ports::Protocol::Udp
                });
            }
            "--port" if filter.port.is_none() => {
                filter.port = args
                    .next()
                    .and_then(|value| value.to_str())
                    .and_then(port_number);
                if filter.port.is_none() {
                    return bad("Usa --port con un número de 1 a 65535.");
                }
            }
            "--pid" if filter.pid.is_none() => {
                filter.pid = args
                    .next()
                    .and_then(|value| value.to_str())
                    .and_then(|text| text.parse::<u32>().ok())
                    .filter(|pid| *pid > 0);
                if filter.pid.is_none() {
                    return bad("Usa --pid con un número mayor que 0.");
                }
            }
            "--process" if filter.name.is_none() => {
                filter.name = args
                    .next()
                    .and_then(|value| value.to_str())
                    .filter(|name| !name.is_empty() && !name.starts_with("--"))
                    .map(str::to_owned);
                if filter.name.is_none() {
                    return bad("Usa --process con el nombre del ejecutable.");
                }
            }
            "--state" if state.is_none() => {
                state = args
                    .next()
                    .and_then(|value| value.to_str())
                    .map(str::to_ascii_uppercase);
                if !state.as_deref().is_some_and(|state| {
                    matches!(
                        state,
                        "LISTEN"
                            | "BOUND"
                            | "ESTABLISHED"
                            | "CLOSED"
                            | "SYN_SENT"
                            | "SYN_RECEIVED"
                            | "FIN_WAIT_1"
                            | "FIN_WAIT_2"
                            | "CLOSE_WAIT"
                            | "CLOSING"
                            | "LAST_ACK"
                            | "TIME_WAIT"
                            | "DELETE_TCB"
                            | "UNKNOWN"
                    )
                }) {
                    return bad("Estado inválido. Por ejemplo, LISTEN, BOUND o ESTABLISHED.");
                }
                filter.all = true;
            }
            _ if filter.port.is_none() && port_number(arg).is_some() => {
                filter.port = port_number(arg)
            }
            _ => {
                return bad(
                    "Argumento de ports desconocido o repetido. Usa mmaeterm ports --help.",
                );
            }
        }
    }

    if system && directory.is_some() {
        return bad("Elige --system o --cwd RUTA.");
    }
    // A targeted port, PID or executable query retains its system-wide meaning.
    let scoped = !system
        && (directory.is_some()
            || (filter.port.is_none()
                && filter.pid.is_none()
                && filter.name.is_none()
                && application.is_none()));
    if scoped && filter.protocol.is_none() {
        filter.protocol = Some(ports::Protocol::Tcp);
    }
    let mut report = if origin {
        let directory = if scoped {
            Some(directory.map_or_else(env::current_dir, Ok)?)
        } else {
            None
        };
        mmaeterm_core::port_context::inventory_with_origin(directory.as_deref(), &filter)?.1
    } else if scoped {
        let directory = directory.map_or_else(env::current_dir, Ok)?;
        mmaeterm_core::port_context::project_inventory(&directory, &filter)?.1
    } else {
        ports::list(&filter)
    };
    if let Some(state) = &state {
        report.endpoints.retain(|endpoint| endpoint.state == state);
    }
    if let Some(application) = application {
        if !scoped {
            mmaeterm_core::port_context::add_context(&mut report, true);
        }
        report.endpoints.retain(|row| {
            row.label
                .as_deref()
                .into_iter()
                .chain(row.project.as_ref().map(|project| project.name.as_str()))
                .chain(
                    row.docker
                        .as_ref()
                        .map(|mapping| mapping.container.as_str()),
                )
                .any(|name| name.to_lowercase().contains(&application))
        });
        if let Some(limit) = limit {
            report.endpoints.truncate(limit);
        }
    } else {
        if let Some(limit) = limit {
            report.endpoints.truncate(limit);
        }
        if !scoped {
            mmaeterm_core::port_context::add_context(&mut report, details || filter.port.is_some());
        }
    }
    if json {
        print_json(&report)?;
    } else {
        let origin_heading = if origin { "ORIGEN          " } else { "" };
        println!(
            "{:>5}  {:<4}  {:<21}  {:<13}  {:>7}  {origin_heading}APLICACIÓN·PROCESO",
            "PUERTO", "TIPO", "IP LOCAL", "ESTADO", "PID"
        );
        for endpoint in &report.endpoints {
            let process = endpoint.process.as_ref().map_or("No disponible", |info| {
                info.name
                    .as_deref()
                    .unwrap_or(if info.status == "access_denied" {
                        "Acceso denegado"
                    } else {
                        "No disponible"
                    })
            });
            let pid = endpoint
                .pid
                .map_or_else(|| "-".into(), |pid| pid.to_string());
            let title = endpoint
                .label
                .as_deref()
                .or_else(|| {
                    endpoint
                        .docker
                        .as_ref()
                        .map(|mapping| mapping.container.as_str())
                })
                .or_else(|| {
                    endpoint
                        .project
                        .as_ref()
                        .map(|project| project.name.as_str())
                });
            let process = if let Some(title) = title {
                format!("{} · {}", visible(title), visible(process))
            } else {
                visible(process)
            };
            let age = if filter.recent {
                format!("  · {}", port_age(endpoint.opened_unix_ms))
            } else {
                String::new()
            };
            let source = if origin {
                format!("{:<14}  ", endpoint.origin())
            } else {
                String::new()
            };
            println!(
                "{:>5}  {:<4}  {:<21}  {:<13}  {:>7}  {source}{process}{age}",
                endpoint.local.port(),
                endpoint.protocol.name(),
                endpoint.local.ip(),
                endpoint.state,
                pid
            );
            if let Some(remote) = endpoint.remote {
                println!("       Remoto {remote}");
            }
            if details {
                if let Some(mapping) = &endpoint.docker {
                    println!(
                        "       Contenedor: {} · interno {}/{}",
                        visible(&mapping.container),
                        mapping.container_port,
                        endpoint.protocol.name()
                    );
                }
                if let Some(project) = &endpoint.project {
                    println!(
                        "       Proyecto: {}",
                        visible(&project.root.display().to_string())
                    );
                }
                if let Some(path) = endpoint
                    .process
                    .as_ref()
                    .and_then(|process| process.path.as_ref())
                {
                    println!(
                        "       Ejecutable: {}",
                        visible(&path.display().to_string())
                    );
                }
                if endpoint.label.is_some() {
                    println!("       Etiqueta manual del puerto.");
                }
            }
        }
        if report.endpoints.is_empty() {
            if report.warnings.is_empty() {
                println!("No se encontraron puertos con esos filtros.");
            } else {
                println!("No se pudo confirmar si hay puertos con esos filtros.");
            }
        }
        println!(
            "\nLISTEN: TCP en espera. ESTABLISHED: TCP conectado. BOUND: socket UDP asociado a un puerto. Usa --all para ver conexiones TCP."
        );
        if filter.port.is_some()
            && report
                .endpoints
                .iter()
                .any(|row| matches!(row.state, "LISTEN" | "BOUND"))
        {
            println!(
                "El puerto está ocupado en la dirección indicada. Para evitar un conflicto, usa otro puerto o cierra la aplicación que lo ocupa."
            );
        }
        for note in &report.notes {
            println!("Nota: {}", visible(note));
        }
        warnings(&report.warnings);
    }
    Ok(i32::from(!report.warnings.is_empty()))
}

fn port_age(opened: Option<u64>) -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let Some(opened) = opened else {
        return "apertura n/d".into();
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_millis());
    let seconds = now.saturating_sub(u128::from(opened)) / 1000;
    if seconds < 60 {
        format!("abrió hace {seconds}s")
    } else if seconds < 3600 {
        format!("abrió hace {}m", seconds / 60)
    } else if seconds < 86_400 {
        format!("abrió hace {}h", seconds / 3600)
    } else {
        format!("abrió hace {}d", seconds / 86_400)
    }
}

fn port_label(set: bool, args: &[OsString]) -> ResultCode {
    let (protocol, args) = match args.split_last() {
        Some((flag, rest)) if flag == "--udp" => (ports::Protocol::Udp, rest),
        Some((flag, rest)) if flag == "--tcp" => (ports::Protocol::Tcp, rest),
        _ => (ports::Protocol::Tcp, args),
    };
    let Some(port) = args
        .first()
        .and_then(|value| value.to_str())
        .and_then(port_number)
    else {
        return bad("Indica un puerto de 1 a 65535.");
    };
    match (set, args) {
        (true, [_, name]) => {
            let Some(label) = name.to_str() else {
                return bad("La etiqueta debe ser texto válido.");
            };
            if let Err(error) = mmaeterm_core::port_context::set_label(protocol, port, label) {
                if error.kind() == std::io::ErrorKind::InvalidInput {
                    return bad(&error.to_string());
                }
                return Err(error.into());
            }
            println!(
                "Etiqueta guardada para {} {port}: {}",
                protocol.name(),
                visible(label.trim())
            );
        }
        (false, [_]) => {
            mmaeterm_core::port_context::clear_label(protocol, port)?;
            println!("Etiqueta eliminada de {} {port}.", protocol.name());
        }
        _ => return bad("Usa ports label PUERTO \"NOMBRE\" o ports unlabel PUERTO."),
    }
    Ok(0)
}

fn port_inspect(args: &[OsString]) -> ResultCode {
    let mut port = None;
    let mut protocol = None;
    let mut pid = None;
    let mut json = false;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let arg = arg.to_str().unwrap_or("");
        match arg {
            "--help" => {
                println!("mmaeterm ports inspect PUERTO [--tcp | --udp] [--pid PID] [--json]");
                return Ok(0);
            }
            "--json" if !json => json = true,
            "--tcp" | "--udp" if protocol.is_none() => {
                protocol = Some(if arg == "--tcp" {
                    ports::Protocol::Tcp
                } else {
                    ports::Protocol::Udp
                });
            }
            "--pid" if pid.is_none() => {
                pid = iter
                    .next()
                    .and_then(|value| value.to_str())
                    .and_then(|text| text.parse::<u32>().ok())
                    .filter(|pid| *pid > 0);
                if pid.is_none() {
                    return bad("Usa --pid con un número mayor que 0.");
                }
            }
            "--port" if port.is_none() => {
                port = iter
                    .next()
                    .and_then(|value| value.to_str())
                    .and_then(port_number);
                if port.is_none() {
                    return bad("Usa --port con un número de 1 a 65535.");
                }
            }
            _ if port.is_none() && port_number(arg).is_some() => port = port_number(arg),
            _ => {
                return bad(
                    "Uso: mmaeterm ports inspect PUERTO [--tcp | --udp] [--pid PID] [--json]",
                );
            }
        }
    }
    let Some(port) = port else {
        return bad("Indica un puerto de 1 a 65535. Uso: mmaeterm ports inspect PUERTO");
    };
    let report = process_control::inspect_port(port, protocol, pid)?;
    if json {
        print_json(&report)?;
    } else if report.entries.is_empty() {
        if report.warnings.is_empty() {
            println!("No hay servicios escuchando en el puerto {port}.");
        } else {
            println!("No se pudo confirmar si el puerto {port} está ocupado.");
        }
        warnings(&report.warnings);
    } else {
        for (index, entry) in report.entries.iter().enumerate() {
            if index > 0 {
                println!();
            }
            println!(
                "{} {} · {} · Origen: {}",
                entry.protocol.name(),
                entry.local,
                entry.state,
                entry.origin
            );
            if let Some(label) = &entry.label {
                println!("  Etiqueta:    {}", visible(label));
            }
            if let Some(project) = &entry.project {
                println!(
                    "  Proyecto:    {} ({})",
                    visible(&project.name),
                    visible(&project.root.display().to_string())
                );
            }
            if let Some(mapping) = &entry.docker {
                println!(
                    "  Docker:      {} (interno {}/{})",
                    visible(&mapping.container),
                    mapping.container_port,
                    entry.protocol.name()
                );
            }
            if let Some(process) = &entry.process {
                let name = process
                    .name
                    .as_deref()
                    .unwrap_or(status_label(process.status));
                println!("  Proceso:     {} · PID {}", visible(name), process.pid);
                if let Some(parent) = process.parent_pid {
                    println!("  PID padre:   {parent}");
                }
                if let Some(path) = &process.path {
                    println!("  Ejecutable:  {}", visible(&path.display().to_string()));
                } else {
                    println!("  Ejecutable:  {}", status_label(process.status));
                }
                let owner = process
                    .owner
                    .as_deref()
                    .map(visible)
                    .unwrap_or_else(|| status_label(process.owner_status).into());
                println!("  Propietario: {owner}");
                if let Some(id) = &process.creation_id {
                    println!("  Identidad:   {id}");
                }
                match &process.args {
                    Some(args) if args.is_empty() => println!("  Argumentos:  (sin argumentos)"),
                    Some(args) => {
                        let rendered = args
                            .iter()
                            .map(|a| visible(a))
                            .collect::<Vec<_>>()
                            .join(" ");
                        if process.args_redacted > 0 {
                            println!(
                                "  Argumentos:  {rendered} ({} valor(es) sensibles redactados)",
                                process.args_redacted
                            );
                        } else {
                            println!("  Argumentos:  {rendered}");
                        }
                    }
                    None => println!("  Argumentos:  {}", status_label(process.args_status)),
                }
            }
            if entry.stoppable {
                println!(
                    "  Control:     Detención controlada disponible (mmaeterm ports stop {port})"
                );
            } else if let Some(reason) = &entry.stop_block_reason {
                println!("  Control:     Bloqueado — {}", visible(reason));
            }
        }
        for note in &report.notes {
            println!("Nota: {}", visible(note));
        }
        warnings(&report.warnings);
    }
    Ok(i32::from(!report.warnings.is_empty()))
}

fn port_stop(args: &[OsString]) -> ResultCode {
    let mut port = None;
    let mut protocol = None;
    let mut pid = None;
    let mut creation_id = None;
    let mut force = false;
    let mut yes = false;
    let mut json = false;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let arg = arg.to_str().unwrap_or("");
        match arg {
            "--help" => {
                println!(
                    "mmaeterm ports stop PUERTO [--tcp | --udp] [--pid PID] [--creation-id ID] [--force] [--yes] [--json]"
                );
                return Ok(0);
            }
            "--force" if !force => force = true,
            "--yes" if !yes => yes = true,
            "--json" if !json => json = true,
            "--tcp" | "--udp" if protocol.is_none() => {
                protocol = Some(if arg == "--tcp" {
                    ports::Protocol::Tcp
                } else {
                    ports::Protocol::Udp
                });
            }
            "--pid" if pid.is_none() => {
                pid = iter
                    .next()
                    .and_then(|value| value.to_str())
                    .and_then(|text| text.parse::<u32>().ok())
                    .filter(|pid| *pid > 0);
                if pid.is_none() {
                    return bad("Usa --pid con un número mayor que 0.");
                }
            }
            "--creation-id" if creation_id.is_none() => {
                creation_id = iter
                    .next()
                    .and_then(|value| value.to_str())
                    .filter(|text| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()))
                    .map(str::to_owned);
                if creation_id.is_none() {
                    return bad(
                        "Usa --creation-id con el identificador numérico obtenido en inspect.",
                    );
                }
            }
            "--port" if port.is_none() => {
                port = iter
                    .next()
                    .and_then(|value| value.to_str())
                    .and_then(port_number);
                if port.is_none() {
                    return bad("Usa --port con un número de 1 a 65535.");
                }
            }
            _ if port.is_none() && port_number(arg).is_some() => port = port_number(arg),
            _ => {
                return bad(
                    "Uso: mmaeterm ports stop PUERTO [--tcp | --udp] [--pid PID] [--creation-id ID] [--force] [--yes] [--json]",
                );
            }
        }
    }
    let Some(port) = port else {
        return bad("Indica un puerto de 1 a 65535. Uso: mmaeterm ports stop PUERTO");
    };
    let target =
        match process_control::resolve_stop_target(port, protocol, pid, creation_id.as_deref()) {
            Ok(target) => target,
            Err(error) if error.kind() == io::ErrorKind::InvalidInput => {
                return bad(&error.to_string());
            }
            Err(error) => return Err(error.into()),
        };
    let mode = if force {
        process_control::StopMode::Force
    } else {
        process_control::StopMode::Graceful
    };
    if !yes {
        if !io::stdin().is_terminal() {
            return bad(
                "Inspecciona el puerto y pasa --yes para confirmar la detención (usa --force solo como segunda opción).",
            );
        }
        println!(
            "Objetivo verificado: {} {} · {} (PID {})",
            target.protocol.name(),
            target.local,
            visible(&target.name),
            target.pid
        );
        if let Some(path) = &target.path {
            println!("  Ejecutable:  {}", visible(&path.display().to_string()));
        }
        if let Some(owner) = &target.owner {
            println!("  Propietario: {}", visible(owner));
        }
        println!("  Identidad:   {}", target.creation_id);
        if force {
            println!(
                "ADVERTENCIA: la terminación forzada finaliza el proceso al instante y puede provocar pérdida de datos no guardados."
            );
            print!("¿Confirmas la terminación FORZADA de este proceso? [s/N] ");
        } else {
            print!("¿Intentar la detención controlada de este proceso? [s/N] ");
        }
        io::stdout().flush()?;
        let mut answer = String::new();
        io::stdin().read_line(&mut answer)?;
        if !matches!(
            answer.trim().to_ascii_lowercase().as_str(),
            "s" | "si" | "sí"
        ) {
            println!("Operación cancelada.");
            return Ok(0);
        }
    }
    let report = process_control::stop_target(&target, mode, Duration::from_millis(2500))?;
    if json {
        print_json(&report)?;
    } else {
        println!(
            "{}: {} ({} · PID {})",
            report.mode.label(),
            visible(&report.message),
            visible(&report.process_name),
            report.pid
        );
        if report.force_available {
            println!(
                "Segunda opción con advertencia: mmaeterm ports stop {} --pid {} --creation-id {} --force",
                report.port, report.pid, report.creation_id
            );
        }
    }
    Ok(i32::from(
        report.status == process_control::StopStatus::StillRunning,
    ))
}

fn status_label(status: &str) -> &'static str {
    match status {
        "access_denied" => "Acceso denegado",
        _ => "No disponible",
    }
}

pub fn doctor(args: &[OsString]) -> ResultCode {
    let (json, directory, boundary) = match project_options(args) {
        Ok(options) => options,
        Err(error) => return bad(error),
    };
    let directory = directory.map_or_else(env::current_dir, Ok)?;
    let report = if boundary.is_some() {
        doctor::inspect_bounded(&directory, boundary.as_deref())?
    } else {
        doctor::inspect(&directory)?
    };
    if json {
        print_json(&report)?;
    } else {
        println!(
            "Entorno de desarrollo · {}",
            visible(&report.project.root.display().to_string())
        );
        for tool in &report.tools {
            let result = match (tool.status, &tool.version) {
                (_, Some(version)) => visible(version),
                ("found", _) => "En PATH".into(),
                ("unverified", _) => "Sin verificar".into(),
                _ => "No encontrado".into(),
            };
            println!("{:<12} {result}", tool.name);
            if let Some(path) = &tool.path {
                println!("             {}", visible(&path.display().to_string()));
            }
            if tool.status == "unverified"
                && let Some(detail) = &tool.detail
            {
                println!("             {}", visible(detail));
            }
        }
        warnings(&report.warnings);
    }
    Ok(0)
}

pub fn project(args: &[OsString]) -> ResultCode {
    let args = match args.split_first() {
        Some((action, rest)) if action == "inspect" => rest,
        _ => args,
    };
    let (json, directory, boundary) = match project_options(args) {
        Ok(options) => options,
        Err(error) => return bad(error),
    };
    let directory = directory.map_or_else(env::current_dir, Ok)?;
    let report = project::inspect_bounded(&directory, boundary.as_deref())?;
    if json {
        print_json(&report)?;
    } else {
        println!("Proyecto: {}", visible(&report.name));
        println!("Raíz: {}", visible(&report.root.display().to_string()));
        if !report.technologies.is_empty() {
            println!("Tecnologías: {}", report.technologies.join(", "));
        }
        match &report.git_root {
            Some(path) => println!("Git: {}", visible(&path.display().to_string())),
            None => println!("Git: sin repositorio detectado"),
        }
        if let Some(manager) = report.package_manager.as_deref() {
            println!("Gestor de paquetes: {manager}");
        }
        if let Some(requirement) = &report.node_requirement {
            println!(
                "Node solicitado: {} ({})",
                visible(&requirement.version),
                requirement.source
            );
        }
        if !report.markers.is_empty() {
            println!("\nArchivos detectados:");
            for marker in &report.markers {
                println!("  {}", marker.file);
            }
        }
        if !report.scripts.is_empty() {
            println!("\nScripts disponibles:");
            for script in &report.scripts {
                println!("  {}", visible(script));
            }
        }
        if !report.actions.is_empty() {
            println!("Acciones propuestas:");
            for action in &report.actions {
                println!(
                    "  {} · {} {}",
                    action.id,
                    action.program,
                    action.args.join(" ")
                );
            }
        }
        warnings(&report.warnings);
    }
    Ok(0)
}

fn project_options(
    args: &[OsString],
) -> Result<(bool, Option<PathBuf>, Option<PathBuf>), &'static str> {
    let mut json = false;
    let mut directory = None;
    let mut boundary = None;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--json") if !json => json = true,
            Some("--cwd") if directory.is_none() => {
                let value = args
                    .next()
                    .filter(|value| !value.is_empty() && !value.to_string_lossy().starts_with("--"))
                    .ok_or("Usa --cwd seguido de una carpeta.")?;
                directory = Some(PathBuf::from(value));
            }
            Some("--workspace-root") if boundary.is_none() => {
                let value = args
                    .next()
                    .filter(|value| !value.is_empty() && !value.to_string_lossy().starts_with("--"))
                    .ok_or("Usa --workspace-root seguido de una carpeta.")?;
                boundary = Some(PathBuf::from(value));
            }
            _ => return Err("Usa --cwd RUTA, --workspace-root RUTA y/o --json."),
        }
    }
    Ok((json, directory, boundary))
}

fn port_number(text: &str) -> Option<u16> {
    text.parse::<u16>().ok().filter(|port| *port != 0)
}

fn bad(message: &str) -> ResultCode {
    eprintln!("MMaeTerm: {message}");
    Ok(2)
}

fn print_json(value: &impl serde::Serialize) -> Result<(), serde_json::Error> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

pub(crate) fn visible(text: &str) -> String {
    text.chars()
        .filter(|&ch| {
            !ch.is_control() && !matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .collect()
}

fn warnings(items: &[String]) {
    for warning in items {
        eprintln!("Aviso: {}", visible(warning));
    }
}

pub fn git(args: &[OsString]) -> ResultCode {
    use mmaeterm_core::git;
    if args.first().is_some_and(|arg| arg == "--help") {
        println!(
            "mmaeterm git [status|diff] [--cwd RUTA] [--json]\nPara diff: --staged, --path RUTA y --hunks"
        );
        println!("mmaeterm git stage|unstage RUTA [--hunk N [--revision ID]] [--cwd RUTA] [--yes]");
        println!("mmaeterm git conflict RUTA [--cwd RUTA] [--json]");
        println!("mmaeterm git resolve RUTA [--cwd RUTA] [--yes]");
        println!("mmaeterm git branches [--cwd RUTA] [--json]");
        println!("mmaeterm git switch RAMA [--cwd RUTA] [--yes]");
        println!("mmaeterm git commit [-m MENSAJE] [--cwd RUTA] [--yes]");
        println!("mmaeterm git pull|push [--cwd RUTA] [--yes]");
        return Ok(0);
    }
    if let Some((action, rest)) = args.split_first()
        && let Some(
            action @ ("stage" | "unstage" | "conflict" | "resolve" | "branches" | "commit"
            | "switch" | "pull" | "push"),
        ) = action.to_str()
    {
        return git_action(action, rest);
    }
    let (diff, args) = match args.split_first() {
        Some((action, rest)) if action == "diff" => (true, rest),
        Some((action, rest)) if action == "status" => (false, rest),
        _ => (false, args),
    };
    let (mut json, mut directory, mut staged, mut path) = (false, None, false, None);
    let mut show_hunks = false;
    let mut items = args.iter();
    while let Some(arg) = items.next() {
        match arg.to_str() {
            Some("--json") if !json => json = true,
            Some("--cwd") if directory.is_none() => {
                directory = items
                    .next()
                    .filter(|value| !value.is_empty() && !value.to_string_lossy().starts_with("--"))
                    .map(PathBuf::from);
                if directory.is_none() {
                    return bad("Usa --cwd con una carpeta.");
                }
            }
            Some("--staged") if diff && !staged => staged = true,
            Some("--hunks") if diff && !show_hunks => show_hunks = true,
            Some("--path") if diff && path.is_none() => {
                path = items
                    .next()
                    .and_then(|value| value.to_str())
                    .filter(|value| !value.is_empty());
                if path.is_none() {
                    return bad("Usa --path con una ruta literal UTF-8.");
                }
            }
            _ => return bad("Argumento de git inválido. Usa mmaeterm git --help."),
        }
    }

    let directory = directory.map_or_else(env::current_dir, Ok)?;
    if diff {
        let report = git::diff(&directory, staged, path)?;
        if json {
            print_json(&report)?;
        } else if report.patch.is_empty() {
            println!("No hay diferencias en la selección.");
        } else {
            let mut hunks = report.hunks.iter().peekable();
            for (index, line) in report.patch.lines().enumerate() {
                if show_hunks && let Some(hunk) = hunks.next_if(|hunk| hunk.line == index) {
                    println!("[Fragmento {} · revisión {}]", hunk.number, hunk.revision);
                }
                println!(
                    "{}",
                    line.split('\t').map(visible).collect::<Vec<_>>().join("\t")
                );
            }
        }
        return Ok(0);
    }

    let report = git::status(&directory)?;
    if json {
        print_json(&report)?;
    } else {
        println!("Git · {}", visible(&report.root.display().to_string()));
        println!(
            "Rama: {}",
            visible(report.branch.as_deref().unwrap_or("HEAD separado"))
        );
        if report.head.is_none() {
            println!("Aún no hay commits.");
        }
        if let Some(upstream) = &report.upstream {
            let count = |value: Option<u32>| value.map_or_else(|| "n/d".into(), |n| n.to_string());
            println!(
                "Seguimiento: {} · {} por delante · {} por detrás",
                visible(upstream),
                count(report.ahead),
                count(report.behind)
            );
        }
        if report.changes.is_empty() {
            println!("Árbol de trabajo limpio.");
        }
        for change in &report.changes {
            let status = match change.kind {
                "untracked" => "??".into(),
                "unmerged" => format!(
                    "{}{} conflicto",
                    change.staged.unwrap_or('.'),
                    change.unstaged.unwrap_or('.')
                ),
                _ => format!(
                    "{}{}",
                    change.staged.unwrap_or('.'),
                    change.unstaged.unwrap_or('.')
                ),
            };
            if let Some(original) = &change.original_path {
                println!(
                    "{status}  {} → {}",
                    visible(original),
                    visible(&change.path)
                );
            } else {
                println!("{status}  {}", visible(&change.path));
            }
        }
        if !report.changes.is_empty() {
            println!("Primer carácter: índice. Segundo: árbol de trabajo.");
        }
        if !report.remotes.is_empty() {
            println!("\nRemotos:");
        }
        for remote in report.remotes {
            for address in &remote.fetch {
                println!("  {} (fetch) {}", visible(&remote.name), visible(address));
            }
            for address in &remote.push {
                println!("  {} (push)  {}", visible(&remote.name), visible(address));
            }
        }
    }
    Ok(0)
}

fn git_action(action: &str, args: &[OsString]) -> ResultCode {
    use mmaeterm_core::git::{self, Edit, FileAction, Transfer};
    let mut args = args.iter();
    let target = if matches!(action, "commit" | "branches" | "pull" | "push") {
        String::new()
    } else {
        let Some(target) = args
            .next()
            .and_then(|arg| arg.to_str())
            .filter(|target| !target.is_empty())
        else {
            return bad("Indica la ruta literal del archivo o el nombre de la rama.");
        };
        target.to_owned()
    };
    let (mut directory, mut number, mut revision, mut message) = (None, None, None, None);
    let (mut yes, mut json) = (false, false);
    while let Some(flag) = args.next() {
        match flag.to_str() {
            Some("--cwd") if directory.is_none() => {
                directory = Some(PathBuf::from(
                    args.next()
                        .filter(|arg| !arg.is_empty())
                        .ok_or("Falta la carpeta.")?,
                ))
            }
            Some("--yes") if !yes && !matches!(action, "conflict" | "branches") => yes = true,
            Some("--json") if !json && matches!(action, "conflict" | "branches") => json = true,
            Some("--hunk") if number.is_none() && matches!(action, "stage" | "unstage") => {
                number = Some(
                    args.next()
                        .and_then(|arg| arg.to_str())
                        .ok_or("Indica el número de fragmento.")?
                        .parse()?,
                );
            }
            Some("--revision") if revision.is_none() && matches!(action, "stage" | "unstage") => {
                revision = Some(
                    args.next()
                        .and_then(|arg| arg.to_str())
                        .ok_or("Indica la revisión del diff.")?
                        .to_owned(),
                );
            }
            Some("-m" | "--message") if message.is_none() && action == "commit" => {
                message = Some(
                    args.next()
                        .and_then(|arg| arg.to_str())
                        .ok_or("Indica un mensaje de commit.")?
                        .to_owned(),
                );
            }
            _ => return bad("Opción de Git inválida. Consulta mmaeterm git --help."),
        }
    }
    if revision.is_some() && number.is_none() {
        return bad("Usa --revision con --hunk.");
    }
    let directory = directory.map_or_else(env::current_dir, Ok)?;
    if action == "conflict" {
        let report = git::conflict(&directory, &target)?;
        if json {
            print_json(&report)?;
        } else {
            println!(
                "{} · {}\n{}",
                report.code,
                visible(&report.path),
                report.explanation
            );
            for stage in report.stages {
                println!("\n{} · {}", stage.label, stage.object);
                if let Some(preview) = stage.preview {
                    for line in preview.lines() {
                        println!("{}", visible(line));
                    }
                } else {
                    println!("Vista previa no disponible.");
                }
            }
            println!("Edita el archivo y usa git resolve para preparar el resultado.");
        }
        return Ok(0);
    }
    if action == "branches" {
        let branches = git::branches(&directory)?;
        if json {
            print_json(&branches)?;
        } else {
            for branch in branches {
                println!("{}", visible(&branch));
            }
        }
        return Ok(0);
    }
    if !yes && !io::stdin().is_terminal() {
        return bad("Usa --yes para autorizar cambios de Git en modo no interactivo.");
    }
    let edit = match action {
        "commit" => {
            let message = match message {
                Some(message) => message,
                None if io::stdin().is_terminal() => {
                    print!("Mensaje de commit: ");
                    io::stdout().flush()?;
                    let mut line = String::new();
                    io::stdin().read_line(&mut line)?;
                    line.trim_end().into()
                }
                None => return bad("Indica -m con el mensaje de commit."),
            };
            Edit::commit(&directory, message)?
        }
        "switch" => Edit::switch(&directory, target)?,
        "pull" => Edit::sync(&directory, Transfer::Pull)?,
        "push" => Edit::sync(&directory, Transfer::Push)?,
        _ => {
            let file_action = match action {
                "unstage" => FileAction::Unstage,
                "resolve" => FileAction::Resolve,
                _ => FileAction::Stage,
            };
            if let Some(number) = number {
                Edit::hunk(&directory, target, file_action, number, revision)?
            } else {
                Edit::file(&directory, target, file_action)?
            }
        }
    };
    let summary = edit
        .summary
        .lines()
        .map(visible)
        .collect::<Vec<_>>()
        .join("\n");
    if !yes && !confirm_action(&format!("{summary}\n¿Aplicar?"))? {
        return Ok(0);
    }
    edit.apply()?;
    println!("Acción de Git completada.");
    Ok(0)
}

pub fn docker(args: &[OsString]) -> ResultCode {
    use mmaeterm_core::docker::{self, Kind, Query};
    if args.first().is_some_and(|arg| arg == "--help") {
        println!("mmaeterm docker [status|inventory|containers|images|networks|volumes] [--json]");
        println!("mmaeterm docker start|stop|pause|resume|restart CONTENEDOR [--yes]");
        println!(
            "mmaeterm docker logs CONTENEDOR [--tail N] [--since 30m] [--contains TEXTO] [--stream stdout|stderr] [--json]"
        );
        println!("mmaeterm docker stats CONTENEDOR [--json]");
        println!("mmaeterm docker exec CONTENEDOR [--shell sh|bash|cmd.exe|powershell.exe|pwsh]");
        println!(
            "mmaeterm docker compose [plan|up|restart|down] [--cwd CARPETA | --file RUTA] [--json | --yes]"
        );
        return Ok(0);
    }
    if let Some((verb, rest)) = args
        .split_first()
        .and_then(|(verb, rest)| verb.to_str().map(|verb| (verb, rest)))
    {
        if verb == "compose" {
            return docker_compose(rest);
        }
        if let Some(action) = docker::Action::parse(verb) {
            let (reference, confirmed) = match rest {
                [name] => (name, false),
                [name, flag] if flag == "--yes" => (name, true),
                _ => return bad("Indica un único contenedor y, opcionalmente, --yes."),
            };
            if !confirmed && !io::stdin().is_terminal() {
                return bad("Usa --yes para autorizar la acción en modo no interactivo.");
            }
            let container =
                docker::Container::resolve(reference.to_str().ok_or("Contenedor inválido.")?)?;
            if !confirmed
                && !confirm_action(&format!(
                    "¿{} {} en {}?",
                    action.label(),
                    visible(&container.name),
                    container.endpoint()
                ))?
            {
                return Ok(0);
            }
            container.apply(action)?;
            println!("Acción completada para {}.", visible(&container.name));
            return Ok(0);
        }
        if matches!(verb, "logs" | "stats" | "exec") {
            let Some((reference, options)) = rest.split_first() else {
                return bad("Indica un contenedor. Consulta mmaeterm docker --help.");
            };
            let reference = reference.to_str().ok_or("Contenedor inválido.")?;
            match verb {
                "logs" => return docker_logs(reference, options),
                "stats" => {
                    let json = match options {
                        [] => false,
                        [flag] if flag == "--json" => true,
                        _ => return bad("Usa docker stats CONTENEDOR [--json]."),
                    };
                    let stats = docker::Container::resolve(reference)?.stats()?;
                    if json {
                        print_json(&stats)?;
                    } else {
                        for (label, value) in stats.fields() {
                            println!("{label:28} {}", visible(value));
                        }
                    }
                    return Ok(0);
                }
                _ => {
                    let shell = match options {
                        [] => None,
                        [flag, shell] if flag == "--shell" => {
                            Some(shell.to_str().ok_or("Shell inválido.")?)
                        }
                        _ => return bad("Usa docker exec CONTENEDOR [--shell SHELL]."),
                    };
                    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
                        return bad("Abre docker exec dentro de una terminal interactiva.");
                    }
                    let status = docker::Container::resolve(reference)?.terminal(shell)?;
                    return Ok(status.code().unwrap_or(1));
                }
            }
        }
    }
    let (mut json, mut query) = (false, None);
    for arg in args {
        let action = match arg.to_str() {
            Some("--json") if !json => {
                json = true;
                continue;
            }
            Some("status") => Query::Status,
            Some("inventory") => Query::Inventory,
            Some("containers") => Query::List(Kind::Containers),
            Some("images") => Query::List(Kind::Images),
            Some("networks") => Query::List(Kind::Networks),
            Some("volumes") => Query::List(Kind::Volumes),
            _ => return bad("Argumento de docker inválido. Usa mmaeterm docker --help."),
        };
        if query.replace(action).is_some() {
            return bad("Elige un solo informe de Docker.");
        }
    }
    let report = docker::query(query.unwrap_or(Query::Status));
    if json {
        print_json(&report)?;
    } else {
        match &report.engine_version {
            Some(version) => println!("Docker Engine local · {}", visible(version)),
            None => println!("Docker Engine local no disponible."),
        }
        for section in &report.sections {
            println!("\n{} ({})", section.kind.name(), section.items.len());
            for row in &section.items {
                let values = section
                    .kind
                    .columns()
                    .iter()
                    .filter_map(|(key, _)| row.get(*key))
                    .filter(|value| !value.is_empty())
                    .map(|value| visible(value))
                    .collect::<Vec<_>>();
                println!("  {}", values.join("  ·  "));
            }
        }
        warnings(&report.warnings);
    }
    Ok(i32::from(report.status != "available"))
}

pub(crate) fn confirm_action(prompt: &str) -> io::Result<bool> {
    print!("{prompt} [s/N] ");
    io::stdout().flush()?;
    let mut answer = String::new();
    io::stdin().read_line(&mut answer)?;
    Ok(matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "s" | "si" | "sí"
    ))
}

fn docker_logs(reference: &str, options: &[OsString]) -> ResultCode {
    use mmaeterm_core::docker::{Container, LogFilter, Stream};
    let mut filter = LogFilter::default();
    let mut json = false;
    let mut options = options.iter();
    let mut seen = std::collections::BTreeSet::new();
    while let Some(flag) = options.next() {
        let flag = flag.to_str().ok_or("Opción de logs inválida.")?;
        if !seen.insert(flag) {
            return bad("Usa cada opción de logs una sola vez.");
        }
        if flag == "--json" {
            json = true;
            continue;
        }
        let value = options
            .next()
            .and_then(|value| value.to_str())
            .ok_or("Falta el valor del filtro de logs.")?;
        match flag {
            "--tail" => filter.tail = value.parse()?,
            "--since" => filter.since = Some(value.into()),
            "--contains" => filter.contains = value.into(),
            "--stream" => {
                filter.stream = Some(match value {
                    "stdout" => Stream::Stdout,
                    "stderr" => Stream::Stderr,
                    _ => return bad("Usa --stream stdout o --stream stderr."),
                })
            }
            _ => return bad("Opción de logs inválida. Consulta mmaeterm docker --help."),
        }
    }
    filter.validate()?;
    let lines = Container::resolve(reference)?.logs(&filter)?;
    if json {
        print_json(&lines)?;
    } else {
        for line in lines {
            let message = visible(&line.message);
            let text = match &line.timestamp {
                Some(time) => format!("{} {message}", visible(time)),
                None => message,
            };
            match line.stream {
                Stream::Stdout => println!("{text}"),
                Stream::Stderr => eprintln!("{text}"),
            }
        }
    }
    Ok(0)
}

fn docker_compose(args: &[OsString]) -> ResultCode {
    use mmaeterm_core::docker::{Compose, ComposeAction};
    let mut args = args.iter().peekable();
    let verb = args.next_if(|arg| !arg.to_string_lossy().starts_with('-'));
    let action = match verb.and_then(|arg| arg.to_str()) {
        None | Some("plan") => None,
        Some(action) => {
            Some(ComposeAction::parse(action).ok_or("Usa compose plan, up, restart o down.")?)
        }
    };
    let (mut cwd, mut file, mut json, mut confirmed) = (None, None, false, false);
    while let Some(flag) = args.next() {
        match flag.to_str() {
            Some("--cwd") if cwd.is_none() => {
                cwd = Some(PathBuf::from(args.next().ok_or("Falta la carpeta.")?))
            }
            Some("--file") if file.is_none() => {
                file = Some(PathBuf::from(args.next().ok_or("Falta el archivo.")?))
            }
            Some("--yes") if action.is_some() && !confirmed => confirmed = true,
            Some("--json") if action.is_none() && !json => json = true,
            _ => return bad("Opción de Compose inválida. Consulta mmaeterm docker --help."),
        }
    }
    if cwd.is_some() && file.is_some() {
        return bad("Elige --cwd o --file.");
    }
    if action.is_some() && !confirmed && !io::stdin().is_terminal() {
        return bad("Usa --yes para autorizar la acción en modo no interactivo.");
    }
    let file = match file {
        Some(file) => file,
        None => {
            let cwd = cwd.map_or_else(std::env::current_dir, Ok)?;
            Compose::detect(&cwd)
                .or_else(|| Compose::detect(&project::inspect(&cwd).ok()?.root))
                .ok_or("No se encontró un archivo Compose. Indica uno con --file.")?
        }
    };
    let compose = Compose::resolve(&file)?;
    if let Some(action) = action {
        let preview = compose.prompt(action);
        if confirmed {
            println!(
                "{}",
                preview.lines().map(visible).collect::<Vec<_>>().join("\n")
            );
        } else if !confirm_action(&preview.lines().map(visible).collect::<Vec<_>>().join("\n"))? {
            return Ok(0);
        }
        compose.apply(action)?;
        println!("Acción completada.");
    } else {
        let info = compose.info();
        let checks = compose.port_checks();
        if json {
            print_json(&serde_json::json!({
                "file": info.file,
                "name": info.name,
                "services": info.services,
                "endpoint": info.endpoint,
                "ports": checks
            }))?;
        } else {
            println!(
                "Compose · {}\n{}\nMotor: {}",
                visible(info.name),
                visible(&info.file.display().to_string()),
                info.endpoint
            );
            for service in info.services {
                println!("  {}", visible(service));
            }
            for port in checks {
                println!("  {} · {}", visible(&port.label()), port.summary());
            }
        }
    }
    Ok(0)
}
