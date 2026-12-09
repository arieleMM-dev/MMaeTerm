use mmaeterm_core::{
    history, project,
    tasks::{self, Plan, ProjectTasks},
    workspace::{self, Profile, TabProfile},
};
use std::collections::BTreeMap;
use std::error::Error;
use std::ffi::OsString;
use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;
use std::process::Command;

type ResultCode = Result<i32, Box<dyn Error>>;

const WORKSPACE_HELP: &str = "mmaeterm workspace add NOMBRE [--cwd RUTA] [--shell SHELL]\n  mmaeterm workspace tab-add NOMBRE [--cwd RUTA] [--shell SHELL] [--title TITULO]\n  mmaeterm workspace tab-remove NOMBRE INDICE\n  mmaeterm workspace active NOMBRE INDICE\n  mmaeterm workspace default NOMBRE --shell SHELL\n  mmaeterm workspace list [--json]\n  mmaeterm workspace show NOMBRE [--json]\n  mmaeterm workspace open NOMBRE|--last\n  mmaeterm workspace last\n  mmaeterm workspace remove NOMBRE\n  mmaeterm workspace export NOMBRE ARCHIVO\n  mmaeterm workspace import ARCHIVO [--name NOMBRE]";
const TASKS_HELP: &str = "mmaeterm tasks list [--cwd RUTA] [--json]\n  mmaeterm tasks plan NOMBRE [--cwd RUTA] [--json]\n  mmaeterm tasks run NOMBRE [--cwd RUTA] [--record-logs] [--yes]\n  mmaeterm project run SCRIPT [--cwd RUTA] [--timeout SEGUNDOS] [--env CLAVE=VALOR] [--record-logs] [--yes]";

