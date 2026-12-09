use mmaeterm_core::{doctor, health, history, logs, port_context, ports};
use std::collections::BTreeMap;
use std::error::Error;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

type ResultCode = Result<i32, Box<dyn Error>>;
const HELP: &str = "mmaeterm logs [--cwd RUTA] [--source npm|task|docker] [--container NOMBRE]\n\
  [--level info|warn|error] [--since MINUTOS] [--session ID] [--contains TEXTO] [--limit N] [--json]\n\
  mmaeterm logs report [--cwd RUTA] [--output ARCHIVO]\n\
  Captura una ejecución con mmaeterm tasks run NOMBRE --record-logs\n\
  o mmaeterm project run SCRIPT --record-logs.";

pub(crate) fn command(args: &[OsString]) -> ResultCode {
    match args {
        [help] if help == "--help" => {
            println!("{HELP}");
            Ok(0)
        }
        [report, flags @ ..] if report == "report" => report_command(flags),
        _ => show(args),
    }
}

fn show(args: &[OsString]) -> ResultCode {
    let (mut cwd, mut limit, mut json) = (None, None, false);
    let mut filter = logs::Filter::default();
    let mut containers = Vec::new();
    let mut args = args.iter();
    while let Some(flag) = args.next() {
        if flag == "--json" && !json {
            json = true;
            continue;
        }
        let value = args.next().ok_or(HELP)?;
        match flag.to_str() {
            Some("--cwd") if cwd.is_none() => cwd = Some(PathBuf::from(value)),
            Some("--source") if filter.source.is_none() => {
                filter.source = Some(logs::Source::parse(text(value)?).ok_or(HELP)?);
            }
            Some("--level") if filter.level.is_none() => {
                filter.level = Some(logs::Level::parse(text(value)?).ok_or(HELP)?);
            }
            Some("--since") if filter.since_minutes.is_none() => {
                let minutes = text(value)?.parse()?;
                if !(1..=10080).contains(&minutes) {
                    return Err("Usa --since 1..10080 minutos.".into());
                }
                filter.since_minutes = Some(minutes);
            }
            Some("--session") if filter.session.is_none() => {
                let session = text(value)?;
                if session.is_empty()
                    || session.len() > 64
                    || !session
                        .bytes()
                        .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
                {
                    return Err("Identificador de sesión inválido.".into());
                }
                filter.session = Some(session);
            }
            Some("--contains") if filter.contains.is_empty() => {
                let query = text(value)?;
                if query.is_empty() || query.len() > 512 {
                    return Err("Usa entre 1 y 512 bytes de texto para buscar.".into());
                }
                filter.contains = query;
            }
            Some("--limit") if limit.is_none() => {
                let count = text(value)?.parse()?;
                if !(1..=500).contains(&count) {
                    return Err("Usa --limit 1..500.".into());
                }
                limit = Some(count);
            }
            Some("--container") if containers.len() < logs::MAX_CONTAINERS => {
                let name = text(value)?.to_owned();
                if containers.contains(&name) {
                    return Err("Contenedor repetido.".into());
                }
                containers.push(name);
            }
            _ => return Err(HELP.into()),
        }
    }
    let cwd = cwd.map_or_else(std::env::current_dir, Ok)?;
    let root = mmaeterm_core::project::inspect(&cwd)?.root;
    let run = filter
        .session
        .filter(|id| id.contains('-') && filter.source != Some(logs::Source::Docker));
    let containers = if matches!(filter.source, Some(logs::Source::Npm | logs::Source::Task)) {
        &[][..]
    } else {
        &containers
    };
    let batch = logs::Batch::collect(&root, containers, run)?;
    let entries = batch.matching(&filter, limit.unwrap_or(100));
    if json {
        let value = serde_json::json!({ "entries": entries, "warnings": batch.warnings });
        println!("{}", serde_json::to_string_pretty(&value)?);
    } else {
        println!("HORA UTC  NIVEL  ORIGEN  SESIÓN  MENSAJE");
        for entry in &entries {
            println!("{}  [{}]", entry.line(), entry.session);
        }
        if entries.is_empty() {
            println!("Sin registros para estos filtros. Usa --record-logs al ejecutar una tarea.");
        }
        for warning in &batch.warnings {
            eprintln!("MMaeTerm: {warning}");
        }
    }
    Ok(0)
}

fn report_command(args: &[OsString]) -> ResultCode {
    let (mut cwd, mut output) = (None, None);
    for chunk in args.chunks(2) {
        match chunk {
            [flag, value] if flag == "--cwd" && cwd.is_none() => cwd = Some(PathBuf::from(value)),
            [flag, value] if flag == "--output" && output.is_none() => {
                output = Some(PathBuf::from(value))
            }
            _ => return Err(HELP.into()),
        }
    }
    let cwd = cwd.map_or_else(std::env::current_dir, Ok)?;
    let report = diagnostic(&cwd)?;
    let mut bytes = serde_json::to_vec_pretty(&report)?;
    bytes.push(b'\n');
    if let Some(path) = output {
        let mut file = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&path)?;
        if let Err(error) = file.write_all(&bytes).and_then(|()| file.sync_all()) {
            drop(file);
            let _ = fs::remove_file(path);
            return Err(error.into());
        }
        println!("Informe guardado en {}", path.display());
    } else {
        io::stdout().lock().write_all(&bytes)?;
    }
    Ok(0)
}

fn diagnostic(directory: &Path) -> io::Result<serde_json::Value> {
    let environment = doctor::inspect(directory)?;
    let project = &environment.project;
    let tools = environment
        .tools
        .iter()
        .map(|tool| (tool.name, tool.status))
        .collect::<BTreeMap<_, _>>();
    let runs = history::list(Some(&project.root), None, 20);
    let counts = runs.as_ref().ok().map(|history| {
        let mut counts = BTreeMap::new();
        for run in &history.runs {
            let key = match run.status.as_str() {
                "running" => "running",
                "ok" => "ok",
                "failed" => "failed",
                "timeout" => "timeout",
                "cancelled" => "cancelled",
                _ => "other",
            };
            *counts.entry(key).or_insert(0) += 1;
        }
        counts
    });
    let ports = port_context::project_inventory(&project.root, &ports::Filter::default())
        .ok()
        .map(|(_, report)| report.endpoints.len());
    let checks = health::Plan::load(&project.root)
        .ok()
        .map(|plan| plan.checks().count());
    // Only static labels and counts are eligible for the shareable report.
    Ok(serde_json::json!({
        "schema": 1,
        "mmaeterm_version": env!("CARGO_PKG_VERSION"),
        "technologies": project.technologies,
        "frameworks": project.frameworks,
        "git_present": project.git_root.is_some(),
        "scripts": project.scripts.len(),
        "tools": tools,
        "project_endpoints": ports,
        "health_checks_configured": checks,
        "recent_runs_by_status": counts,
    }))
}

fn text(value: &OsString) -> Result<&str, Box<dyn Error>> {
    value.to_str().ok_or_else(|| "Argumento inválido.".into())
}
