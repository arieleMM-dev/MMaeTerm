use crate::appearance::Theme;
use crate::productivity::{self, Launch, Target};
use mmaeterm_core::{
    docker, doctor, git, health, http, port_context, ports, process_control, usage,
};
use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum View {
    #[default]
    Ports,
    Docker,
    Environment,
    Git,
    Appearance,
    Tasks,
    Commands,
    Resources,
    Workspaces,
    Usage,
    Http,
    Health,
    Logs,
}

impl View {
    pub const ALL: [Self; 13] = [
        Self::Ports,
        Self::Docker,
        Self::Environment,
        Self::Git,
        Self::Appearance,
        Self::Tasks,
        Self::Commands,
        Self::Resources,
        Self::Workspaces,
        Self::Usage,
        Self::Http,
        Self::Health,
        Self::Logs,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Ports => "Puertos",
            Self::Docker => "Docker",
            Self::Environment => "Entorno",
            Self::Git => "Git",
            Self::Appearance => "Apariencia",
            Self::Tasks => "Tareas",
            Self::Commands => "Comandos",
            Self::Resources => "Recursos",
            Self::Workspaces => "Workspaces",
            Self::Usage => "Consumo",
            Self::Http => "HTTP",
            Self::Health => "Salud",
            Self::Logs => "Registros",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Ports => "ports",
            Self::Docker => "docker",
            Self::Environment => "environment",
            Self::Git => "git",
            Self::Appearance => "appearance",
            Self::Tasks => "tasks",
            Self::Commands => "commands",
            Self::Resources => "resources",
            Self::Workspaces => "workspaces",
            Self::Usage => "usage",
            Self::Http => "http",
            Self::Health => "health",
            Self::Logs => "logs",
        }
    }
}

#[derive(Default)]
pub struct Content {
    pub heading: String,
    pub context: String,
    pub rows: Vec<Row>,
}

pub struct Row {
    pub title: String,
    pub summary: String,
    pub item: Item,
}

impl Row {
    pub fn text(title: impl Into<String>, summary: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            summary: summary.into(),
            item: Item::Text,
        }
    }
}

pub enum Item {
    Text,
    Port {
        protocol: ports::Protocol,
        address: SocketAddr,
        pid: Option<u32>,
        origin: &'static str,
    },
    Container {
        id: String,
        state: String,
    },
    Compose(PathBuf),
    Change {
        directory: PathBuf,
        path: String,
        staged: bool,
        worktree: bool,
    },
    Theme(Theme),
    Task(PathBuf, Target),
    Run {
        id: String,
        target: String,
        active: bool,
    },
    Command(PathBuf, mmaeterm_core::commands::Entry),
    Workspace(String),
}

pub enum Request {
    Load(View, PathBuf, bool),
    Usage(usage::Period),
    Port(SocketAddr, Option<u32>),
    InspectPort(ports::Protocol, u16, Option<u32>),
    ResolvePortStop(ports::Protocol, u16, Option<u32>),
    ApplyPortStop(process_control::StopTarget, process_control::StopMode),
    Logs(String, Option<docker::Stream>),
    Stats(String),
    Compose(PathBuf, Option<docker::ComposeAction>),
    ApplyCompose(docker::Compose, docker::ComposeAction),
    Diff(PathBuf, String, bool),
    Resolve(String, docker::Action),
    Apply(docker::Container, docker::Action),
    TaskPlan(PathBuf, Target),
    RunInfo(String),
    CancelRun(String),
}

pub enum Reply {
    Content(Content),
    Detail(Content),
    Open(String),
    ConfirmPortStop(process_control::StopTarget),
    PortStopResult(process_control::StopTarget, process_control::StopReport),
    Confirm(docker::Container, docker::Action),
    ConfirmCompose(docker::Compose, docker::ComposeAction),
    Applied,
    TaskPlan(Content, Launch),
    CancelRequested,
}