pub fn workspace(args: &[OsString]) -> ResultCode {
    let Some((action, rest)) = args.split_first() else {
        println!("{WORKSPACE_HELP}");
        return Ok(0);
    };
    match (text(action)?, rest) {
        ("--help", []) => println!("{WORKSPACE_HELP}"),
        ("add" | "tab-add", [name, flags @ ..]) => {
            let (json, flags) = match flags.split_last() {
                Some((flag, rest)) if flag == "--json" => (true, rest),
                _ => (false, flags),
            };
            let mut opts = WorkspaceOptions::parse(flags)?;
            let directory = opts.cwd.take().unwrap_or(std::env::current_dir()?);
            if action == "add" {
                if opts.title.is_some() {
                    return Err("Usa tab-add para asignar un título.".into());
                }
                let profile = Profile::new(
                    text(name)?,
                    &directory,
                    opts.shell.as_deref().unwrap_or("powershell"),
                )?;
                workspace::create(&profile)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&profile)?);
                } else {
                    println!("Workspace creado: {}", profile.name);
                }
            } else {
                let mut profile = workspace::load(text(name)?)?;
                let shell = opts.shell.as_deref().unwrap_or(&profile.default_shell);
                profile
                    .tabs
                    .push(TabProfile::new(&directory, shell, opts.title)?);
                workspace::save(&profile)?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&profile)?);
                } else {
                    println!("Pestañas en {}: {}", profile.name, profile.tabs.len());
                }
            }
        }
        ("tab-remove" | "active", [name, index]) => {
            let mut profile = workspace::load(text(name)?)?;
            let index = text(index)?
                .parse::<usize>()?
                .checked_sub(1)
                .ok_or("Los índices empiezan en 1.")?;
            if index >= profile.tabs.len() {
                return Err("Pestaña inexistente.".into());
            }
            if action == "active" {
                profile.active_tab = index;
            } else {
                if profile.tabs.len() == 1 {
                    return Err("Debe permanecer al menos una pestaña.".into());
                }
                profile.tabs.remove(index);
                if index < profile.active_tab {
                    profile.active_tab -= 1;
                }
                profile.active_tab = profile.active_tab.min(profile.tabs.len() - 1);
            }
            workspace::save(&profile)?;
            println!("Workspace actualizado: {}", profile.name);
        }
        ("default", [name, flag, shell]) if flag == "--shell" => {
            let mut profile = workspace::load(text(name)?)?;
            profile.default_shell = text(shell)?.to_owned();
            workspace::save(&profile)?;
            println!("Shell predeterminado: {}", profile.default_shell);
        }
        ("list", flags) => {
            let json = json_only(flags)?;
            let profiles = workspace::list()?;
            if json {
                println!("{}", serde_json::to_string_pretty(&profiles)?);
            } else if profiles.is_empty() {
                println!("Todavía no hay workspaces.");
            } else {
                for profile in profiles {
                    print_profile(&profile);
                }
            }
        }
        ("show", [name, flags @ ..]) => {
            let profile = workspace::load(text(name)?)?;
            if json_only(flags)? {
                println!("{}", serde_json::to_string_pretty(&profile)?);
            } else {
                print_profile(&profile);
            }
        }
        ("open", [name]) => {
            let name = if name == "--last" {
                workspace::last()?.ok_or("Todavía no se ha abierto ningún workspace.")?
            } else {
                text(name)?.to_owned()
            };
            let profile = workspace::load(&name)?;
            let desktop = std::env::current_exe()?.with_file_name("mmaeterm-desktop.exe");
            Command::new(desktop)
                .arg("--workspace")
                .arg(&profile.name)
                .spawn()?;
            println!("Abriendo workspace {}.", profile.name);
        }
        ("last", []) => match workspace::last()? {
            Some(name) => println!("{name}"),
            None => println!("Todavía no se ha abierto ningún workspace."),
        },
        ("remove", [name]) => {
            workspace::remove(text(name)?)?;
            println!("Workspace eliminado: {}", text(name)?);
        }
        ("export", [name, file]) => {
            workspace::export(text(name)?, &PathBuf::from(file))?;
            println!("Workspace exportado a {}.", PathBuf::from(file).display());
        }
        ("import", [file]) => {
            let profile = workspace::import(&PathBuf::from(file), None)?;
            println!("Workspace importado: {}", profile.name);
        }
        ("import", [file, flag, name]) if flag == "--name" => {
            let profile = workspace::import(&PathBuf::from(file), Some(text(name)?))?;
            println!("Workspace importado: {}", profile.name);
        }
        _ => return Err(format!("Argumentos inválidos.\n{WORKSPACE_HELP}").into()),
    }
    Ok(0)
}

fn print_profile(profile: &Profile) {
    println!(
        "{} | shell predeterminado: {} | {} pestañas",
        profile.name,
        profile.default_shell,
        profile.tabs.len()
    );
    for (index, tab) in profile.tabs.iter().enumerate() {
        let mark = if index == profile.active_tab {
            "*"
        } else {
            " "
        };
        println!(
            "  {mark} {}. {} | {} | {}",
            index + 1,
            tab.title.as_deref().unwrap_or(&tab.shell),
            tab.shell,
            tab.cwd.display()
        );
    }
}

#[derive(Default)]
struct WorkspaceOptions {
    cwd: Option<PathBuf>,
    shell: Option<String>,
    title: Option<String>,
}

impl WorkspaceOptions {
    fn parse(flags: &[OsString]) -> Result<Self, Box<dyn Error>> {
        let mut opts = Self::default();
        let mut chunks = flags.chunks_exact(2);
        for pair in &mut chunks {
            match text(&pair[0])? {
                "--cwd" if opts.cwd.is_none() => opts.cwd = Some(PathBuf::from(&pair[1])),
                "--shell" if opts.shell.is_none() => opts.shell = Some(text(&pair[1])?.to_owned()),
                "--title" if opts.title.is_none() => opts.title = Some(text(&pair[1])?.to_owned()),
                _ => return Err("Opción de workspace desconocida o repetida.".into()),
            }
        }
        if !chunks.remainder().is_empty() {
            return Err("Falta el valor de una opción.".into());
        }
        Ok(opts)
    }
}

