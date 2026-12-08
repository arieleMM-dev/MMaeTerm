use crate::screen::{self, Event, Screen};
use mmaeterm_core::commands::{self, Entry, Input};
use mmaeterm_core::monitor::Monitor;
use mmaeterm_core::{
    docker, doctor, git, history, port_context, ports, process_control, project, tasks,
};
use std::error::Error;
use std::ffi::OsString;
use std::fmt::Write as _;
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::time::Duration;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

type ResultCode = Result<i32, Box<dyn Error>>;
const DATA_LINE: usize = 5;
const TABS: [Tab; 7] = [
    Tab::Ports,
    Tab::Docker,
    Tab::Environment,
    Tab::Tasks,
    Tab::Git,
    Tab::Commands,
    Tab::Resources,
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Ports,
    Docker,
    Environment,
    Tasks,
    Git,
    Commands,
    Resources,
}

impl Tab {
    fn label(self) -> &'static str {
        match self {
            Self::Ports => "Puertos",
            Self::Docker => "Docker",
            Self::Environment => "Entorno",
            Self::Tasks => "Tareas",
            Self::Git => "Git",
            Self::Commands => "Comandos",
            Self::Resources => "Recursos",
        }
    }
}

pub fn interactive() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal()
}

pub fn command(args: &[OsString]) -> ResultCode {
    let help = "mmaeterm ui [ports|docker|doctor|tasks|git|commands|resources] [--cwd RUTA] [--interval-ms 500..30000] [--samples 1..120]";
    if args == ["--help"] {
        println!("{help}");
        return Ok(0);
    }
    let mut rest = args;
    let tab = if let Some((name, next)) = rest.split_first().filter(|(name, _)| *name != "--cwd") {
        rest = next;
        match name.to_str() {
            Some("ports") => Tab::Ports,
            Some("docker") => Tab::Docker,
            Some("doctor") => Tab::Environment,
            Some("tasks") => Tab::Tasks,
            Some("git") => Tab::Git,
            Some("commands") => Tab::Commands,
            Some("resources") => Tab::Resources,
            _ => return Err(help.into()),
        }
    } else {
        Tab::Ports
    };
    let (mut cwd, mut interval, mut samples) = (None, None, None);
    for pair in rest.chunks(2) {
        let [flag, value] = pair else {
            return Err(help.into());
        };
        match flag.to_str() {
            Some("--cwd") if cwd.is_none() && !value.is_empty() => cwd = Some(PathBuf::from(value)),
            Some("--interval-ms") if interval.is_none() => {
                interval = Some(
                    value
                        .to_str()
                        .and_then(|value| value.parse::<u64>().ok())
                        .filter(|value| (500..=30000).contains(value))
                        .ok_or(help)?,
                );
            }
            Some("--samples") if samples.is_none() => {
                samples = Some(
                    value
                        .to_str()
                        .and_then(|value| value.parse::<usize>().ok())
                        .filter(|value| (1..=120).contains(value))
                        .ok_or(help)?,
                );
            }
            _ => return Err(help.into()),
        }
    }
    run(
        tab,
        cwd.map_or_else(std::env::current_dir, Ok)?,
        Monitor::new(
            Duration::from_millis(interval.unwrap_or(2000)),
            samples.unwrap_or(30),
        ),
    )
}

enum Item {
    Text,
    Port(ports::Endpoint),
    Docker { id: String, status: String },
    Compose(PathBuf),
    Task { kind: &'static str, name: String },
    Run(history::RunRecord),
    File(PathBuf, git::Change),
    Hunk(PathBuf, String, bool, git::Hunk),
    Branch(String),
    Command(Entry),
}

struct Row {
    label: String,
    item: Item,
}

impl Row {
    fn text(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            item: Item::Text,
        }
    }
}

#[derive(Default)]
struct Panel {
    heading: String,
    columns: String,
    rows: Vec<Row>,
}

#[derive(Clone, Copy)]
enum Action {
    Tab(Tab),
    Select(usize),
    Refresh,
    Scope,
    Open,
    InspectPort,
    StopPort,
    Docker(docker::Action),
    Logs(Option<docker::Stream>),
    Stats,
    DockerTerminal,
    Compose(Option<docker::ComposeAction>),
    Run,
    Details,
    CancelRun,
    Diff(bool),
    GitFile(git::FileAction),
    GitConflict,
    GitHunk,
    GitBranches,
    GitSwitch,
    GitCommit,
    GitSync(git::Transfer),
    Confirm,
    Back,
    Quit,
    Search,
    FinishSearch,
    ClearSearch,
    Prepare,
    Review,
    PauseMonitor,
    SortMonitor,
    MonitorHistory,
}

enum Pending {
    PortStop(process_control::StopTarget, process_control::StopMode),
    Docker(docker::Container, docker::Action),
    Compose(docker::Compose, docker::ComposeAction),
    Run(String, String),
    Command(Vec<OsString>),
    Git(git::Edit),
}

impl Pending {
    fn prompt(&self) -> String {
        match self {
            Self::PortStop(target, process_control::StopMode::Graceful) => format!(
                "¿Detención controlada de {} (PID {}) en {}?",
                target.name, target.pid, target.local
            ),
            Self::PortStop(target, process_control::StopMode::Force) => format!(
                "ADVERTENCIA: ¿Forzar cierre de {} (PID {})? Puede perder datos.",
                target.name, target.pid
            ),
            Self::Docker(container, action) => format!(
                "¿{} {}? {}",
                action.label(),
                container.name,
                container.endpoint()
            ),
            Self::Compose(compose, action) => {
                format!("¿{} el stack {}?", action.label(), compose.info().name)
            }
            Self::Run(_, target) => format!("¿Cancelar la ejecución de {target}?"),
            Self::Command(_) => "Confirma el comando y los argumentos".into(),
            Self::Git(edit) => edit
                .summary
                .lines()
                .next()
                .unwrap_or("Revisar acción de Git")
                .into(),
        }
    }
}

struct Interface {
    tab: Tab,
    root: PathBuf,
    project: String,
    system_ports: bool,
    panel: Panel,
    detail: Option<Panel>,
    pending: Option<Pending>,
    selected: usize,
    alert: String,
    catalogue: Option<Vec<Entry>>,
    query: Input,
    searching: bool,
    draft: Option<(Entry, Input)>,
    monitor: Monitor,
}