impl Request {
    pub fn run(self) -> io::Result<Reply> {
        match self {
            Self::Usage(period) => usage_content(&period).map(Reply::Content),
            Self::TaskPlan(directory, target) => target
                .preview(&directory)
                .map(|(content, launch)| Reply::TaskPlan(content, launch)),
            Self::RunInfo(id) => productivity::run_detail(&id).map(Reply::Detail),
            Self::CancelRun(id) => {
                mmaeterm_core::history::request_cancel(&id).map(|_| Reply::CancelRequested)
            }
            Self::Load(view, directory, system) => {
                load(view, &directory, system).map(Reply::Content)
            }
            Self::Port(address, pid) => {
                port_context::verify_http_listener(address, pid).map(Reply::Open)
            }
            Self::InspectPort(protocol, port, pid) => {
                let report = process_control::inspect_port(port, Some(protocol), pid)?;
                let mut rows = Vec::new();
                for entry in report.entries {
                    rows.push(Row::text(
                        format!(
                            "{} {} · {}",
                            entry.protocol.name(),
                            entry.local,
                            entry.state
                        ),
                        format!("Origen: {}", entry.origin),
                    ));
                    if let Some(mapping) = &entry.docker {
                        rows.push(Row::text(
                            format!("Contenedor {}", mapping.container),
                            format!("Puerto interno {}", mapping.container_port),
                        ));
                    }
                    if let Some(process) = &entry.process {
                        rows.push(Row::text(
                            format!(
                                "{} · PID {}",
                                process.name.as_deref().unwrap_or("Proceso desconocido"),
                                process.pid
                            ),
                            process.parent_pid.map_or_else(
                                || "Proceso local".into(),
                                |ppid| format!("PID padre {ppid}"),
                            ),
                        ));
                        rows.push(Row::text(
                            process.path.as_ref().map_or_else(
                                || {
                                    if process.status == "access_denied" {
                                        "Acceso denegado".into()
                                    } else {
                                        "No disponible".into()
                                    }
                                },
                                |path| path.display().to_string(),
                            ),
                            "Ejecutable",
                        ));
                        rows.push(Row::text(
                            process.owner.clone().unwrap_or_else(|| {
                                if process.owner_status == "access_denied" {
                                    "Acceso denegado".into()
                                } else {
                                    "No disponible".into()
                                }
                            }),
                            "Propietario",
                        ));
                        if let Some(id) = &process.creation_id {
                            rows.push(Row::text(id.clone(), "Identidad verificada (creation_id)"));
                        }
                        let args_title = match &process.args {
                            Some(args) if args.is_empty() => "(sin argumentos)".into(),
                            Some(args) => args.join(" "),
                            None if process.args_status == "access_denied" => {
                                "Acceso denegado".into()
                            }
                            None => "No disponible".into(),
                        };
                        let args_summary = if process.args_redacted > 0 {
                            format!(
                                "Argumentos saneados ({} valor(es) redactados)",
                                process.args_redacted
                            )
                        } else {
                            "Argumentos saneados".into()
                        };
                        rows.push(Row::text(args_title, args_summary));
                    }
                    rows.push(Row::text(
                        if entry.stoppable {
                            "Detención controlada disponible".into()
                        } else {
                            entry
                                .stop_block_reason
                                .unwrap_or_else(|| "Bloqueado por protección del sistema".into())
                        },
                        "Control de proceso",
                    ));
                }
                if rows.is_empty() {
                    rows.push(Row::text(
                        "Sin proceso activo",
                        "El puerto dejó de escuchar antes de inspeccionarlo.",
                    ));
                }
                Ok(Reply::Detail(Content {
                    heading: format!("Inspección · puerto {port}"),
                    context: format!(
                        "{} · PID {}",
                        protocol.name(),
                        pid.map_or("—".into(), |p| p.to_string())
                    ),
                    rows,
                }))
            }
            Self::ResolvePortStop(protocol, port, pid) => {
                process_control::resolve_stop_target(port, Some(protocol), pid, None)
                    .map(Reply::ConfirmPortStop)
            }
            Self::ApplyPortStop(target, mode) => {
                process_control::stop_target(&target, mode, Duration::from_millis(2500))
                    .map(|report| Reply::PortStopResult(target, report))
            }
            Self::Resolve(id, action) => {
                docker::Container::resolve(&id).map(|container| Reply::Confirm(container, action))
            }
            Self::Apply(container, action) => container.apply(action).map(|()| Reply::Applied),
            Self::Logs(id, stream) => {
                let container = docker::Container::resolve(&id)?;
                let filter = docker::LogFilter {
                    stream,
                    ..Default::default()
                };
                let rows = container
                    .logs(&filter)?
                    .into_iter()
                    .map(|line| {
                        Row::text(
                            line.message,
                            format!(
                                "{} · {}",
                                if line.stream == docker::Stream::Stderr {
                                    "stderr"
                                } else {
                                    "stdout"
                                },
                                line.timestamp.as_deref().unwrap_or("—")
                            ),
                        )
                    })
                    .collect();
                Ok(Reply::Detail(Content {
                    heading: format!("Logs de {}", container.name),
                    context: if stream.is_some() {
                        "stderr · últimas 100 líneas del contenedor"
                    } else {
                        "stdout y stderr · últimas 100 líneas"
                    }
                    .into(),
                    rows,
                }))
            }
            Self::Stats(id) => {
                let container = docker::Container::resolve(&id)?;
                let stats = container.stats()?;
                Ok(Reply::Detail(Content {
                    heading: format!("Métricas de {}", container.name),
                    context: "Una muestra del motor Docker".into(),
                    rows: stats
                        .fields()
                        .into_iter()
                        .map(|(label, value)| Row::text(label, value))
                        .collect(),
                }))
            }
            Self::Compose(file, action) => {
                let compose = docker::Compose::resolve(&file)?;
                if let Some(action) = action {
                    return Ok(Reply::ConfirmCompose(compose, action));
                }
                let info = compose.info();
                let mut rows: Vec<_> = info
                    .services
                    .into_iter()
                    .map(|name| Row::text(name, "Servicio"))
                    .collect();
                rows.extend(
                    compose
                        .port_checks()
                        .into_iter()
                        .map(|port| Row::text(port.label(), port.summary())),
                );
                Ok(Reply::Detail(Content {
                    heading: format!("Compose · {}", info.name),
                    context: info.file.display().to_string(),
                    rows,
                }))
            }
            Self::ApplyCompose(compose, action) => compose.apply(action).map(|()| Reply::Applied),
            Self::Diff(directory, path, staged) => {
                let diff = git::diff(&directory, staged, Some(&path))?;
                let rows = diff.patch.lines().map(|line| Row::text(line, "")).collect();
                Ok(Reply::Detail(Content {
                    heading: path,
                    context: if staged {
                        "Cambios preparados"
                    } else {
                        "Cambios de trabajo"
                    }
                    .into(),
                    rows,
                }))
            }
        }
    }
}

