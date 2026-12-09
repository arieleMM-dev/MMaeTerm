use mmaeterm_core::shell::Shell;
use mmaeterm_pty::capture;
use std::env;
use std::error::Error;
use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

const HELP: &str = "MMaeTerm\n\nUso:\n  mmaeterm ui [ports|docker|doctor|tasks|git|commands|resources|usage|http|health|logs] [--cwd RUTA]\n  mmaeterm commands [--cwd RUTA]\n  mmaeterm history [BUSQUEDA] [--cwd RUTA] [--shell SHELL] [--frequent] [--json]\n  mmaeterm snippets [list|add|show|remove|frequent] [--help]\n  mmaeterm complete TEXTO [--cwd RUTA] [--shell SHELL] [--json]\n  mmaeterm http [--help]\n  mmaeterm health [--help]\n  mmaeterm logs [--help]\n  mmaeterm usage [--source RUTA | --codex-local] [--json | --csv]\n  mmaeterm monitor [--interval-ms 500..30000] [--samples 1..120]\n  mmaeterm shell [--pty] [powershell|pwsh|cmd|wsl] [--cwd RUTA]\n  mmaeterm ports [PUERTO] [--system | --cwd RUTA] [--recent] [--limit N] [--details] [--json]\n  mmaeterm processes [--help]\n  mmaeterm doctor [--cwd RUTA] [--json]\n  mmaeterm project [inspect] [--cwd RUTA] [--json]\n  mmaeterm git [status|diff] [--cwd RUTA] [--json]\n  mmaeterm docker [--help]\n  mmaeterm workspace [--help]\n  mmaeterm tasks [--help]\n  mmaeterm project run SCRIPT [--cwd RUTA] [--yes]\n  mmaeterm capabilities --json\n  mmaeterm probe\n  mmaeterm --version";
const PROBE_MARKER: &str = "MMAETERM_CONPTY_OK";

pub fn run() -> i32 {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let result = match args.split_first() {
        None => {
            println!("{HELP}");
            return 0;
        }
        Some((command, rest)) => match (command.to_str(), rest) {
            (Some("--help" | "-h" | "help"), []) => {
                println!("{HELP}");
                return 0;
            }
            (Some("--version" | "-V"), []) => {
                println!("MMaeTerm {}", env!("CARGO_PKG_VERSION"));
                return 0;
            }
            (Some("capabilities"), [flag]) if flag == "--json" => capabilities(),
            (Some("ui"), rest) => crate::ui::command(rest),
            (Some("commands" | "monitor"), [flag]) if flag == "--help" => crate::ui::command(rest),
            (Some(command @ ("commands" | "monitor")), rest) => {
                let tab = if command == "monitor" {
                    "resources"
                } else {
                    "commands"
                };
                let args = std::iter::once(tab.into())
                    .chain(rest.iter().cloned())
                    .collect::<Vec<_>>();
                crate::ui::command(&args)
            }
            (
                Some(
                    command @ ("ports" | "docker" | "doctor" | "tasks" | "git" | "http" | "health"),
                ),
                [],
            ) if crate::ui::interactive() => crate::ui::command(&[command.into()]),
            (Some("shell"), rest) => match parse_shell(rest) {
                Ok((true, shell, directory)) => crate::console::run(shell, directory.as_deref()),
                Ok((false, shell, directory)) => {
                    shell.launch(directory.as_deref()).map_err(Into::into)
                }
                Err(message) => {
                    eprintln!("MMaeTerm: {message}\n\n{HELP}");
                    return 2;
                }
            },
            (Some("ports"), [flag]) if flag == "--help" => {
                println!(
                    "mmaeterm ports [PUERTO | --port N] [--system | --cwd RUTA] [--tcp | --udp] [--pid N] [--process NOMBRE] [--state ESTADO] [--all] [--recent] [--limit N] [--details] [--origin] [--project NOMBRE] [--json]\n  mmaeterm ports inspect PUERTO [--tcp | --udp] [--pid N] [--json]\n  mmaeterm ports stop PUERTO [--tcp | --udp] [--pid N] [--creation-id ID] [--force] [--yes] [--json]\n  mmaeterm ports label PUERTO NOMBRE [--tcp|--udp]\n  mmaeterm ports unlabel PUERTO [--tcp|--udp]"
                );
                return 0;
            }
            (Some(action @ ("doctor" | "project")), [flag]) if flag == "--help" => {
                println!("mmaeterm {action} [--cwd RUTA] [--json]");
                if action == "project" {
                    println!(
                        "mmaeterm project run SCRIPT [--cwd RUTA] [--timeout SEGUNDOS] [--env CLAVE=VALOR] [--yes]"
                    );
                    println!("mmaeterm project action ID [--cwd RUTA] [--json | --yes]");
                }
                return 0;
            }
            (Some("ports"), rest) => crate::tools::ports(rest),
            (Some("processes"), rest) => crate::activity::processes(rest),
            (Some("doctor"), rest) => crate::tools::doctor(rest),
            (Some("project"), [action, rest @ ..]) if action == "run" => {
                crate::workflows::npm(rest)
            }
            (Some("project"), [action, rest @ ..]) if action == "action" => {
                crate::workflows::action(rest)
            }
            (Some("workspace"), rest) => crate::workflows::workspace(rest),
            (Some("tasks"), rest) => crate::workflows::tasks(rest),
            (Some("history"), rest) => crate::productivity::history(rest),
            (Some("snippets"), rest) => crate::productivity::snippets(rest),
            (Some("complete"), rest) => crate::productivity::complete_cmd(rest),
            (Some("usage"), rest) => crate::usage::command(rest),
            (Some("http"), rest) => crate::http::command(rest),
            (Some("health"), rest) => crate::health::command(rest),
            (Some("logs"), rest) => crate::logs::command(rest),
            (Some("project"), rest) => crate::tools::project(rest),
            (Some("git"), rest) => crate::tools::git(rest),
            (Some("docker"), rest) => crate::tools::docker(rest),
            (Some("probe"), []) => probe(),
            _ => {
                eprintln!("MMaeTerm: comando o argumentos desconocidos.\n\n{HELP}");
                return 2;
            }
        },
    };
    match result {
        Ok(code) => code,
        Err(error) => {
            eprintln!("MMaeTerm: {error}");
            1
        }
    }
}

