use crate::tool_data::{Content, Item, Row};
use mmaeterm_core::{commands, history, monitor::Monitor, processes, project, tasks};
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone)]
pub enum Target {
    Configured(String),
    Npm(String),
    Action(String),
}

impl Target {
    pub fn name(&self) -> &str {
        match self {
            Self::Configured(name) | Self::Npm(name) | Self::Action(name) => name,
        }
    }

    fn plan(&self, root: &Path) -> io::Result<tasks::Plan> {
        match self {
            Self::Configured(name) => tasks::ProjectTasks::load(root)?.plan(name),
            Self::Npm(name) => tasks::npm_plan(root, name, None, Default::default()),
            Self::Action(name) => tasks::action_plan(root, name),
        }
    }

    pub fn preview(&self, directory: &Path) -> io::Result<(Content, Launch)> {
        let plan = self.plan(directory)?;
        let mut rows = vec![Row::text(
            "Confirma en la terminal de ejecución",
            "[s/N] después de revisar el plan",
        )];
        for (index, layer) in plan.layers.iter().enumerate() {
            for name in layer {
                let step = &plan.steps[name];
                rows.push(Row::text(
                    format!("Etapa {} · {name} · {} s", index + 1, step.timeout_seconds),
                    step.executable.display().to_string(),
                ));
                if !step.args.is_empty() {
                    rows.push(Row::text(
                        format!("{:?}", step.args),
                        "Argumentos de la etapa",
                    ));
                }
                if !step.ports.is_empty() {
                    let ports = step
                        .ports
                        .iter()
                        .map(u16::to_string)
                        .collect::<Vec<_>>()
                        .join(", ");
                    rows.push(Row::text(
                        format!("Puertos esperados: {ports}"),
                        name.clone(),
                    ));
                }
            }
        }
        for conflict in &plan.port_conflicts {
            let process = conflict.process.as_deref().unwrap_or("Proceso desconocido");
            let pid = conflict.pid.map_or("—".into(), |pid| pid.to_string());
            rows.push(Row::text(
                format!("Conflicto en puerto {} ({})", conflict.port, conflict.task),
                format!(
                    "{} · {process} · PID {pid} · {}",
                    conflict.local, conflict.origin
                ),
            ));
        }
        for warning in &plan.port_warnings {
            rows.push(Row::text("Aviso de puertos", warning.clone()));
        }
        let prefix = match self {
            Self::Configured(_) => ["tasks", "run"],
            Self::Npm(_) => ["project", "run"],
            Self::Action(_) => ["project", "action"],
        };
        let command = Launch {
            title: format!("Tarea {}", self.name()),
            args: prefix
                .into_iter()
                .chain([self.name()])
                .map(str::to_owned)
                .collect(),
            directory: plan.root.clone(),
        };
        Ok((
            Content {
                heading: format!("Plan · {}", self.name()),
                context: plan.root.display().to_string(),
                rows,
            },
            command,
        ))
    }
}

pub struct Launch {
    pub title: String,
    pub args: Vec<String>,
    pub directory: PathBuf,
}

pub fn load_tasks(directory: &Path) -> io::Result<Content> {
    let project = project::inspect(directory)?;
    let root = project.root;
    let mut rows = Vec::new();
    if root.join("mmaeterm.tasks.json").is_file() {
        match tasks::ProjectTasks::load(&root) {
            Ok(tasks) => rows.extend(tasks.names().into_iter().map(|name| Row {
                title: name.into(),
                summary: "Tarea configurada".into(),
                item: Item::Task(root.clone(), Target::Configured(name.into())),
            })),
            Err(error) => rows.push(Row::text("No se pudo leer las tareas", error.to_string())),
        }
    }
    rows.extend(project.scripts.into_iter().map(|name| Row {
        title: name.clone(),
        summary: "Script npm".into(),
        item: Item::Task(root.clone(), Target::Npm(name)),
    }));
    rows.extend(project.actions.into_iter().map(|action| Row {
        title: action.label.into(),
        summary: "Acción del proyecto".into(),
        item: Item::Task(root.clone(), Target::Action(action.id.into())),
    }));
    let recent = history::list(Some(&root), None, 30)?;
    rows.extend(recent.runs.into_iter().map(|run| Row {
        title: format!("{} · {}", run.target, status(&run.status)),
        summary: format!("Ejecución · {:.1} s", run.elapsed_ms as f64 / 1000.0),
        item: Item::Run {
            id: run.id,
            target: run.target,
            active: run.status == "running",
        },
    }));
    rows.extend(
        recent
            .warnings
            .into_iter()
            .map(|warning| Row::text("Aviso de historial", warning)),
    );
    Ok(Content {
        heading: "Tareas y ejecuciones recientes".into(),
        context: root.display().to_string(),
        rows,
    })
}