pub fn themes() -> Content {
    Content {
        heading: "Temas de la ventana".into(),
        context: "Selecciona un tema y pulsa Aplicar".into(),
        rows: Theme::ALL
            .into_iter()
            .map(|theme| Row {
                title: theme.label().into(),
                summary: match theme {
                    Theme::Verde => "Grafito y verde menta",
                    Theme::Naranja => "Cobre oscuro con naranja cálido",
                    Theme::Azul => "Azul de medianoche y celeste",
                    Theme::Rojo => "Vino oscuro y rosa cereza",
                    Theme::Cristal => "Degradado ártico con capas frías",
                    Theme::Claro => "Gris perla con tinta azul",
                    Theme::Violeta => "Sombras ciruela y luz lavanda",
                    Theme::Cafe => "Café tostado y ámbar suave",
                }
                .into(),
                item: Item::Theme(theme),
            })
            .collect(),
    }
}

fn usage_content(period: &usage::Period) -> io::Result<Content> {
    let report = usage::report(None, period)?;
    let mut rows = Vec::new();
    if report.status == "unconfigured" {
        rows.push(Row::text(
            "Selecciona una fuente local",
            "mmaeterm usage source set --codex-local",
        ));
    } else {
        let totals = report.totals;
        rows.push(Row::text("Tokens", totals.line()));
        rows.push(Row::text(
            format!("{} tokens totales", usage::metric(totals.total)),
            format!(
                "{} razonamiento · incluido en la salida",
                usage::metric(totals.reasoning)
            ),
        ));
        rows.push(Row::text(
            format!("{} hilos con uso", report.coverage.threads),
            format!(
                "{} registros · {} archivos",
                report.coverage.events, report.coverage.files
            ),
        ));
        rows.push(Row::text("Facturación N/D", "Modalidad y gasto facturado"));
        rows.extend(
            report
                .notes()
                .into_iter()
                .skip(1)
                .map(|note| Row::text(note, "")),
        );
        if !report.groups.is_empty() {
            rows.push(Row::text(
                "Consumo por modelo del contexto",
                "Proveedor · nivel · tokens totales",
            ));
            rows.extend(report.groups.iter().map(|group| {
                Row::text(
                    group.model.as_deref().unwrap_or("N/D"),
                    format!(
                        "{} · {} · {}",
                        group.provider.as_deref().unwrap_or("N/D"),
                        group.effort.as_deref().unwrap_or("N/D"),
                        usage::metric(group.tokens.total)
                    ),
                )
            }));
        }
        if !report.days.is_empty() {
            rows.push(Row::text(
                "Actividad diaria · hasta 14 días con uso",
                "Caché incluida en la entrada",
            ));
            for (date, chart) in report.daily_chart() {
                rows.push(Row::text(date, chart));
            }
        }
    }
    Ok(Content {
        heading: "Consumo de Codex".into(),
        context: format!("{} · lectura {}", report.period, report.read_at_utc),
        rows,
    })
}