fn capabilities() -> Result<i32, Box<dyn Error>> {
    let shells = [Shell::PowerShell, Shell::Pwsh, Shell::Cmd, Shell::Wsl].map(|shell| {
        let executable = shell.executable().ok();
        serde_json::json!({"id": shell.name(), "available": executable.is_some(), "executable": executable})
    });
    let desktop = env::current_exe()?.with_file_name("mmaeterm-desktop.exe");
    let report = serde_json::json!({
        "protocol": 1,
        "version": env!("CARGO_PKG_VERSION"),
        "shells": shells,
        "desktop_available": desktop.is_file(),
        "operations": ["ports", "doctor", "project", "tasks", "workspace", "git", "docker", "processes", "history", "snippets", "complete", "usage", "http", "health", "logs"],
        "features": ["project-context", "project-actions", "workspace-create-json", "task-history", "process-sampling", "terminal-ui", "project-ports", "port-inspect", "port-stop", "task-port-conflicts", "command-history", "fuzzy-search", "snippets-library", "action-palette", "contextual-completion", "docker-control", "docker-exec", "docker-observability", "docker-compose", "command-explorer", "resource-monitor"]
    });
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(0)
}

fn parse_shell(args: &[OsString]) -> Result<(bool, Shell, Option<PathBuf>), &'static str> {
    let (pty, args) = match args.split_first() {
        Some((flag, rest)) if flag == "--pty" => (true, rest),
        _ => (false, args),
    };
    let (shell, args) = match args.split_first() {
        Some((name, rest)) if name != "--cwd" => (
            name.to_str()
                .and_then(Shell::from_name)
                .ok_or("Shell desconocido.")?,
            rest,
        ),
        _ => (Shell::PowerShell, args),
    };
    let directory = match args {
        [] => None,
        [flag, path] if flag == "--cwd" && !path.is_empty() => Some(PathBuf::from(path)),
        _ => return Err("Usa --cwd seguido de una ruta."),
    };
    Ok((pty, shell, directory))
}

fn probe() -> Result<i32, Box<dyn Error>> {
    crate::console::restrict_dll_search()?;
    let result = capture(
        &Shell::Cmd.executable()?,
        &["/d", "/c", "echo", PROBE_MARKER],
        None,
        Duration::from_secs(10),
    )?;
    if result.exit_code != 0 || !String::from_utf8_lossy(&result.output).contains(PROBE_MARKER) {
        return Err(format!(
            "ConPTY no devolvió la salida esperada (código {}).",
            result.exit_code
        )
        .into());
    }
    println!("ConPTY OK: CMD ejecutó el comando y MMaeTerm capturó su salida.");
    Ok(0)
}