impl Interface {
    fn data_line(&self) -> usize {
        DATA_LINE + usize::from(matches!(self.tab, Tab::Docker | Tab::Git))
    }

    fn current(&self) -> &Panel {
        self.detail.as_ref().unwrap_or(&self.panel)
    }

    fn load(&mut self, screen: &Screen) {
        self.detail = None;
        self.pending = None;
        if self.tab == Tab::Commands && self.catalogue.is_none() {
            self.catalogue = Some(commands::catalogue(&self.root));
        }
        if self.tab == Tab::Resources {
            self.monitor.refresh();
            self.rebuild();
            return;
        }
        let _ = screen.write("\x1b[2J\x1b[HConsultando…");
        self.rebuild();
    }

    fn rebuild(&mut self) {
        self.panel = self.read_panel().unwrap_or_else(|error| Panel {
            heading: error.to_string(),
            ..Panel::default()
        });
        self.selected = self.selected.min(self.panel.rows.len().saturating_sub(1));
    }

    fn read_panel(&self) -> Result<Panel, Box<dyn Error>> {
        match self.tab {
            Tab::Ports => {
                let filter = ports::Filter {
                    protocol: Some(ports::Protocol::Tcp),
                    recent: true,
                    ..ports::Filter::default()
                };
                let (_, report) = port_context::inventory_with_origin(
                    (!self.system_ports).then_some(self.root.as_path()),
                    &filter,
                )?;
                let scope = if self.system_ports {
                    "Sistema"
                } else {
                    "Proyecto actual"
                };
                let heading = if let Some(warning) = report.warnings.first() {
                    warning.clone()
                } else if report.endpoints.is_empty() {
                    format!("{scope} · Sin puertos asociados en escucha")
                } else {
                    format!(
                        "{scope} · {} direcciones TCP en escucha",
                        report.endpoints.len()
                    )
                };
                let mut rows = report
                    .endpoints
                    .into_iter()
                    .map(|endpoint| {
                        let process = endpoint
                            .process
                            .as_ref()
                            .and_then(|process| process.name.as_deref())
                            .unwrap_or("—");
                        let name = endpoint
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
                            })
                            .map_or_else(
                                || process.to_owned(),
                                |label| format!("{label} · {process}"),
                            );
                        let pid = endpoint.pid.map_or("—".to_owned(), |pid| pid.to_string());
                        Row {
                            label: format!(
                                "{:<26} {:<14} {:<9} {name}",
                                endpoint.local.to_string(),
                                endpoint.origin(),
                                pid
                            ),
                            item: Item::Port(endpoint),
                        }
                    })
                    .collect::<Vec<_>>();
                if rows.is_empty() && !self.system_ports {
                    rows.push(Row::text(
                        "Inicia un servicio desde Tareas o pulsa g para ver el sistema.",
                    ));
                }
                rows.extend(
                    report
                        .notes
                        .into_iter()
                        .filter(|note| note.starts_with("Docker local:"))
                        .map(Row::text),
                );
                Ok(Panel {
                    heading,
                    columns:
                        "DIRECCIÓN                  ORIGEN         PID       SERVICIO · PROCESO"
                            .into(),
                    rows,
                })
            }
            Tab::Docker => {
                let report = docker::query(docker::Query::List(docker::Kind::Containers));
                let heading = report.warnings.first().cloned().unwrap_or_else(|| {
                    format!(
                        "Docker local · {}",
                        report.engine_version.as_deref().unwrap_or("Disponible")
                    )
                });
                let mut rows = report
                    .sections
                    .into_iter()
                    .flat_map(|section| section.items)
                    .filter_map(|mut item| {
                        let id = item.remove("id")?;
                        let status = item.remove("state").unwrap_or_default();
                        let name = item.remove("name").unwrap_or_default();
                        let image = item.remove("image").unwrap_or_default();
                        let ports = item.remove("ports").unwrap_or_default();
                        let state = match status.as_str() {
                            "running" => "En marcha",
                            "paused" => "Pausado",
                            "exited" => "Detenido",
                            "created" => "Creado",
                            _ => &status,
                        };
                        Some(Row {
                            label: format!("{name}  ·  {state}  ·  {image}  {ports}"),
                            item: Item::Docker { id, status },
                        })
                    })
                    .collect::<Vec<_>>();
                if let Some(file) = docker::Compose::detect(&self.root) {
                    rows.insert(
                        0,
                        Row {
                            label: format!("Stack Compose · {}", file.display()),
                            item: Item::Compose(file),
                        },
                    );
                }
                let heading = if rows.is_empty() && report.warnings.is_empty() {
                    "Docker local · Sin contenedores".into()
                } else {
                    heading
                };
                Ok(Panel {
                    heading,
                    columns: "CONTENEDOR  ·  ESTADO  ·  IMAGEN  ·  PUERTOS".into(),
                    rows,
                })
            }
            Tab::Environment => {
                let report = doctor::inspect_bounded(&self.root, Some(&self.root))?;
                let heading = if report.project.technologies.is_empty() {
                    "Herramientas detectadas".into()
                } else {
                    report.project.technologies.join(" · ")
                };
                let mut rows = report
                    .tools
                    .into_iter()
                    .filter(|tool| {
                        if report.project.recommended_tools.is_empty() {
                            tool.path.is_some()
                        } else {
                            report.project.recommended_tools.contains(&tool.name)
                        }
                    })
                    .map(|tool| {
                        let status = tool.version.as_deref().unwrap_or(if tool.path.is_some() {
                            "Disponible"
                        } else {
                            "Falta"
                        });
                        Row::text(format!(
                            "{:<18} {status:<19} {}",
                            tool.name,
                            tool.path
                                .as_ref()
                                .map(|path| path.display().to_string())
                                .unwrap_or_default()
                        ))
                    })
                    .collect::<Vec<_>>();
                rows.extend(report.warnings.into_iter().map(Row::text));
                Ok(Panel {
                    heading,
                    columns: "HERRAMIENTA        VERSIÓN / ESTADO    RUTA".into(),
                    rows,
                })
            }
            Tab::Tasks => {
                let info = project::inspect(&self.root)?;
                let task_row = |kind, name: String, label| Row {
                    label,
                    item: Item::Task { kind, name },
                };
                let mut rows = Vec::new();
                if self.root.join("mmaeterm.tasks.json").is_file() {
                    match tasks::ProjectTasks::load(&self.root) {
                        Ok(tasks) => {
                            rows.extend(tasks.names().into_iter().map(|name| {
                                task_row("task", name.into(), format!("Tarea · {name}"))
                            }))
                        }
                        Err(error) => {
                            rows.push(Row::text(format!("mmaeterm.tasks.json · {error}")))
                        }
                    }
                }
                rows.extend(
                    info.scripts
                        .into_iter()
                        .map(|name| task_row("npm", name.clone(), format!("npm · {name}"))),
                );
                rows.extend(info.actions.into_iter().map(|action| {
                    task_row(
                        "action",
                        action.id.into(),
                        format!("Acción · {}", action.label),
                    )
                }));
                let report = history::list(Some(&self.root), None, 30)?;
                rows.extend(report.runs.into_iter().map(|run| Row {
                    label: format!(
                        "Ejecución · {} · {} · {:.1} s",
                        run.target,
                        run_status(&run.status),
                        run.elapsed_ms as f64 / 1000.0
                    ),
                    item: Item::Run(run),
                }));
                let heading = if rows.is_empty() {
                    "Sin tareas ni ejecuciones para este proyecto"
                } else {
                    "Tareas del proyecto y ejecuciones recientes"
                };
                Ok(Panel {
                    heading: heading.into(),
                    columns: "NOMBRE  ·  ESTADO".into(),
                    rows,
                })
            }
            Tab::Git => {
                let status = git::status(&self.root)?;
                let ahead = status.ahead.unwrap_or_default();
                let behind = status.behind.unwrap_or_default();
                Ok(Panel {
                    heading: format!(
                        "Rama {} · ↑{ahead} ↓{behind} · {} cambios",
                        status.branch.as_deref().unwrap_or("HEAD"),
                        status.changes.len()
                    ),
                    columns: "ESTADO  ARCHIVO".into(),
                    rows: status
                        .changes
                        .into_iter()
                        .map(|change| Row {
                            label: if change.kind == "untracked" {
                                format!("??      {}", change.path)
                            } else {
                                format!(
                                    "{}{}      {}{}",
                                    change.staged.unwrap_or(' '),
                                    change.unstaged.unwrap_or(' '),
                                    change.path,
                                    if change.kind == "unmerged" {
                                        " · conflicto"
                                    } else {
                                        ""
                                    }
                                )
                            },
                            item: Item::File(status.root.clone(), change),
                        })
                        .collect(),
                })
            }
            Tab::Commands => {
                let mut scored = self
                    .catalogue
                    .iter()
                    .flatten()
                    .filter_map(|entry| entry.score(&self.query.text).map(|score| (score, entry)))
                    .collect::<Vec<_>>();
                if !self.query.text.trim().is_empty() {
                    scored.sort_by_key(|b| std::cmp::Reverse(b.0));
                }
                let rows = scored
                    .into_iter()
                    .map(|(_, entry)| Row {
                        label: format!("{:<9}  mmaeterm {}", entry.category, entry.args),
                        item: Item::Command(entry.clone()),
                    })
                    .collect::<Vec<_>>();
                let heading = if rows.is_empty() {
                    "Sin comandos que coincidan".into()
                } else {
                    format!(
                        "{} comandos · selecciona uno para ver sus opciones",
                        rows.len()
                    )
                };
                Ok(Panel {
                    heading,
                    columns: "CATEGORÍA  COMANDO".into(),
                    rows,
                })
            }
            Tab::Resources => {
                let mut rows = self
                    .monitor
                    .trends()
                    .into_iter()
                    .map(Row::text)
                    .collect::<Vec<_>>();
                if let Some(report) = &self.monitor.report {
                    rows.push(Row::text(format!(
                        "{} procesos · {} sin métricas",
                        report.process_count, report.inaccessible_count
                    )));
                    rows.push(Row::text(format!(
                        "{:>7} {:>8} {:>12}  PROCESO",
                        "PID", "CPU", "RAM"
                    )));
                    rows.extend(report.processes.iter().take(50).map(|item| {
                        Row::text(format!(
                            "{:>7} {:>8} {:>12}  {}",
                            item.pid,
                            crate::activity::percent(item.cpu_percent),
                            crate::activity::memory(item.working_set_bytes),
                            item.name
                        ))
                    }));
                } else {
                    rows.push(Row::text("Esperando la primera muestra…"));
                }
                if let Some(error) = &self.monitor.error {
                    rows.insert(0, Row::text(error));
                }
                Ok(Panel {
                    heading: self.monitor.heading(),
                    columns: "USO TOTAL · MUESTRAS RECIENTES".into(),
                    rows,
                })
            }
        }
    }

    fn buttons(&self) -> Vec<(&'static str, Action)> {
        if self.pending.is_some() {
            return vec![
                (
                    if matches!(self.pending, Some(Pending::Command(_))) {
                        "Ejecutar [s]"
                    } else if matches!(self.pending, Some(Pending::Git(_))) {
                        "Confirmar [s]"
                    } else {
                        "Confirmar [Enter]"
                    },
                    Action::Confirm,
                ),
                ("Volver [Esc]", Action::Back),
            ];
        }
        if self.draft.is_some() {
            return vec![
                ("Revisar [Enter]", Action::Review),
                ("Volver [Esc]", Action::Back),
            ];
        }
        if self.searching {
            return vec![("Ver resultados [Enter]", Action::FinishSearch)];
        }
        if let Some(detail) = &self.detail {
            let mut buttons = vec![("Volver [Esc]", Action::Back)];
            match detail.rows.get(self.selected).map(|row| &row.item) {
                Some(Item::Hunk(_, _, true, _)) => {
                    buttons.push(("Retirar fragmento [Enter]", Action::GitHunk))
                }
                Some(Item::Hunk(_, _, false, _)) => {
                    buttons.push(("Preparar fragmento [Enter]", Action::GitHunk))
                }
                Some(Item::Branch(_)) => buttons.push(("Cambiar rama [Enter]", Action::GitSwitch)),
                _ => (),
            }
            return buttons;
        }
        let mut buttons = vec![("Actualizar [r]", Action::Refresh)];
        let item = self.panel.rows.get(self.selected).map(|row| &row.item);
        if self.tab == Tab::Git {
            buttons.push(("Ramas [b]", Action::GitBranches));
            buttons.extend([
                ("Pull [f]", Action::GitSync(git::Transfer::Pull)),
                ("Push [p]", Action::GitSync(git::Transfer::Push)),
            ]);
            if self.panel.rows.iter().any(|row| matches!(&row.item, Item::File(_, change) if change.staged.is_some() && change.kind != "unmerged")) {
                buttons.push(("Commit [c]", Action::GitCommit));
            }
        }
        if self.tab == Tab::Ports {
            buttons.push((
                if self.system_ports {
                    "Proyecto [g]"
                } else {
                    "Sistema [g]"
                },
                Action::Scope,
            ));
        }
        if self.tab == Tab::Commands {
            buttons.push(("Buscar [/]", Action::Search));
            if !self.query.text.is_empty() {
                buttons.push(("Limpiar [x]", Action::ClearSearch));
            }
        }
        if self.tab == Tab::Resources {
            buttons.push((
                if self.monitor.paused {
                    "Reanudar [p]"
                } else {
                    "Pausar [p]"
                },
                Action::PauseMonitor,
            ));
            buttons.push((
                if self.monitor.memory_first {
                    "Ordenar por CPU [m]"
                } else {
                    "Ordenar por RAM [m]"
                },
                Action::SortMonitor,
            ));
            buttons.push(("Historial [h]", Action::MonitorHistory));
        }
        match item {
            Some(Item::Command(_)) => buttons.push(("Preparar [Enter]", Action::Prepare)),
            Some(Item::Port(endpoint)) => {
                buttons.push(("Inspeccionar [i]", Action::InspectPort));
                if endpoint.pid.is_some() {
                    buttons.push(("Detener [d]", Action::StopPort));
                }
                if port_context::local_http_url(endpoint.local).is_some() {
                    buttons.push(("Abrir HTTP [Enter]", Action::Open));
                }
            }
            Some(Item::Docker { status, .. }) => {
                use docker::Action::*;
                buttons.push(("Logs [l]", Action::Logs(None)));
                match status.as_str() {
                    "running" => buttons.extend([
                        ("Métricas [m]", Action::Stats),
                        ("Terminal [t]", Action::DockerTerminal),
                        ("Detener [d]", Action::Docker(Stop)),
                        ("Pausar [p]", Action::Docker(Pause)),
                        ("Reiniciar [e]", Action::Docker(Restart)),
                    ]),
                    "paused" => buttons.push(("Reanudar [s]", Action::Docker(Resume))),
                    "created" | "exited" => buttons.push(("Iniciar [s]", Action::Docker(Start))),
                    _ => (),
                }
                buttons.push(("stderr [b]", Action::Logs(Some(docker::Stream::Stderr))));
            }
            Some(Item::Compose(_)) => buttons.extend([
                ("Plan [Enter]", Action::Compose(None)),
                (
                    "Levantar [u]",
                    Action::Compose(Some(docker::ComposeAction::Up)),
                ),
                (
                    "Reiniciar [e]",
                    Action::Compose(Some(docker::ComposeAction::Restart)),
                ),
                (
                    "Bajar [d]",
                    Action::Compose(Some(docker::ComposeAction::Down)),
                ),
            ]),
            Some(Item::Task { .. }) => buttons.push(("Ejecutar [Enter]", Action::Run)),
            Some(Item::Run(run)) => {
                buttons.push(("Detalle [Enter]", Action::Details));
                if run.status == "running" {
                    buttons.push(("Cancelar [c]", Action::CancelRun));
                }
            }
            Some(Item::File(_, change)) if change.kind == "unmerged" => buttons.extend([
                ("Conflicto [Enter]", Action::GitConflict),
                (
                    "Marcar resuelto [v]",
                    Action::GitFile(git::FileAction::Resolve),
                ),
            ]),
            Some(Item::File(_, change)) => {
                if change.kind == "untracked" || change.unstaged.is_some() {
                    buttons.push((
                        "Preparar archivo [a]",
                        Action::GitFile(git::FileAction::Stage),
                    ));
                }
                if change.unstaged.is_some() {
                    buttons.push(("Diff [Enter]", Action::Diff(false)));
                }
                if change.staged.is_some() {
                    buttons.extend([
                        ("Diff preparado [s]", Action::Diff(true)),
                        (
                            "Retirar archivo [u]",
                            Action::GitFile(git::FileAction::Unstage),
                        ),
                    ]);
                }
            }
            _ => (),
        }
        buttons
    }
}