pub fn tasks(args: &[OsString]) -> ResultCode {
    match args {
        [] => {
            println!("{TASKS_HELP}");
            Ok(0)
        }
        [flag] if flag == "--help" => {
            println!("{TASKS_HELP}");
            println!(
                "  mmaeterm tasks history [--cwd RUTA | --all] [--status ESTADO] [--limit N] [--json]\n  mmaeterm tasks run-info ID [--json]\n  mmaeterm tasks cancel ID [--json]"
            );
            Ok(0)
        }
        [action, flags @ ..] if action == "history" => run_history(flags),
        [action, id, flags @ ..] if action == "run-info" || action == "cancel" => {
            let json = json_only(flags)?;
            let record = if action == "cancel" {
                history::request_cancel(text(id)?)?
            } else {
                history::show(text(id)?)?
            };
            if json {
                println!("{}", serde_json::to_string_pretty(&record)?);
            } else if action == "cancel" {
                println!("Cancelación solicitada para {}.", record.id);
            } else {
                println!(
                    "{} | {} | {} | {} ms",
                    record.id, record.target, record.status, record.elapsed_ms
                );
                for step in &record.steps {
                    println!(
                        "  {} | {} | {} ms | stdout {} · stderr {}",
                        step.task,
                        step.status,
                        step.elapsed_ms,
                        step.stdout_lines,
                        step.stderr_lines
                    );
                }
            }
            Ok(0)
        }
        [action, flags @ ..] if action == "list" => {
            let opts = TaskOptions::parse(flags)?;
            opts.require_preview()?;
            let tasks = ProjectTasks::load(&opts.cwd()?)?;
            if opts.json {
                println!("{}", serde_json::to_string_pretty(&tasks.names())?);
            } else {
                for name in tasks.names() {
                    println!("{name}");
                }
            }
            Ok(0)
        }
        [action, name, flags @ ..] if action == "plan" || action == "run" => {
            let opts = TaskOptions::parse(flags)?;
            if opts.timeout.is_some() || !opts.env.is_empty() {
                return Err("Configura las variables y timeout en mmaeterm.tasks.json.".into());
            }
            let plan = ProjectTasks::load(&opts.cwd()?)?.plan(text(name)?)?;
            if action == "plan" {
                opts.require_preview()?;
                if opts.json {
                    println!("{}", serde_json::to_string_pretty(&plan)?);
                } else {
                    print_plan(&plan);
                }
                Ok(0)
            } else {
                if opts.json {
                    return Err("Usa tasks plan --json para salida JSON.".into());
                }
                run_plan(plan, opts.yes, opts.record_logs, "task", text(name)?)
            }
        }
        _ => Err(format!("Argumentos inválidos.\n{TASKS_HELP}").into()),
    }
}

pub fn npm(args: &[OsString]) -> ResultCode {
    let [script, flags @ ..] = args else {
        return Err(TASKS_HELP.into());
    };
    let opts = TaskOptions::parse(flags)?;
    if opts.json {
        return Err("project run muestra logs en tiempo real.".into());
    }
    let plan = tasks::npm_plan(&opts.cwd()?, text(script)?, opts.timeout, opts.env)?;
    run_plan(plan, opts.yes, opts.record_logs, "npm", text(script)?)
}

pub fn action(args: &[OsString]) -> ResultCode {
    let [id, flags @ ..] = args else {
        return Err(
            "Usa project action ID [--cwd RUTA] [--json | --yes] [--record-logs al ejecutar]."
                .into(),
        );
    };
    let opts = TaskOptions::parse(flags)?;
    if opts.timeout.is_some()
        || !opts.env.is_empty()
        || (opts.json && (opts.yes || opts.record_logs))
    {
        return Err("Usa --cwd y opcionalmente --json o --yes.".into());
    }
    let plan = tasks::action_plan(&opts.cwd()?, text(id)?)?;
    if opts.json {
        println!("{}", serde_json::to_string_pretty(&plan)?);
        Ok(0)
    } else {
        run_plan(plan, opts.yes, opts.record_logs, "action", text(id)?)
    }
}