fn load(view: View, directory: &Path, system: bool) -> io::Result<Content> {
    match view {
        View::Logs => Ok(Content {
            heading: "Centro de registros".into(),
            context: "npm, tareas y contenedores".into(),
            rows: vec![Row::text(
                "Captura la salida de una tarea",
                "mmaeterm tasks run NOMBRE --record-logs",
            )],
        }),
        View::Health => {
            let plan = match health::Plan::load(directory) {
                Ok(plan) => plan,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    return Ok(Content {
                        heading: "Salud del proyecto".into(),
                        context: "Comprobaciones locales".into(),
                        rows: vec![Row::text(
                            "Crea la configuración desde tu consola",
                            "mmaeterm health init",
                        )],
                    });
                }
                Err(error) => return Err(error),
            };
            Ok(Content {
                heading: "Salud del proyecto".into(),
                context: format!(
                    "{} comprobaciones · monitor bajo demanda",
                    plan.checks().count()
                ),
                rows: plan
                    .checks()
                    .map(|item| Row::text(item.name, format!("{} · {}", item.kind, item.target)))
                    .collect(),
            })
        }
        View::Http => {
            let collection = match http::Catalog::load(directory) {
                Ok(collection) => collection,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    return Ok(Content {
                        heading: "Sin colección HTTP".into(),
                        context: "Peticiones por proyecto".into(),
                        rows: vec![Row::text(
                            "Crea la colección en tu consola",
                            "mmaeterm http init",
                        )],
                    });
                }
                Err(error) => return Err(error),
            };
            let inventory = collection.inventory(None)?;
            Ok(Content {
                heading: "Peticiones HTTP".into(),
                context: format!(
                    "Entorno inicial · {}",
                    inventory.active_environment.unwrap_or("—")
                ),
                rows: inventory
                    .requests
                    .into_iter()
                    .map(|request| Row::text(request.name, request.method.name()))
                    .collect(),
            })
        }
        View::Workspaces => {
            let profiles = mmaeterm_core::workspace::list()?;
            let last = mmaeterm_core::workspace::last()?;
            let rows = profiles
                .into_iter()
                .map(|profile| {
                    let recent = if last
                        .as_deref()
                        .is_some_and(|last| last.eq_ignore_ascii_case(&profile.name))
                    {
                        " · Último"
                    } else {
                        ""
                    };
                    Row {
                        title: format!("{}{recent}", profile.name),
                        summary: format!(
                            "{} sesiones · {}",
                            profile.tabs.len(),
                            profile.tabs[profile.active_tab].cwd.display()
                        ),
                        item: Item::Workspace(profile.name),
                    }
                })
                .collect();
            Ok(Content {
                heading: "Workspaces guardados".into(),
                context: "Abre un workspace en otra ventana".into(),
                rows,
            })
        }
        View::Tasks => productivity::load_tasks(directory),
        View::Commands => productivity::load_commands(directory),
        View::Resources => Ok(Content::default()),
        View::Usage => usage_content(&usage::Period::default()),
        View::Appearance => Ok(themes()),
        View::Ports => {
            let filter = ports::Filter {
                recent: true,
                protocol: Some(ports::Protocol::Tcp),
                ..ports::Filter::default()
            };
            let (root, report) =
                port_context::inventory_with_origin((!system).then_some(directory), &filter)?;
            let context = root.map_or_else(
                || "Todos los puertos TCP de Windows".into(),
                |root| root.display().to_string(),
            );
            let heading = if report.endpoints.is_empty() {
                "Sin puertos en escucha asociados".into()
            } else {
                format!("{} puertos TCP en escucha", report.endpoints.len())
            };
            let mut rows: Vec<_> = report
                .endpoints
                .into_iter()
                .map(|endpoint| {
                    let origin = endpoint.origin();
                    let process = endpoint
                        .process
                        .as_ref()
                        .and_then(|p| p.name.as_deref())
                        .unwrap_or("Proceso desconocido");
                    let pid = endpoint.pid.map_or("—".into(), |pid| pid.to_string());
                    let label = endpoint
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
                    let summary = if let Some(mapping) = &endpoint.docker {
                        format!(
                            "{}:{} · {process} · PID {pid}",
                            mapping.container, mapping.container_port
                        )
                    } else {
                        format!("{process} · PID {pid}")
                    };
                    Row {
                        title: label.map_or_else(
                            || endpoint.local.to_string(),
                            |name| format!("{} · {name}", endpoint.local),
                        ),
                        summary,
                        item: Item::Port {
                            protocol: endpoint.protocol,
                            address: endpoint.local,
                            pid: endpoint.pid,
                            origin,
                        },
                    }
                })
                .collect();
            rows.extend(
                report
                    .warnings
                    .into_iter()
                    .map(|warning| Row::text("Consulta parcial", warning)),
            );
            if rows.is_empty() && !system {
                rows.push(Row::text(
                    "Inicia una tarea del proyecto",
                    "Ver sistema muestra todos los servicios.",
                ));
            }
            rows.extend(
                report
                    .notes
                    .into_iter()
                    .filter(|note| note.starts_with("Docker local:"))
                    .map(|note| Row::text("Origen Docker sin verificar", note)),
            );
            Ok(Content {
                heading,
                context,
                rows,
            })
        }
        View::Docker => {
            let report = docker::query(docker::Query::List(docker::Kind::Containers));
            let heading = report
                .engine_version
                .map_or("Docker Engine no disponible".into(), |version| {
                    format!("Docker Engine {version}")
                });
            let mut rows: Vec<_> = report
                .sections
                .into_iter()
                .flat_map(|section| section.items)
                .filter_map(|mut item| {
                    let id = item.remove("id")?;
                    let state = item.remove("state").unwrap_or_default();
                    let status = match state.as_str() {
                        "running" => "En marcha",
                        "paused" => "Pausado",
                        "created" => "Creado",
                        "exited" => "Detenido",
                        _ => &state,
                    };
                    let title = item.remove("name").unwrap_or_else(|| id.clone());
                    let image = item.get("image").map_or("—", String::as_str);
                    let ports = item.get("ports").filter(|ports| !ports.is_empty());
                    Some(Row {
                        title,
                        summary: ports.map_or_else(
                            || format!("{status} · {image}"),
                            |ports| format!("{status} · {image} · {ports}"),
                        ),
                        item: Item::Container { id, state },
                    })
                })
                .collect();
            if let Some(file) = docker::Compose::detect(directory).or_else(|| {
                docker::Compose::detect(&mmaeterm_core::project::inspect(directory).ok()?.root)
            }) {
                rows.insert(
                    0,
                    Row {
                        title: "Stack Compose de este proyecto".into(),
                        summary: file.display().to_string(),
                        item: Item::Compose(file),
                    },
                );
            }
            rows.extend(
                report
                    .warnings
                    .into_iter()
                    .map(|warning| Row::text("Docker local", warning)),
            );
            Ok(Content {
                heading,
                context: "Contenedores del motor local".into(),
                rows,
            })
        }
        View::Environment => {
            let report = doctor::inspect(directory)?;
            let mut rows: Vec<_> = report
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
                    let version = tool.version.as_deref().unwrap_or(if tool.path.is_some() {
                        "Disponible"
                    } else {
                        "Falta"
                    });
                    let path = tool
                        .path
                        .as_deref()
                        .map_or(String::new(), |path| path.display().to_string());
                    Row::text(format!("{} · {version}", tool.name), path)
                })
                .collect();
            rows.extend(
                report
                    .warnings
                    .into_iter()
                    .map(|warning| Row::text("Aviso de entorno", warning)),
            );
            Ok(Content {
                heading: format!("Entorno de {}", report.project.name),
                context: report.project.root.display().to_string(),
                rows,
            })
        }
        View::Git => {
            if mmaeterm_core::project::inspect(directory)?
                .git_root
                .is_none()
            {
                return Ok(Content {
                    heading: "Sin repositorio Git".into(),
                    context: directory.display().to_string(),
                    rows: Vec::new(),
                });
            }
            let status = git::status(directory)?;
            let heading = format!(
                "{} · {} cambios",
                status.branch.as_deref().unwrap_or("HEAD"),
                status.changes.len()
            );
            let rows = status
                .changes
                .into_iter()
                .map(|change| Row {
                    title: change.path.clone(),
                    summary: if change.kind == "unmerged" {
                        "Conflicto · revisar en la consola Git".into()
                    } else if change.kind == "untracked" {
                        "Archivo nuevo".into()
                    } else {
                        format!(
                            "Preparado: {}   Trabajo: {}",
                            change.staged.unwrap_or('—'),
                            change.unstaged.unwrap_or('—')
                        )
                    },
                    item: Item::Change {
                        directory: status.root.clone(),
                        path: change.path,
                        staged: change.kind != "unmerged" && change.staged.is_some(),
                        worktree: change.kind != "unmerged" && change.unstaged.is_some(),
                    },
                })
                .collect();
            Ok(Content {
                heading,
                context: status.root.display().to_string(),
                rows,
            })
        }
    }
}