fn run_status(status: &str) -> &str {
    match status {
        "running" => "Activa",
        "ok" => "Correcta",
        "failed" => "Fallida",
        "cancelled" => "Cancelada",
        "timeout" => "Tiempo agotado",
        "pending" => "Pendiente",
        "skipped" => "Omitida",
        "interrupted" => "Interrumpida",
        _ => status,
    }
}

struct Hit {
    y: usize,
    start: usize,
    end: usize,
    action: Action,
}

fn line(frame: &mut String, y: usize, text: &str, style: &str, width: usize) {
    let mut cells = 0;
    let safe = text
        .chars()
        .filter(|ch| !ch.is_control())
        .take_while(|ch| {
            cells += ch.width().unwrap_or(0);
            cells <= width
        })
        .collect::<String>();
    let _ = write!(frame, "\x1b[{};1H\x1b[2K{style}{safe}\x1b[0m", y + 1);
}

fn bar(
    frame: &mut String,
    hits: &mut Vec<Hit>,
    y: usize,
    entries: impl IntoIterator<Item = (&'static str, Action, bool)>,
    width: usize,
) {
    let _ = write!(frame, "\x1b[{};1H\x1b[2K", y + 1);
    let mut x = 0;
    for (label, action, active) in entries {
        let end = x + label.width() + 2;
        if end > width {
            break;
        }
        let style = if active {
            "\x1b[48;5;30m\x1b[97m\x1b[1m"
        } else {
            "\x1b[36m"
        };
        let _ = write!(frame, "{style} {label} \x1b[0m ");
        hits.push(Hit {
            y,
            start: x,
            end,
            action,
        });
        x = end + 1;
    }
}

fn render(
    interface: &Interface,
    screen: &Screen,
    (width, height): (usize, usize),
) -> io::Result<Vec<Hit>> {
    let width = width.saturating_sub(1);
    let mut frame = String::new();
    let mut hits = Vec::new();
    if height < 8 || width < 24 {
        line(
            &mut frame,
            0,
            "Amplía la terminal · q salir",
            "\x1b[1m",
            width,
        );
        screen.write(&frame)?;
        return Ok(hits);
    }
    line(
        &mut frame,
        0,
        &format!(
            "MMaeTerm  /  {}  /  {}",
            interface.project,
            interface.tab.label()
        ),
        "\x1b[1;36m",
        width,
    );
    let active = TABS
        .iter()
        .position(|&tab| tab == interface.tab)
        .unwrap_or(0);
    let mut first_tab = 0;
    let mut through_active: usize = TABS[..=active]
        .iter()
        .map(|tab| tab.label().width() + 3)
        .sum();
    while through_active > width && first_tab < active {
        through_active -= TABS[first_tab].label().width() + 3;
        first_tab += 1;
    }
    bar(
        &mut frame,
        &mut hits,
        1,
        TABS[first_tab..]
            .iter()
            .copied()
            .map(|tab| (tab.label(), Action::Tab(tab), tab == interface.tab)),
        width,
    );
    let panel = interface.current();
    let heading = interface
        .pending
        .as_ref()
        .map(Pending::prompt)
        .unwrap_or_else(|| {
            if let Some((_, input)) = &interface.draft {
                format!("mmaeterm {}", input.display(width.saturating_sub(11)))
            } else if interface.searching {
                format!(
                    "Buscar: {}",
                    interface.query.display(width.saturating_sub(9))
                )
            } else {
                panel.heading.clone()
            }
        });
    line(&mut frame, 2, &heading, "\x1b[1m", width);
    let actions: Vec<_> = interface
        .buttons()
        .into_iter()
        .map(|(label, action)| (label, action, false))
        .collect();
    let mut available = width + 1;
    let split = actions
        .iter()
        .take_while(|(label, _, _)| {
            let cells = label.width() + 3;
            if cells > available {
                return false;
            }
            available -= cells;
            true
        })
        .count();
    bar(
        &mut frame,
        &mut hits,
        3,
        actions[..split].iter().copied(),
        width,
    );
    if matches!(interface.tab, Tab::Docker | Tab::Git) {
        bar(
            &mut frame,
            &mut hits,
            4,
            actions[split..].iter().copied(),
            width,
        );
    }
    let columns = if interface.tab == Tab::Commands
        && !interface.query.text.is_empty()
        && interface.detail.is_none()
        && !interface.searching
    {
        format!("Filtro: {}  ·  {}", interface.query.text, panel.columns)
    } else {
        panel.columns.clone()
    };
    let data_line = interface.data_line();
    line(&mut frame, data_line - 1, &columns, "\x1b[2m", width);
    let count = height - data_line - 1;
    let first = interface.selected.saturating_sub(count - 1);
    for y in data_line..height - 1 {
        let index = first + y - data_line;
        if let Some(row) = panel.rows.get(index) {
            let selected = index == interface.selected;
            let style = if selected {
                "\x1b[48;5;236m\x1b[97m"
            } else {
                ""
            };
            line(
                &mut frame,
                y,
                &format!("{} {}", if selected { "›" } else { " " }, row.label),
                style,
                width,
            );
            hits.push(Hit {
                y,
                start: 0,
                end: width,
                action: Action::Select(index),
            });
        } else {
            line(&mut frame, y, "", "", width);
        }
    }
    let footer = if !interface.alert.is_empty() {
        interface.alert.as_str()
    } else if matches!(interface.pending, Some(Pending::Command(_))) {
        "↑ ↓ revisar argumentos   s ejecutar   Esc volver a editar"
    } else if interface.draft.is_some() {
        "← → mover cursor   Enter revisar   Esc cancelar"
    } else if interface.searching {
        "Escribe para filtrar   ↑ ↓ resultados   Enter terminar"
    } else {
        "Tab ← → vistas   ↑ ↓ seleccionar   Esc volver   q salir"
    };
    line(&mut frame, height - 1, footer, "\x1b[36m", width);
    screen.write(&frame)?;
    Ok(hits)
}

fn run(tab: Tab, cwd: PathBuf, monitor: Monitor) -> ResultCode {
    if !interactive() {
        return Err("Abre MMaeTerm en una terminal interactiva.".into());
    }
    let project = project::inspect(&cwd)?;
    let mut interface = Interface {
        tab,
        root: project.root,
        project: project.name,
        system_ports: false,
        panel: Panel::default(),
        detail: None,
        pending: None,
        selected: 0,
        alert: String::new(),
        catalogue: None,
        query: Input::new(String::new()),
        searching: false,
        draft: None,
        monitor,
    };
    let screen = Screen::open()?;
    interface.load(&screen);
    let mut size = (0, 0);
    let mut dirty = true;
    let mut hits = Vec::new();
    loop {
        if interface.tab == Tab::Resources && interface.monitor.tick() {
            interface.rebuild();
            dirty = true;
        }
        let current_size = screen.size()?;
        if dirty || size != current_size {
            size = current_size;
            hits = render(&interface, &screen, size)?;
            dirty = false;
        }
        let action = match screen.event()? {
            Event::Key(key, ch)
                if interface.pending.is_none()
                    && interface
                        .draft
                        .as_mut()
                        .is_some_and(|(_, input)| input.key(key, ch)) =>
            {
                dirty = true;
                continue;
            }
            Event::Key(key, ch) if interface.searching && interface.query.key(key, ch) => {
                interface.selected = 0;
                interface.rebuild();
                dirty = true;
                continue;
            }
            Event::Idle => continue,
            Event::Resize => {
                dirty = true;
                continue;
            }
            Event::Click(x, y) => hits
                .iter()
                .find(|hit| hit.y == y && (hit.start..hit.end).contains(&x))
                .map(|hit| hit.action),
            Event::Wheel(down) => Some(Action::Select(if down {
                interface.selected.saturating_add(3)
            } else {
                interface.selected.saturating_sub(3)
            })),
            Event::Key(0x26, _) => Some(Action::Select(interface.selected.saturating_sub(1))),
            Event::Key(0x28, _) => Some(Action::Select(interface.selected + 1)),
            Event::Key(0x21, _) => {
                Some(Action::Select(interface.selected.saturating_sub(
                    size.1.saturating_sub(interface.data_line() + 1),
                )))
            }
            Event::Key(0x22, _) => Some(Action::Select(
                interface.selected + size.1.saturating_sub(interface.data_line() + 1),
            )),
            Event::Key(key @ (9 | 0x25 | 0x27), _) => {
                let index = TABS
                    .iter()
                    .position(|&tab| tab == interface.tab)
                    .unwrap_or(0);
                Some(Action::Tab(
                    TABS[(index + if key == 0x25 { TABS.len() - 1 } else { 1 }) % TABS.len()],
                ))
            }
            Event::Key(27, _) => Some(Action::Back),
            Event::Key(_, Some('q' | 'Q' | '\u{3}')) => Some(Action::Quit),
            Event::Key(key, ch) => interface.buttons().into_iter().find_map(|(label, action)| {
                let shortcut = label.rsplit_once('[')?.1.strip_suffix(']')?;
                ((key == 13 && shortcut == "Enter")
                    || (shortcut.len() == 1
                        && ch.is_some_and(|ch| shortcut.starts_with(ch.to_ascii_lowercase()))))
                .then_some(action)
            }),
        };
        let Some(action) = action else {
            continue;
        };
        if interface.pending.is_some()
            && !matches!(
                action,
                Action::Back | Action::Confirm | Action::Quit | Action::Select(_)
            )
        {
            continue;
        }
        if interface.draft.is_some()
            && interface.pending.is_none()
            && !matches!(
                action,
                Action::Review | Action::Back | Action::Quit | Action::Select(_)
            )
        {
            continue;
        }
        dirty = true;
        interface.alert.clear();
        match action {
            Action::Quit => return Ok(0),
            Action::Back => match interface.pending.take() {
                Some(Pending::Command(_)) => {
                    if let Some((entry, _)) = &interface.draft {
                        interface.detail = Some(command_help(entry));
                    }
                    interface.selected = 0;
                }
                Some(Pending::Compose(..)) => {
                    interface.detail = None;
                    interface.selected = 0;
                }
                Some(Pending::Git(_))
                    if interface.current().heading == "Revisar transferencia Git" =>
                {
                    interface.detail = None;
                    interface.selected = 0;
                }
                Some(_) => (),
                None if interface.searching => interface.searching = false,
                None if interface.draft.take().is_some() => {
                    interface.detail = None;
                    interface.selected = 0;
                }
                None => {
                    if interface.detail.take().is_none() {
                        return Ok(0);
                    }
                    interface.selected = 0;
                }
            },
            Action::Tab(tab) if interface.tab != tab => {
                interface.searching = false;
                interface.tab = tab;
                interface.selected = 0;
                interface.load(&screen);
            }
            Action::Tab(_) => (),
            Action::Select(index) => {
                interface.selected = index.min(interface.current().rows.len().saturating_sub(1))
            }
            Action::Refresh => {
                if interface.tab == Tab::Commands {
                    interface.catalogue = None;
                }
                interface.load(&screen);
            }
            Action::Search => interface.searching = true,
            Action::FinishSearch => interface.searching = false,
            Action::ClearSearch => {
                interface.query = Input::new(String::new());
                interface.selected = 0;
                interface.rebuild();
            }
            Action::Prepare => {
                if let Some(Row {
                    item: Item::Command(entry),
                    ..
                }) = interface.panel.rows.get(interface.selected)
                {
                    interface.detail = Some(command_help(entry));
                    interface.draft = Some((entry.clone(), Input::new(entry.args.clone())));
                    interface.selected = 0;
                }
            }
            Action::Review => {
                let Some((_, input)) = &interface.draft else {
                    continue;
                };
                match commands::command_args(&input.text) {
                    Ok(args) if !args.is_empty() && !args[0].is_empty() => {
                        let rows = args
                            .iter()
                            .map(|arg| Row::text(format!("{arg:?}")))
                            .collect();
                        interface.detail = Some(Panel {
                            heading: String::new(),
                            columns: "EJECUTABLE: mmaeterm · ARGUMENTOS".into(),
                            rows,
                        });
                        interface.pending = Some(Pending::Command(args));
                        interface.selected = 0;
                    }
                    Ok(_) => interface.alert = "Escribe un comando de MMaeTerm.".into(),
                    Err(error) => interface.alert = error.to_string(),
                }
            }
            Action::PauseMonitor => {
                interface.monitor.paused = !interface.monitor.paused;
                interface.monitor.refresh();
                interface.rebuild();
            }
            Action::SortMonitor => {
                interface.monitor.change_order();
                interface.rebuild();
            }
            Action::MonitorHistory => {
                let rows = interface
                    .monitor
                    .history()
                    .map(|(age, cpu, memory)| {
                        Row::text(format!(
                            "{:>9.1} s {:>9} {:>9}",
                            age.as_secs_f64(),
                            crate::activity::percent(cpu),
                            crate::activity::percent(memory)
                        ))
                    })
                    .collect();
                interface.detail = Some(Panel {
                    heading: "Historial de recursos · más reciente primero".into(),
                    columns: "    HACE          CPU       RAM".into(),
                    rows,
                });
                interface.selected = 0;
            }
            Action::Scope => {
                interface.system_ports = !interface.system_ports;
                interface.selected = 0;
                interface.load(&screen);
            }
            Action::Confirm => {
                let Some(pending) = interface.pending.take() else {
                    continue;
                };
                screen.write("\x1b[3;1H\x1b[2KEjecutando…")?;
                let result = match pending {
                    Pending::Command(args) => {
                        drop(screen);
                        let status = std::process::Command::new(std::env::current_exe()?)
                            .args(args)
                            .current_dir(&interface.root)
                            .status()?;
                        return Ok(status.code().unwrap_or(1));
                    }
                    Pending::PortStop(target, mode) => {
                        match process_control::stop_target(
                            &target,
                            mode,
                            Duration::from_millis(2500),
                        ) {
                            Ok(report)
                                if report.status == process_control::StopStatus::StillRunning
                                    && report.force_available
                                    && mode == process_control::StopMode::Graceful =>
                            {
                                interface.alert = report.message;
                                interface.pending = Some(Pending::PortStop(
                                    target,
                                    process_control::StopMode::Force,
                                ));
                                continue;
                            }
                            Ok(report) => Ok(report.message),
                            Err(error) => Err(error),
                        }
                    }
                    Pending::Docker(container, action) => container
                        .apply(action)
                        .map(|()| "Acción completada".to_owned()),
                    Pending::Compose(compose, action) => compose
                        .apply(action)
                        .map(|()| "Acción completada".to_owned()),
                    Pending::Git(edit) => {
                        edit.apply().map(|()| "Acción de Git completada".to_owned())
                    }
                    Pending::Run(id, _) => {
                        history::request_cancel(&id).map(|_| "Cancelación solicitada".to_owned())
                    }
                };
                interface.alert = result.unwrap_or_else(|error| error.to_string());
                interface.load(&screen);
            }
            _ => match row_action(&mut interface, &screen, action) {
                Ok(Some((kind, name))) => {
                    drop(screen);
                    return launch(kind, name, &interface.root);
                }
                Ok(None) => (),
                Err(error) => interface.alert = error.to_string(),
            },
        }
    }
}

fn command_help(entry: &Entry) -> Panel {
    Panel {
        heading: String::new(),
        columns: entry.description.into(),
        rows: vec![
            Row::text(entry.options),
            Row::text("← → mover · Inicio/Fin · Escribe para editar"),
        ],
    }
}

fn row_action(
    interface: &mut Interface,
    screen: &Screen,
    action: Action,
) -> Result<Option<(&'static str, String)>, Box<dyn Error>> {
    if matches!(action, Action::GitCommit) {
        return Ok(Some(("git-commit", String::new())));
    }
    if let Action::GitSync(action) = action {
        let edit = git::Edit::sync(&interface.root, action)?;
        interface.detail = Some(Panel {
            heading: "Revisar transferencia Git".into(),
            columns: "Confirma el remoto y la rama".into(),
            rows: edit.summary.lines().map(Row::text).collect(),
        });
        interface.selected = 0;
        interface.pending = Some(Pending::Git(edit));
        return Ok(None);
    }
    if matches!(action, Action::GitBranches) {
        let rows = git::branches(&interface.root)?
            .into_iter()
            .map(|name| Row {
                label: name.clone(),
                item: Item::Branch(name),
            })
            .collect();
        interface.detail = Some(Panel {
            heading: "Ramas locales".into(),
            columns: "Selecciona una rama y pulsa Enter".into(),
            rows,
        });
        interface.selected = 0;
        return Ok(None);
    }
    if interface.detail.is_some() {
        let selected = interface
            .current()
            .rows
            .get(interface.selected)
            .map(|row| &row.item);
        let edit = match (selected, action) {
            (Some(Item::Hunk(root, path, staged, hunk)), Action::GitHunk) => {
                let action = if *staged {
                    git::FileAction::Unstage
                } else {
                    git::FileAction::Stage
                };
                Some(git::Edit::hunk(
                    root,
                    path.clone(),
                    action,
                    hunk.number,
                    Some(hunk.revision.clone()),
                )?)
            }
            (Some(Item::Branch(branch)), Action::GitSwitch) => {
                Some(git::Edit::switch(&interface.root, branch.clone())?)
            }
            _ => None,
        };
        if let Some(edit) = edit {
            interface.pending = Some(Pending::Git(edit));
        }
        return Ok(None);
    }
    let Some(row) = interface.panel.rows.get(interface.selected) else {
        return Ok(None);
    };
    let detail = match (&row.item, action) {
        (Item::Port(endpoint), Action::Open) => {
            screen::open_http(&port_context::verify_http_listener(
                endpoint.local,
                endpoint.pid,
            )?)?;
            interface.alert = "Abierto en el navegador".into();
            None
        }
        (Item::Port(endpoint), Action::InspectPort) => {
            screen.write("\x1b[3;1H\x1b[2KInspeccionando proceso…")?;
            let report = process_control::inspect_port(
                endpoint.local.port(),
                Some(endpoint.protocol),
                endpoint.pid,
            )?;
            let mut rows = Vec::new();
            for entry in report.entries {
                rows.push(Row::text(format!(
                    "Dirección    {} {} ({}) · {}",
                    entry.protocol.name(),
                    entry.local,
                    entry.state,
                    entry.origin
                )));
                if let Some(process) = &entry.process {
                    rows.push(Row::text(format!(
                        "Proceso      {} · PID {}",
                        process.name.as_deref().unwrap_or("No disponible"),
                        process.pid
                    )));
                    if let Some(path) = &process.path {
                        rows.push(Row::text(format!("Ejecutable   {}", path.display())));
                    }
                    rows.push(Row::text(format!(
                        "Propietario  {}",
                        process.owner.as_deref().unwrap_or(
                            if process.owner_status == "access_denied" {
                                "Acceso denegado"
                            } else {
                                "No disponible"
                            }
                        )
                    )));
                    if let Some(id) = &process.creation_id {
                        rows.push(Row::text(format!("Identidad    {id}")));
                    }
                    let args_text = match &process.args {
                        Some(args) if args.is_empty() => "(sin argumentos)".to_owned(),
                        Some(args) if process.args_redacted > 0 => {
                            format!("{} ({} redactados)", args.join(" "), process.args_redacted)
                        }
                        Some(args) => args.join(" "),
                        None if process.args_status == "access_denied" => {
                            "Acceso denegado".to_owned()
                        }
                        None => "No disponible".to_owned(),
                    };
                    rows.push(Row::text(format!("Argumentos   {args_text}")));
                }
                rows.push(Row::text(if entry.stoppable {
                    "Control      Detención controlada disponible".into()
                } else {
                    format!(
                        "Control      Bloqueado: {}",
                        entry
                            .stop_block_reason
                            .as_deref()
                            .unwrap_or("Proceso protegido")
                    )
                }));
            }
            if rows.is_empty() {
                rows.push(Row::text(
                    "El servicio ya no está escuchando en ese puerto.",
                ));
            }
            Some(Panel {
                heading: format!("Inspección · puerto {}", endpoint.local.port()),
                columns: "PROCESO Y SEGURIDAD".into(),
                rows,
            })
        }
        (Item::Port(endpoint), Action::StopPort) => {
            screen.write("\x1b[3;1H\x1b[2KVerificando identidad del proceso…")?;
            let target = process_control::resolve_stop_target(
                endpoint.local.port(),
                Some(endpoint.protocol),
                endpoint.pid,
                None,
            )?;
            interface.pending = Some(Pending::PortStop(
                target,
                process_control::StopMode::Graceful,
            ));
            None
        }
        (Item::Docker { id, .. }, Action::Docker(action)) => {
            screen.write("\x1b[3;1H\x1b[2KVerificando contenedor…")?;
            interface.pending = Some(Pending::Docker(docker::Container::resolve(id)?, action));
            None
        }
        (Item::Docker { id, .. }, Action::Logs(stream)) => {
            screen.write("\x1b[3;1H\x1b[2KConsultando logs…")?;
            let container = docker::Container::resolve(id)?;
            let filter = docker::LogFilter {
                stream,
                ..Default::default()
            };
            let rows = container
                .logs(&filter)?
                .into_iter()
                .map(|line| Row::text(line.label()))
                .collect::<Vec<_>>();
            Some(Panel {
                heading: format!("Logs · {}", container.name),
                columns: if stream.is_some() {
                    "stderr · últimas 100 líneas del contenedor"
                } else {
                    "stdout y stderr · últimas 100 líneas"
                }
                .into(),
                rows,
            })
        }
        (Item::Docker { id, .. }, Action::Stats) => {
            screen.write("\x1b[3;1H\x1b[2KConsultando métricas…")?;
            let container = docker::Container::resolve(id)?;
            let stats = container.stats()?;
            Some(Panel {
                heading: format!("Métricas · {}", container.name),
                columns: "Una muestra del motor Docker".into(),
                rows: stats
                    .fields()
                    .into_iter()
                    .map(|(name, value)| Row::text(format!("{name:28} {value}")))
                    .collect(),
            })
        }
        (Item::Docker { id, status }, Action::DockerTerminal) if status == "running" => {
            return Ok(Some(("docker", id.clone())));
        }
        (Item::Compose(file), Action::Compose(action)) => {
            screen.write("\x1b[3;1H\x1b[2KConsultando Compose…")?;
            let compose = docker::Compose::resolve(file)?;
            let info = compose.info();
            let mut rows = vec![
                Row::text(format!("Archivo  {}", info.file.display())),
                Row::text(format!("Motor    {}", info.endpoint)),
            ];
            if let Some(action) = action {
                rows.push(Row::text(action.effect()));
            }
            rows.extend(
                info.services
                    .iter()
                    .map(|name| Row::text(format!("Servicio  {name}"))),
            );
            rows.extend(
                compose
                    .port_checks()
                    .into_iter()
                    .map(|port| Row::text(format!("{} · {}", port.label(), port.summary()))),
            );
            let panel = Panel {
                heading: format!("Compose · {}", info.name),
                columns: "CONFIGURACIÓN DEL PROYECTO".into(),
                rows,
            };
            if let Some(action) = action {
                interface.pending = Some(Pending::Compose(compose, action));
            }
            Some(panel)
        }
        (Item::Task { kind, name }, Action::Run) => return Ok(Some((kind, name.clone()))),
        (Item::Run(run), Action::CancelRun) => {
            interface.pending = Some(Pending::Run(run.id.clone(), run.target.clone()));
            None
        }
        (Item::Run(run), Action::Details) => Some(Panel {
            heading: format!("{} · {}", run.target, run_status(&run.status)),
            columns: "ETAPA  ·  TAREA  ·  ESTADO".into(),
            rows: run
                .layers
                .iter()
                .enumerate()
                .flat_map(|(stage, layer)| {
                    layer.iter().filter_map(move |name| {
                        let step = run.steps.iter().find(|step| &step.task == name)?;
                        Some(Row::text(format!(
                            "{} · {} · {} · {} ms",
                            stage + 1,
                            name,
                            run_status(&step.status),
                            step.elapsed_ms
                        )))
                    })
                })
                .collect(),
        }),
        (Item::File(root, change), Action::GitFile(action)) => {
            interface.pending = Some(Pending::Git(git::Edit::file(
                root,
                change.path.clone(),
                action,
            )?));
            None
        }
        (Item::File(root, change), Action::GitConflict) => {
            let report = git::conflict(root, &change.path)?;
            let mut rows = Vec::new();
            for stage in report.stages {
                rows.push(Row::text(format!("{} · {}", stage.label, stage.object)));
                if let Some(preview) = stage.preview {
                    rows.extend(preview.lines().map(Row::text));
                } else {
                    rows.push(Row::text("Vista previa no disponible."));
                }
                rows.push(Row::text(""));
            }
            Some(Panel {
                heading: format!("Conflicto {} · {}", report.code, report.path),
                columns: report.explanation.into(),
                rows,
            })
        }
        (Item::File(root, change), Action::Diff(staged)) => {
            let path = &change.path;
            let diff = git::diff(root, staged, Some(path))?;
            let rows = if diff.patch.is_empty() {
                vec![Row::text("No hay cambios en esta vista del diff.")]
            } else {
                let mut hunks = diff
                    .hunks
                    .into_iter()
                    .filter(|_| change.kind == "tracked")
                    .peekable();
                diff.patch
                    .lines()
                    .enumerate()
                    .map(|(index, line)| {
                        if let Some(hunk) = hunks.next_if(|hunk| hunk.line == index) {
                            Row {
                                label: format!("Fragmento {} · {line}", hunk.number),
                                item: Item::Hunk(root.clone(), path.clone(), staged, hunk),
                            }
                        } else {
                            Row::text(line)
                        }
                    })
                    .collect()
            };
            Some(Panel {
                heading: path.clone(),
                columns: if staged {
                    "Diff preparado · selecciona un encabezado de fragmento".into()
                } else {
                    "Diff de trabajo · selecciona un encabezado de fragmento".into()
                },
                rows,
            })
        }
        _ => None,
    };
    if detail.is_some() {
        interface.detail = detail;
        interface.selected = 0;
    }
    Ok(None)
}

fn launch(kind: &str, name: String, root: &Path) -> ResultCode {
    if kind == "git-commit" {
        return crate::tools::git(&["commit".into(), "--cwd".into(), root.as_os_str().to_owned()]);
    }
    if kind == "docker" {
        let status = docker::Container::resolve(&name)?.terminal(None)?;
        return Ok(status.code().unwrap_or(1));
    }
    let mut args = vec![
        OsString::from(name),
        OsString::from("--cwd"),
        root.as_os_str().to_owned(),
    ];
    match kind {
        "task" => {
            args.insert(0, "run".into());
            crate::workflows::tasks(&args)
        }
        "npm" => crate::workflows::npm(&args),
        _ => crate::workflows::action(&args),
    }
}