fn print_plan(plan: &Plan) {
    println!("Proyecto: {}", plan.root.display());
    for (index, layer) in plan.layers.iter().enumerate() {
        println!("Etapa {} | {}", index + 1, layer.join(", "));
        for name in layer {
            let step = &plan.steps[name];
            println!(
                "  {name}: {} {:?} | {} s | {}",
                step.executable.display(),
                step.args,
                step.timeout_seconds,
                step.cwd.display()
            );
            if !step.env_names.is_empty() {
                println!("    Variables: {}", step.env_names.join(", "));
            }
            if !step.ports.is_empty() {
                let ports = step
                    .ports
                    .iter()
                    .map(u16::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                println!("    Puertos esperados: {ports}");
            }
        }
    }
    if !plan.port_conflicts.is_empty() {
        println!("\nConflictos de puertos detectados antes de arrancar:");
        for conflict in &plan.port_conflicts {
            let process = conflict.process.as_deref().unwrap_or("Proceso desconocido");
            let pid = conflict
                .pid
                .map_or_else(|| "-".into(), |pid| pid.to_string());
            println!(
                "  ! {} espera {} · ocupado por {} ({}, PID {}, origen {})",
                conflict.task, conflict.port, conflict.local, process, pid, conflict.origin
            );
            println!(
                "    Revisa con: mmaeterm ports inspect {}  o detén con: mmaeterm ports stop {}",
                conflict.port, conflict.port
            );
        }
    }
    for warning in &plan.port_warnings {
        println!("Aviso de puertos: {warning}");
    }
}

fn run_plan(plan: Plan, yes: bool, record_logs: bool, kind: &str, target: &str) -> ResultCode {
    print_plan(&plan);
    if record_logs {
        println!(
            "Se guardará la salida localmente (hasta 512 KiB), incluidos los datos que imprima la tarea."
        );
    }
    if !yes {
        if !io::stdin().is_terminal() {
            return Err("Revisa el plan y usa --yes para autorizar la ejecución.".into());
        }
        print!("¿Ejecutar estas tareas? [s/N] ");
        io::stdout().flush()?;
        let mut answer = String::new();
        io::stdin().read_line(&mut answer)?;
        if !matches!(
            answer.trim().to_ascii_lowercase().as_str(),
            "s" | "si" | "sí"
        ) {
            println!("Ejecución cancelada.");
            return Ok(0);
        }
    }
    let tracker = match history::Tracker::start(&plan, kind, target) {
        Ok(mut tracker) => {
            if record_logs && let Err(error) = tracker.enable_logs() {
                eprintln!("MMaeTerm: captura de registros no disponible: {error}");
            }
            println!("Ejecución: {}", tracker.id());
            Some(tracker)
        }
        Err(error) => {
            eprintln!("MMaeTerm: historial no disponible: {error}");
            None
        }
    };
    let result = plan.run(tracker.as_ref());
    if let Some(tracker) = &tracker {
        tracker.finish(result.as_deref().ok());
    }
    let results = result?;
    println!("\nResumen:");
    for result in &results {
        println!(
            "  {} | {} | {} ms",
            result.task, result.status, result.elapsed_ms
        );
    }
    Ok(i32::from(
        results.iter().any(|result| result.status != "ok"),
    ))
}

fn run_history(flags: &[OsString]) -> ResultCode {
    let mut directory = None;
    let mut all = false;
    let mut status = None;
    let mut limit = 30;
    let mut has_limit = false;
    let mut json = false;
    let mut args = flags.iter();
    while let Some(flag) = args.next() {
        match text(flag)? {
            "--cwd" if directory.is_none() && !all => {
                directory = Some(PathBuf::from(args.next().ok_or("Falta la ruta.")?))
            }
            "--all" if !all && directory.is_none() => all = true,
            "--status" if status.is_none() => {
                let value = text(args.next().ok_or("Falta el estado.")?)?;
                if !matches!(
                    value,
                    "running"
                        | "ok"
                        | "failed"
                        | "timeout"
                        | "cancelled"
                        | "interrupted"
                        | "unknown"
                ) {
                    return Err("Estado de historial desconocido.".into());
                }
                status = Some(value);
            }
            "--limit" if !has_limit => {
                limit = text(args.next().ok_or("Falta el límite.")?)?.parse()?;
                has_limit = true;
            }
            "--json" if !json => json = true,
            _ => return Err(
                "Usa tasks history [--cwd RUTA | --all] [--status ESTADO] [--limit N] [--json]."
                    .into(),
            ),
        }
    }
    let root = if all {
        None
    } else if let Some(directory) = directory {
        Some(directory)
    } else {
        Some(project::inspect(&std::env::current_dir()?)?.root)
    };
    let report = history::list(root.as_deref(), status, limit)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else if report.runs.is_empty() {
        println!("Todavía no hay ejecuciones en el historial.");
    } else {
        for run in &report.runs {
            println!(
                "{} | {} | {} | {} ms | {}",
                run.id,
                run.target,
                run.status,
                run.elapsed_ms,
                run.root.display()
            );
        }
        for warning in &report.warnings {
            eprintln!("MMaeTerm: {warning}");
        }
    }
    Ok(0)
}

#[derive(Default)]
struct TaskOptions {
    cwd: Option<PathBuf>,
    timeout: Option<u32>,
    env: BTreeMap<String, String>,
    yes: bool,
    json: bool,
    record_logs: bool,
}

impl TaskOptions {
    fn parse(flags: &[OsString]) -> Result<Self, Box<dyn Error>> {
        let mut opts = Self::default();
        let mut flags = flags.iter();
        while let Some(flag) = flags.next() {
            match text(flag)? {
                "--cwd" if opts.cwd.is_none() => {
                    opts.cwd = Some(PathBuf::from(flags.next().ok_or("Falta la ruta.")?))
                }
                "--timeout" if opts.timeout.is_none() => {
                    opts.timeout = Some(text(flags.next().ok_or("Falta el timeout.")?)?.parse()?)
                }
                "--env" => {
                    let (key, value) = text(flags.next().ok_or("Falta CLAVE=VALOR.")?)?
                        .split_once('=')
                        .ok_or("Usa CLAVE=VALOR.")?;
                    if opts
                        .env
                        .keys()
                        .any(|existing| existing.eq_ignore_ascii_case(key))
                    {
                        return Err("Variable repetida.".into());
                    }
                    opts.env.insert(key.to_owned(), value.to_owned());
                }
                "--record-logs" if !opts.record_logs => opts.record_logs = true,
                "--yes" if !opts.yes => opts.yes = true,
                "--json" if !opts.json => opts.json = true,
                _ => return Err("Opción desconocida o repetida.".into()),
            }
        }
        Ok(opts)
    }

    fn cwd(&self) -> io::Result<PathBuf> {
        match &self.cwd {
            Some(cwd) => Ok(cwd.clone()),
            None => std::env::current_dir(),
        }
    }

    fn require_preview(&self) -> Result<(), Box<dyn Error>> {
        if self.yes || self.record_logs || self.timeout.is_some() || !self.env.is_empty() {
            return Err("Estas opciones solo se admiten al ejecutar.".into());
        }
        Ok(())
    }
}

fn text(value: &OsString) -> Result<&str, Box<dyn Error>> {
    value
        .to_str()
        .ok_or_else(|| "Se esperaba texto válido.".into())
}

fn json_only(flags: &[OsString]) -> Result<bool, Box<dyn Error>> {
    match flags {
        [] => Ok(false),
        [flag] if flag == "--json" => Ok(true),
        _ => Err("Solo se admite --json.".into()),
    }
}