pub fn run_detail(id: &str) -> io::Result<Content> {
    let run = history::show(id)?;
    let mut rows = Vec::new();
    for (index, layer) in run.layers.iter().enumerate() {
        for step in &run.steps {
            if layer.contains(&step.task) {
                rows.push(Row::text(
                    format!("{} · {}", step.task, status(&step.status)),
                    format!(
                        "Etapa {} · {} ms · {} líneas",
                        index + 1,
                        step.elapsed_ms,
                        step.stdout_lines + step.stderr_lines
                    ),
                ));
            }
        }
    }
    Ok(Content {
        heading: format!("{} · {}", run.target, status(&run.status)),
        context: run.root.display().to_string(),
        rows,
    })
}

fn status(value: &str) -> &str {
    match value {
        "running" => "Activa",
        "ok" => "Correcta",
        "failed" => "Fallida",
        "cancelled" => "Cancelada",
        "timeout" => "Tiempo agotado",
        "pending" => "Pendiente",
        "skipped" => "Omitida",
        "interrupted" => "Interrumpida",
        _ => value,
    }
}

pub fn load_commands(directory: &Path) -> io::Result<Content> {
    let root = project::inspect(directory)?.root;
    let rows = commands::catalogue(&root)
        .into_iter()
        .map(|entry| Row {
            title: format!("mmaeterm {}", entry.args),
            summary: format!("{} · {}", entry.category, entry.description),
            item: Item::Command(root.clone(), entry),
        })
        .collect();
    Ok(Content {
        heading: "Explorador de comandos".into(),
        context: root.display().to_string(),
        rows,
    })
}

pub fn load_resources(monitor: &Monitor) -> Content {
    let heading = monitor.heading();
    let Some(report) = &monitor.report else {
        return Content {
            heading,
            context: monitor
                .error
                .clone()
                .unwrap_or_else(|| "Esperando la primera muestra…".into()),
            rows: Vec::new(),
        };
    };
    let rows = report
        .processes
        .iter()
        .take(50)
        .map(|process| {
            let memory = process.working_set_bytes.map_or("—".into(), |value| {
                format!("{:.0} MiB", value as f64 / 1048576.0)
            });
            Row::text(
                format!("{} · PID {}", process.name, process.pid),
                format!(
                    "CPU {}  ·  RAM {memory}",
                    processes::percent(process.cpu_percent)
                ),
            )
        })
        .collect();
    let context = monitor.error.clone().unwrap_or_else(|| {
        format!(
            "{} procesos · {} sin métricas",
            report.process_count, report.inaccessible_count
        )
    });
    Content {
        heading,
        context,
        rows,
    }
}

pub fn resource_history(monitor: &Monitor) -> Content {
    let rows = monitor
        .history()
        .map(|(age, cpu, memory)| {
            Row::text(
                format!("Hace {:.1} s", age.as_secs_f64()),
                format!(
                    "CPU {} · RAM {}",
                    processes::percent(cpu),
                    processes::percent(memory)
                ),
            )
        })
        .collect();
    Content {
        heading: "Historial de recursos".into(),
        context: "Más reciente primero".into(),
        rows,
    }
}
