use crate::appearance::{Appearance, Palette, Theme, mix};
use crate::input::Input;
use crate::panes::Bounds;
use crate::productivity::{self, Launch};
use crate::render::{Renderer, Surface};
use crate::tool_data::{Content, Item, Reply, Request, View, themes};
use minifb::Window;
use mmaeterm_core::{commands, monitor::Monitor};
use mmaeterm_core::{docker, port_context, process_control, usage};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;

const MARGIN: usize = 14;
const BUTTON: usize = 31;
const ROW: usize = 48;
const DETAIL_ROW: usize = 25;

pub fn regions(area: Bounds, visible: bool) -> (Bounds, Option<Bounds>) {
    if !visible {
        return (area, None);
    }
    let width = if area.width >= 860 {
        (area.width * 44 / 100).clamp(390, 580)
    } else {
        area.width
    };
    let terminal = if width == area.width {
        area
    } else {
        Bounds {
            width: area.width - width,
            ..area
        }
    };
    (
        terminal,
        Some(Bounds {
            x: area.x + area.width - width,
            width,
            ..area
        }),
    )
}

#[derive(Clone, Copy)]
enum Action {
    Tab(View),
    Refresh,
    Scope,
    InspectPort,
    StopPort,
    OpenPort,
    CopyPort,
    TaskPlan,
    RunInfo,
    CancelRun,
    PrepareCommand,
    ReviewCommand,
    Launch,
    PauseMonitor,
    SortMonitor,
    IntervalMonitor,
    CapacityMonitor,
    HistoryMonitor,
    OpenFolder,
    OpenWorkspace,
    NameWorkspace,
    SaveWorkspace,
    Logs(Option<docker::Stream>),
    Stats,
    DockerTerminal,
    GitConsole,
    HttpConsole,
    HealthConsole,
    LogsConsole,
    UsagePeriod,
    Compose(Option<docker::ComposeAction>),
    Docker(docker::Action),
    Diff(bool),
    Theme,
    Accent,
    ResetAccent,
    Back,
    Select(usize),
}

type Work = (u64, Receiver<io::Result<Reply>>);

pub enum WorkspaceAction {
    Folder,
    Open(String),
    Save(String),
}

struct Draft {
    root: PathBuf,
    entry: commands::Entry,
    input: commands::Input,
}

pub struct Tools {
    pub visible: bool,
    pub focused: bool,
    pub appearance: Appearance,
    view: View,
    directory: PathBuf,
    system: bool,
    generation: u64,
    reload: bool,
    worker: Option<Work>,
    content: Content,
    detail: Option<Content>,
    selected: usize,
    notice: String,
    choose_accent: bool,
    query: String,
    searching: bool,
    filtered_rows: Option<Vec<usize>>,
    copy_address: Option<String>,
    draft: Option<Draft>,
    review: Option<Launch>,
    launch: Option<Launch>,
    launch_requested: bool,
    cancel_run: Option<(String, String)>,
    monitor: Monitor,
    usage_period: usage::Period,
    workspace_name: Option<String>,
    workspace_previous_view: Option<String>,
    workspace_action: Option<WorkspaceAction>,
}

impl Tools {
    pub fn new(appearance: Appearance) -> Self {
        Self {
            visible: false,
            focused: false,
            appearance,
            view: View::default(),
            directory: PathBuf::new(),
            system: false,
            generation: 0,
            reload: false,
            worker: None,
            content: Content::default(),
            detail: None,
            selected: 0,
            notice: String::new(),
            choose_accent: false,
            query: String::new(),
            searching: false,
            filtered_rows: None,
            copy_address: None,
            draft: None,
            review: None,
            launch: None,
            launch_requested: false,
            cancel_run: None,
            monitor: Monitor::new(Duration::from_secs(2), 30),
            usage_period: usage::Period::default(),
            workspace_name: None,
            workspace_previous_view: None,
            workspace_action: None,
        }
    }

    pub fn toggle(&mut self) {
        self.visible = !self.visible;
        self.focused = self.visible;
        self.searching = false;
        self.notice.clear();
        self.refresh();
    }

    pub fn name(&self) -> &str {
        self.view.name()
    }

    pub fn saved_view(&self) -> Option<String> {
        if self.workspace_name.is_some() {
            self.workspace_previous_view.clone()
        } else {
            self.visible.then(|| self.view.id().to_owned())
        }
    }

    pub fn restore_view(&mut self, id: &str) {
        self.visible = true;
        self.focused = false;
        self.view = View::ALL
            .into_iter()
            .find(|view| view.id() == id)
            .unwrap_or_default();
        self.refresh();
    }

    pub fn open_view(&mut self, view: View) {
        self.visible = true;
        self.focused = true;
        self.view = view;
        self.searching = false;
        self.notice.clear();
        self.refresh();
    }

    pub fn name_workspace(&mut self) {
        let previous = self.saved_view();
        self.visible = true;
        self.focused = true;
        self.view = View::Workspaces;
        self.searching = false;
        self.refresh();
        self.notice = String::new();
        self.workspace_name = Some(String::new());
        self.workspace_previous_view = previous;
    }

    pub fn take_workspace_action(&mut self) -> Option<WorkspaceAction> {
        self.workspace_action.take()
    }

    pub fn workspace_saved(&mut self, name: &str) {
        self.refresh();
        self.notice = format!("Workspace «{name}» guardado.");
    }

    pub fn context(&mut self, directory: &Path) -> bool {
        if self.directory == directory {
            return false;
        }
        self.directory = directory.to_owned();
        self.system = false;
        self.query.clear();
        self.searching = false;
        if self.visible
            && matches!(
                self.view,
                View::Ports
                    | View::Environment
                    | View::Git
                    | View::Tasks
                    | View::Commands
                    | View::Http
                    | View::Health
                    | View::Logs
            )
        {
            self.notice.clear();
            self.refresh();
            true
        } else {
            false
        }
    }

    fn refresh(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.detail = None;
        self.workspace_name = None;
        self.workspace_previous_view = None;
        self.draft = None;
        self.review = None;
        self.launch_requested = false;
        self.cancel_run = None;
        self.filtered_rows = None;
        if self.view == View::Appearance {
            self.content = themes();
            self.selected = Theme::ALL
                .iter()
                .position(|&theme| theme == self.appearance.theme)
                .unwrap_or(0);
            self.reload = false;
        } else if self.view == View::Resources {
            self.monitor.refresh();
            self.content = productivity::load_resources(&self.monitor);
            self.selected = 0;
            self.reload = false;
        } else {
            self.content = Content::default();
            self.filtered_rows = None;
            self.selected = 0;
            self.reload = self.visible;
        }
    }

    fn busy(&self) -> bool {
        self.reload
            || self
                .worker
                .as_ref()
                .is_some_and(|(generation, _)| *generation == self.generation)
    }

    fn send(&mut self, request: Request) {
        if self.worker.is_some() {
            self.notice = "Espera a que termine la consulta anterior.".into();
            return;
        }
        let (send, receive) = mpsc::channel();
        match std::thread::Builder::new().spawn(move || {
            let _ = send.send(request.run());
        }) {
            Ok(_) => self.worker = Some((self.generation, receive)),
            Err(error) => self.notice = error.to_string(),
        }
    }

    pub fn poll(&mut self, window: &Window) -> bool {
        let mut changed = false;
        if std::mem::take(&mut self.launch_requested) && self.visible {
            self.confirm_launch(window);
            changed = true;
        }
        if let Some((id, target)) = self.cancel_run.take()
            && self.visible
            && crate::native::confirm_action(
                window,
                "Cancelar ejecución",
                &format!("¿Solicitar la cancelación de {target}?"),
            )
        {
            self.send(Request::CancelRun(id));
            changed = true;
        }
        if self.visible
            && self.view == View::Resources
            && self.detail.is_none()
            && self.monitor.tick()
        {
            self.content = productivity::load_resources(&self.monitor);
            self.selected = self.selected.min(self.row_count().saturating_sub(1));
            changed = true;
        }
        if let Some(address) = self.copy_address.take() {
            self.notice = crate::native::set_clipboard_text(window, &address).map_or_else(
                |error| format!("Error al copiar: {error}"),
                |()| format!("Copiado: {address}"),
            );
            changed = true;
        }
        if std::mem::take(&mut self.choose_accent) && self.visible {
            let initial = self
                .appearance
                .accent
                .unwrap_or(self.appearance.theme.palette().accent);
            match crate::native::choose_color(window, initial) {
                Ok(Some(color)) => {
                    self.appearance.accent = Some(color);
                    self.save_appearance("Acento personalizado");
                }
                Ok(None) => (),
                Err(error) => self.notice = error.to_string(),
            }
            changed = true;
        }
        let reply =
            self.worker
                .as_ref()
                .and_then(|(generation, receiver)| match receiver.try_recv() {
                    Ok(result) => Some((*generation, result)),
                    Err(TryRecvError::Disconnected) => Some((
                        *generation,
                        Err(io::Error::other("Se interrumpió la consulta.")),
                    )),
                    Err(TryRecvError::Empty) => None,
                });
        if let Some((generation, result)) = reply {
            self.worker = None;
            if generation == self.generation && self.visible {
                changed = true;
                match result {
                    Ok(Reply::Content(content)) => {
                        self.content = content;
                        self.filter_rows();
                    }
                    Ok(Reply::Detail(detail)) => {
                        self.detail = Some(detail);
                        self.selected = 0;
                    }
                    Ok(Reply::TaskPlan(content, launch)) => {
                        self.detail = Some(content);
                        self.review = Some(launch);
                        self.selected = 0;
                    }
                    Ok(Reply::Open(url)) => {
                        if let Err(error) = crate::native::open_url(window, &url) {
                            self.notice = error.to_string();
                        }
                    }
                    Ok(Reply::ConfirmPortStop(target)) => {
                        let mut message = format!(
                            "¿Intentar la detención controlada de {} (PID {})?\n\nDirección: {} {}",
                            target.name,
                            target.pid,
                            target.protocol.name(),
                            target.local
                        );
                        if let Some(path) = &target.path {
                            message.push_str(&format!("\nEjecutable: {}", path.display()));
                        }
                        if let Some(owner) = &target.owner {
                            message.push_str(&format!("\nPropietario: {owner}"));
                        }
                        message.push_str(&format!("\nIdentidad: {}", target.creation_id));
                        if crate::native::confirm_action(
                            window,
                            "Detener proceso del puerto",
                            &message,
                        ) {
                            self.send(Request::ApplyPortStop(
                                target,
                                process_control::StopMode::Graceful,
                            ));
                        }
                    }
                    Ok(Reply::PortStopResult(target, report)) => {
                        if report.status == process_control::StopStatus::StillRunning
                            && report.force_available
                        {
                            let prompt = format!(
                                "{}\n\nADVERTENCIA: La terminación forzada cierra el proceso inmediatamente y puede provocar pérdida de datos no guardados.\n\n¿Forzar el cierre de {} (PID {})?",
                                report.message, target.name, target.pid
                            );
                            if crate::native::confirm_action(
                                window,
                                "Terminación forzada (segunda opción)",
                                &prompt,
                            ) {
                                self.send(Request::ApplyPortStop(
                                    target,
                                    process_control::StopMode::Force,
                                ));
                            } else {
                                self.notice = report.message;
                            }
                        } else {
                            self.notice = report.message;
                            self.refresh();
                        }
                    }
                    Ok(Reply::Confirm(container, action)) => {
                        if crate::native::confirm_action(
                            window,
                            "Docker local",
                            &format!(
                                "¿{} el contenedor {}?\n\nMotor: {}",
                                action.label(),
                                container.name,
                                container.endpoint()
                            ),
                        ) {
                            self.send(Request::Apply(container, action));
                        }
                    }
                    Ok(Reply::Applied) => {
                        self.notice = "Acción completada.".into();
                        self.refresh();
                    }
                    Ok(Reply::ConfirmCompose(compose, action)) => {
                        if crate::native::confirm_action(
                            window,
                            "Docker Compose",
                            &compose.prompt(action),
                        ) {
                            self.send(Request::ApplyCompose(compose, action));
                        }
                    }
                    Ok(Reply::CancelRequested) => {
                        self.notice = "Cancelación solicitada.".into();
                        self.refresh();
                    }
                    Err(error) => self.notice = error.to_string(),
                }
            }
        }
        if self.reload && self.worker.is_none() {
            self.reload = false;
            if self.view == View::Usage {
                self.send(Request::Usage(self.usage_period.clone()));
            } else {
                self.send(Request::Load(
                    self.view,
                    self.directory.clone(),
                    self.system,
                ));
            }
            changed = true;
        }
        changed
    }

    fn current(&self) -> &Content {
        self.detail.as_ref().unwrap_or(&self.content)
    }

    fn buttons(&self) -> Vec<(&'static str, Action)> {
        if self.workspace_name.is_some() {
            return vec![
                ("Cancelar", Action::Back),
                ("Guardar", Action::SaveWorkspace),
            ];
        }
        if self.detail.is_some() {
            if self.review.is_some() {
                return vec![
                    ("Volver", Action::Back),
                    (
                        if self.draft.is_some() {
                            "Ejecutar"
                        } else {
                            "Abrir ejecución"
                        },
                        Action::Launch,
                    ),
                ];
            }
            if self.draft.is_some() {
                return vec![("Volver", Action::Back), ("Revisar", Action::ReviewCommand)];
            }
            return vec![("Volver", Action::Back)];
        }
        if self.busy() {
            return if self.view == View::Workspaces {
                vec![
                    ("Abrir carpeta", Action::OpenFolder),
                    ("Guardar como", Action::NameWorkspace),
                ]
            } else {
                Vec::new()
            };
        }
        if self.view == View::Resources {
            return vec![
                (
                    if self.monitor.paused {
                        "Reanudar"
                    } else {
                        "Pausar"
                    },
                    Action::PauseMonitor,
                ),
                (
                    if self.monitor.memory_first {
                        "Ordenar por CPU"
                    } else {
                        "Ordenar por RAM"
                    },
                    Action::SortMonitor,
                ),
                (
                    match self.monitor.interval().as_secs() {
                        1 => "Cada 1 s",
                        5 => "Cada 5 s",
                        _ => "Cada 2 s",
                    },
                    Action::IntervalMonitor,
                ),
                (
                    match self.monitor.capacity() {
                        60 => "60 muestras",
                        120 => "120 muestras",
                        _ => "30 muestras",
                    },
                    Action::CapacityMonitor,
                ),
                ("Historial", Action::HistoryMonitor),
            ];
        }
        if self.view == View::Workspaces {
            let mut buttons = vec![
                ("Abrir carpeta", Action::OpenFolder),
                ("Guardar como", Action::NameWorkspace),
                ("Actualizar", Action::Refresh),
            ];
            if matches!(self.selected_row(), Some(Item::Workspace(_))) {
                buttons.push(("Abrir workspace", Action::OpenWorkspace));
            }
            return buttons;
        }
        let mut buttons = if self.view == View::Appearance {
            Vec::new()
        } else {
            vec![("Actualizar", Action::Refresh)]
        };
        if self.view == View::Git {
            buttons.push(("Abrir consola Git", Action::GitConsole));
        }
        if self.view == View::Http {
            buttons.push(("Abrir cliente HTTP", Action::HttpConsole));
        }
        if self.view == View::Health {
            buttons.push(("Abrir monitor de salud", Action::HealthConsole));
        }
        if self.view == View::Logs {
            buttons.push(("Abrir centro de registros", Action::LogsConsole));
        }
        if self.view == View::Usage {
            buttons.push(("Cambiar periodo", Action::UsagePeriod));
        }
        if self.view == View::Ports {
            buttons.push((
                if self.system {
                    "Ver proyecto"
                } else {
                    "Ver sistema"
                },
                Action::Scope,
            ));
        }
        match self.selected_row() {
            Some(Item::Task(..)) => buttons.push(("Ver plan", Action::TaskPlan)),
            Some(Item::Run { active, .. }) => {
                buttons.push(("Ver ejecución", Action::RunInfo));
                if *active {
                    buttons.push(("Cancelar tarea", Action::CancelRun));
                }
            }
            Some(Item::Command(..)) => buttons.push(("Preparar", Action::PrepareCommand)),
            Some(Item::Port { address, pid, .. }) => {
                buttons.push(("Inspeccionar", Action::InspectPort));
                buttons.push(("Copiar dirección", Action::CopyPort));
                if port_context::local_http_url(*address).is_some() {
                    buttons.push(("Abrir HTTP", Action::OpenPort));
                }
                if pid.is_some() {
                    buttons.push(("Detener", Action::StopPort));
                }
            }
            Some(Item::Container { state, .. }) => {
                use docker::Action::*;
                buttons.extend([
                    ("Logs", Action::Logs(None)),
                    ("stderr", Action::Logs(Some(docker::Stream::Stderr))),
                ]);
                match state.as_str() {
                    "created" | "exited" => buttons.push(("Iniciar", Action::Docker(Start))),
                    "paused" => buttons.push(("Reanudar", Action::Docker(Resume))),
                    "running" => buttons.extend([
                        ("Métricas", Action::Stats),
                        ("Terminal", Action::DockerTerminal),
                        ("Detener", Action::Docker(Stop)),
                        ("Pausar", Action::Docker(Pause)),
                        ("Reiniciar", Action::Docker(Restart)),
                    ]),
                    _ => (),
                }
            }
            Some(Item::Compose(_)) => buttons.extend([
                ("Ver servicios", Action::Compose(None)),
                ("Levantar", Action::Compose(Some(docker::ComposeAction::Up))),
                (
                    "Reiniciar",
                    Action::Compose(Some(docker::ComposeAction::Restart)),
                ),
                ("Bajar", Action::Compose(Some(docker::ComposeAction::Down))),
            ]),
            Some(Item::Change {
                staged, worktree, ..
            }) => {
                if *worktree {
                    buttons.push(("Diff trabajo", Action::Diff(false)));
                }
                if *staged {
                    buttons.push(("Diff preparado", Action::Diff(true)));
                }
            }
            Some(Item::Theme(_)) => {
                buttons.push(("Aplicar tema", Action::Theme));
                buttons.push(("Acento propio", Action::Accent));
                if self.appearance.accent.is_some() {
                    buttons.push(("Restaurar acento", Action::ResetAccent));
                }
            }
            _ => (),
        }
        buttons
    }

    fn selected_row(&self) -> Option<&Item> {
        self.row(self.selected).map(|row| &row.item)
    }

    fn row(&self, index: usize) -> Option<&crate::tool_data::Row> {
        let index = match &self.filtered_rows {
            Some(indices) if self.detail.is_none() => *indices.get(index)?,
            _ => index,
        };
        self.current().rows.get(index)
    }

    fn row_count(&self) -> usize {
        self.filtered_rows
            .as_ref()
            .filter(|_| self.detail.is_none())
            .map_or(self.current().rows.len(), Vec::len)
    }

    fn filter_rows(&mut self) {
        self.filtered_rows = None;
        if self.search_view() && !self.query.trim().is_empty() {
            let query = self.query.to_lowercase();
            self.filtered_rows = Some(
                self.content
                    .rows
                    .iter()
                    .enumerate()
                    .filter(|(_, row)| match &row.item {
                        Item::Command(_, entry) => entry.matches(&query),
                        _ => matches_port(row, &query),
                    })
                    .map(|(index, _)| index)
                    .collect(),
            );
        }
        self.selected = self.selected.min(self.row_count().saturating_sub(1));
    }

    fn search_view(&self) -> bool {
        matches!(self.view, View::Ports | View::Commands)
    }

    pub fn take_launch(&mut self) -> Option<Launch> {
        self.launch.take()
    }

    pub fn launch_error(&mut self, error: String) {
        self.notice = error;
    }

    fn confirm_launch(&mut self, window: &Window) {
        let Some(review) = &self.review else {
            return;
        };
        if self.draft.is_none()
            || crate::native::confirm_action(
                window,
                "Ejecutar comando",
                &format!(
                    "¿Ejecutar mmaeterm con estos argumentos?\n\n{}\n\nCarpeta: {}",
                    review
                        .args
                        .iter()
                        .map(|arg| format!("{arg:?}"))
                        .collect::<Vec<_>>()
                        .join(" "),
                    review.directory.display(),
                ),
            )
        {
            self.launch = self.review.take();
        }
    }

    fn save_appearance(&mut self, success: &str) {
        self.notice = self.appearance.save().map_or_else(
            |error| format!("No se pudo guardar: {error}"),
            |()| success.to_owned(),
        );
    }

    fn act(&mut self, action: Action) {
        match action {
            Action::Tab(view) => {
                if self.view != view {
                    self.query.clear();
                }
                self.view = view;
                self.searching = false;
                self.notice.clear();
                self.refresh();
            }
            Action::Refresh | Action::Scope => {
                if matches!(action, Action::Scope) {
                    self.system = !self.system;
                }
                self.notice.clear();
                self.refresh();
            }
            Action::Select(index) => self.selected = index.min(self.row_count().saturating_sub(1)),
            Action::CopyPort => {
                if let Some(Item::Port { address, .. }) = self.selected_row() {
                    self.copy_address = Some(port_context::address_to_copy(*address));
                }
            }
            Action::Back => {
                if self.workspace_name.take().is_some() {
                    self.notice.clear();
                    return;
                }
                let reviewed = self.review.take().is_some();
                if reviewed && let Some(draft) = &self.draft {
                    self.detail = Some(command_help(&draft.entry));
                    self.selected = 0;
                } else if self.detail.take().is_some() {
                    self.draft = None;
                    self.selected = 0;
                } else {
                    self.toggle();
                }
            }
            Action::OpenFolder => self.workspace_action = Some(WorkspaceAction::Folder),
            Action::OpenWorkspace => {
                if let Some(Item::Workspace(name)) = self.selected_row() {
                    self.workspace_action = Some(WorkspaceAction::Open(name.clone()));
                }
            }
            Action::NameWorkspace => self.name_workspace(),
            Action::SaveWorkspace => {
                if let Some(name) = self.workspace_name.as_ref() {
                    self.workspace_action = Some(WorkspaceAction::Save(name.clone()));
                }
            }
            Action::PrepareCommand => {
                let selected = match self.selected_row() {
                    Some(Item::Command(root, entry)) => Some((root.clone(), entry.clone())),
                    _ => None,
                };
                if let Some((root, entry)) = selected {
                    self.detail = Some(command_help(&entry));
                    let input = commands::Input::new(entry.args.clone());
                    self.draft = Some(Draft { root, entry, input });
                    self.selected = 0;
                }
            }
            Action::ReviewCommand => self.review_command(),
            Action::Launch => self.launch_requested = true,
            Action::CancelRun => {
                if let Some(Item::Run {
                    id,
                    target,
                    active: true,
                }) = self.selected_row()
                {
                    self.cancel_run = Some((id.clone(), target.clone()));
                }
            }
            Action::PauseMonitor => {
                self.monitor.paused = !self.monitor.paused;
                self.monitor.refresh();
                self.content = productivity::load_resources(&self.monitor);
            }
            Action::SortMonitor => {
                self.monitor.change_order();
                self.content = productivity::load_resources(&self.monitor);
                self.selected = 0;
            }
            Action::IntervalMonitor => {
                let next = match self.monitor.interval().as_secs() {
                    1 => 2,
                    2 => 5,
                    _ => 1,
                };
                self.monitor
                    .configure(Duration::from_secs(next), self.monitor.capacity());
                self.content = productivity::load_resources(&self.monitor);
            }
            Action::CapacityMonitor => {
                let next = match self.monitor.capacity() {
                    30 => 60,
                    60 => 120,
                    _ => 30,
                };
                self.monitor.configure(self.monitor.interval(), next);
                self.content = productivity::load_resources(&self.monitor);
            }
            Action::HistoryMonitor => {
                self.detail = Some(productivity::resource_history(&self.monitor));
                self.selected = 0;
            }
            Action::Accent => self.choose_accent = true,
            Action::ResetAccent => {
                self.appearance.accent = None;
                self.save_appearance("Acento del tema restaurado");
            }
            Action::DockerTerminal => {
                if let Some(Item::Container { id, state }) = self.selected_row()
                    && state == "running"
                {
                    self.launch = Some(Launch {
                        title: format!("Docker {}", &id[..id.len().min(12)]),
                        args: vec!["docker".into(), "exec".into(), id.clone()],
                        directory: self.directory.clone(),
                    });
                }
            }
            Action::GitConsole
            | Action::HttpConsole
            | Action::HealthConsole
            | Action::LogsConsole => {
                let (title, tab) = match action {
                    Action::GitConsole => ("Git", "git"),
                    Action::HttpConsole => ("HTTP", "http"),
                    Action::HealthConsole => ("Salud", "health"),
                    _ => ("Registros", "logs"),
                };
                self.launch = Some(Launch {
                    title: title.into(),
                    args: vec!["ui".into(), tab.into()],
                    directory: self.directory.clone(),
                });
            }
            Action::UsagePeriod => {
                self.usage_period = self.usage_period.next();
                self.notice.clear();
                self.refresh();
            }
            _ => {
                self.notice.clear();
                let request = match (action, self.selected_row()) {
                    (Action::TaskPlan, Some(Item::Task(root, target))) => {
                        Request::TaskPlan(root.clone(), target.clone())
                    }
                    (Action::RunInfo, Some(Item::Run { id, .. })) => Request::RunInfo(id.clone()),
                    (
                        Action::InspectPort,
                        Some(Item::Port {
                            protocol,
                            address,
                            pid,
                            ..
                        }),
                    ) => Request::InspectPort(*protocol, address.port(), *pid),
                    (
                        Action::StopPort,
                        Some(Item::Port {
                            protocol,
                            address,
                            pid,
                            ..
                        }),
                    ) => Request::ResolvePortStop(*protocol, address.port(), *pid),
                    (Action::OpenPort, Some(Item::Port { address, pid, .. })) => {
                        Request::Port(*address, *pid)
                    }
                    (Action::Logs(stream), Some(Item::Container { id, .. })) => {
                        Request::Logs(id.clone(), stream)
                    }
                    (Action::Stats, Some(Item::Container { id, .. })) => Request::Stats(id.clone()),
                    (Action::Compose(action), Some(Item::Compose(file))) => {
                        Request::Compose(file.clone(), action)
                    }
                    (Action::Docker(action), Some(Item::Container { id, .. })) => {
                        Request::Resolve(id.clone(), action)
                    }
                    (
                        Action::Diff(staged),
                        Some(Item::Change {
                            directory, path, ..
                        }),
                    ) => Request::Diff(directory.clone(), path.clone(), staged),
                    (Action::Theme, Some(Item::Theme(theme))) => {
                        self.appearance = Appearance {
                            theme: *theme,
                            accent: None,
                        };
                        self.save_appearance(&format!(
                            "{} aplicado",
                            self.appearance.theme.label()
                        ));
                        return;
                    }
                    _ => return,
                };
                self.send(request);
            }
        }
    }

    fn review_command(&mut self) {
        let Some(draft) = &self.draft else {
            return;
        };
        match commands::command_args(&draft.input.text) {
            Ok(args) if args.first().is_some_and(|arg| !arg.is_empty()) => {
                let args: Vec<_> = args
                    .into_iter()
                    .map(|arg| arg.to_string_lossy().into_owned())
                    .collect();
                let rows = args
                    .iter()
                    .enumerate()
                    .map(|(index, arg)| {
                        crate::tool_data::Row::text(
                            format!("{arg:?}"),
                            format!("Argumento {}", index + 1),
                        )
                    })
                    .collect();
                self.detail = Some(Content {
                    heading: "Revisar comando".into(),
                    context: draft.root.display().to_string(),
                    rows,
                });
                self.review = Some(Launch {
                    title: format!(
                        "Comando {}",
                        args[0]
                            .chars()
                            .filter(|ch| !ch.is_control())
                            .take(12)
                            .collect::<String>()
                    ),
                    args,
                    directory: draft.root.clone(),
                });
                self.notice.clear();
                self.selected = 0;
            }
            Ok(_) => self.notice = "Escribe un comando de MMaeTerm.".into(),
            Err(error) => self.notice = error.to_string(),
        }
    }

    pub fn key(&mut self, input: Input) -> bool {
        if let Some(name) = &mut self.workspace_name {
            match input {
                Input::Text('\r') => self.act(Action::SaveWorkspace),
                Input::Text('\x1b') => self.act(Action::Back),
                Input::Text('\x08' | '\x7f') => {
                    name.pop();
                    self.notice.clear();
                }
                Input::Text(ch) if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') => {
                    if name.len() < 48 {
                        name.push(ch);
                        self.notice.clear();
                    }
                }
                _ => return false,
            }
            return true;
        }
        if self.review.is_none()
            && let Some(draft) = &mut self.draft
        {
            let movement = match input {
                Input::Arrow(b'D') => Some(0x25),
                Input::Arrow(b'C') => Some(0x27),
                Input::Arrow(b'H') => Some(0x24),
                Input::Arrow(b'F') => Some(0x23),
                Input::Vt(b"\x1b[3~") => Some(0x2e),
                Input::Text('\x08' | '\x7f') => Some(0x08),
                _ => None,
            };
            if let Some(key) = movement {
                return draft.input.key(key, None);
            }
            if let Input::Text(ch) = input
                && !ch.is_control()
            {
                self.notice.clear();
                return draft.input.key(0, Some(ch));
            }
        }
        if self.search_view() && self.searching {
            match input {
                Input::Text('\r' | '\x1b') => self.searching = false,
                Input::Text('\x08' | '\x7f') => {
                    self.query.pop();
                }
                Input::Text(ch) if !ch.is_control() && self.query.chars().count() < 96 => {
                    self.query.push(ch)
                }
                Input::Arrow(b'A') => {
                    self.act(Action::Select(self.selected.saturating_sub(1)));
                    return true;
                }
                Input::Arrow(b'B') => {
                    self.act(Action::Select(self.selected.saturating_add(1)));
                    return true;
                }
                _ => return false,
            }
            self.notice.clear();
            self.filter_rows();
            return true;
        }
        let action = match input {
            Input::Text('\x1b') => Action::Back,
            Input::Text('r')
                if !self.busy() && self.detail.is_none() && self.view != View::Appearance =>
            {
                Action::Refresh
            }
            Input::Text('s')
                if !self.busy() && self.detail.is_none() && self.view == View::Ports =>
            {
                Action::Scope
            }
            Input::Text('a') if self.view == View::Appearance => Action::Accent,
            Input::Text('f') if self.view == View::Workspaces => Action::OpenFolder,
            Input::Text('/') if self.search_view() && self.detail.is_none() => {
                self.searching = true;
                return true;
            }
            Input::Text('c') | Input::Copy if self.view == View::Ports && !self.busy() => {
                Action::CopyPort
            }
            Input::Text('s') if self.review.is_some() => Action::Launch,
            Input::Text('g') if self.view == View::Git && self.detail.is_none() && !self.busy() => {
                Action::GitConsole
            }
            Input::Text(key @ ('l' | 'b' | 'm' | 't' | 'u' | 'e' | 'd' | 'p' | 's'))
                if self.view == View::Docker && self.detail.is_none() =>
            {
                let action =
                    self.buttons()
                        .into_iter()
                        .find_map(|(_, action)| match (key, action) {
                            ('l', Action::Logs(None))
                            | ('b', Action::Logs(Some(_)))
                            | ('m', Action::Stats)
                            | ('t', Action::DockerTerminal)
                            | ('u', Action::Compose(Some(docker::ComposeAction::Up)))
                            | (
                                'e',
                                Action::Compose(Some(docker::ComposeAction::Restart))
                                | Action::Docker(docker::Action::Restart),
                            )
                            | (
                                'd',
                                Action::Compose(Some(docker::ComposeAction::Down))
                                | Action::Docker(docker::Action::Stop),
                            )
                            | ('p', Action::Docker(docker::Action::Pause))
                            | (
                                's',
                                Action::Docker(docker::Action::Start | docker::Action::Resume),
                            ) => Some(action),
                            _ => None,
                        });
                let Some(action) = action else {
                    return false;
                };
                action
            }
            Input::Text('\r') if self.review.is_some() => return false,
            Input::Text('\r') if self.draft.is_some() => Action::ReviewCommand,
            Input::Text('\r') => match self.buttons().into_iter().find(|(_, action)| {
                matches!(
                    action,
                    Action::OpenPort
                        | Action::Logs(None)
                        | Action::Compose(None)
                        | Action::Diff(_)
                        | Action::Theme
                        | Action::TaskPlan
                        | Action::RunInfo
                        | Action::PrepareCommand
                        | Action::ReviewCommand
                        | Action::OpenWorkspace
                        | Action::Back
                )
            }) {
                Some((_, action)) => action,
                None => return false,
            },
            Input::Text(ch @ '1'..='9') => Action::Tab(View::ALL[(ch as usize) - ('1' as usize)]),
            Input::Text('0') => Action::Tab(View::Usage),
            Input::Text('h')
                if self.view == View::Http && self.detail.is_none() && !self.busy() =>
            {
                Action::HttpConsole
            }
            Input::Text('h')
                if self.view == View::Health && self.detail.is_none() && !self.busy() =>
            {
                Action::HealthConsole
            }
            Input::Text('p') if self.view == View::Usage && !self.busy() => Action::UsagePeriod,
            Input::Arrow(b'A') => Action::Select(self.selected.saturating_sub(1)),
            Input::Arrow(b'B') => Action::Select(self.selected + 1),
            _ => return false,
        };
        self.act(action);
        true
    }

    pub fn wheel(&mut self, wheel: f32) {
        let delta = if wheel > 0.0 { -3 } else { 3 };
        self.act(Action::Select(self.selected.saturating_add_signed(delta)));
    }

    pub fn click(&mut self, area: Bounds, x: usize, y: usize) {
        self.focused = true;
        let layout = self.layout(area);
        if self.draft.is_none()
            && self.workspace_name.is_none()
            && let Some(search) = layout.search
            && search.contains(x, y)
        {
            if x >= search.x + search.width.saturating_sub(31) && !self.query.is_empty() {
                self.query.clear();
                self.filter_rows();
            }
            self.searching = true;
            self.notice.clear();
            return;
        }
        self.searching = false;
        if let Some((_, _, action)) = layout
            .controls
            .iter()
            .find(|(bounds, _, _)| bounds.contains(x, y))
        {
            self.act(*action);
        } else if layout.rows.contains(x, y) {
            let index = layout.first + (y - layout.rows.y) / layout.row_height;
            if index < self.row_count() {
                self.act(Action::Select(index));
            }
        }
    }

    fn layout(&self, area: Bounds) -> Layout {
        let width = area.width.saturating_sub(2 * MARGIN);
        let x = area.x + MARGIN;
        let mut controls = Vec::new();
        if width >= 220 && area.height >= 140 {
            let tabs = View::ALL.map(|view| {
                let label = match (view, width >= 360) {
                    (View::Appearance, _) => "Temas",
                    (View::Ports, false) => "Red",
                    (View::Environment, false) => "Env",
                    (View::Docker, false) => "Dock",
                    (View::Workspaces, false) => "Espacios",
                    _ => view.name(),
                };
                (view, label, label.chars().count() + 2)
            });
            for (line, group) in tabs.chunks(tabs.len().div_ceil(2)).enumerate() {
                let total: usize = group.iter().map(|(_, _, weight)| *weight).sum();
                let mut left = x;
                for &(view, label, weight) in group {
                    let tab_width = width * weight / total;
                    controls.push((
                        Bounds {
                            x: left,
                            y: area.y + 16 + line * (BUTTON + 6),
                            width: tab_width.saturating_sub(3),
                            height: BUTTON,
                        },
                        label,
                        Action::Tab(view),
                    ));
                    left += tab_width;
                }
            }
        }
        let buttons = self.buttons();
        let columns = (width / 173).clamp(1, 3);
        let button_width = width / columns;
        let editing_command = self.draft.is_some() && self.review.is_none();
        let search = ((self.search_view() && self.detail.is_none()
            || editing_command
            || self.workspace_name.is_some())
            && area.width >= 248
            && area.height >= 267)
            .then_some(Bounds {
                x,
                y: area.y + 148,
                width,
                height: BUTTON,
            });
        let graphs = (self.view == View::Resources && self.detail.is_none() && area.height >= 330)
            .then_some(Bounds {
                x,
                y: area.y + 147,
                width,
                height: 76,
            });
        let toolbar = area.y
            + 152
            + search.map_or(0, |_| BUTTON + 8)
            + graphs.map_or(0, |area| area.height + 4);
        for (index, (label, action)) in buttons.iter().enumerate() {
            controls.push((
                Bounds {
                    x: x + (index % columns) * button_width,
                    y: toolbar + (index / columns) * (BUTTON + 6),
                    width: button_width.saturating_sub(6),
                    height: BUTTON,
                },
                *label,
                *action,
            ));
        }
        let row_height = if self
            .detail
            .as_ref()
            .is_some_and(|detail| detail.rows.iter().all(|row| row.summary.is_empty()))
        {
            DETAIL_ROW
        } else {
            ROW
        };
        let y = toolbar + buttons.len().div_ceil(columns) * (BUTTON + 6) + 6;
        let height = (area.y + area.height).saturating_sub(y + 36);
        controls.retain(|(bounds, _, _)| {
            area.width >= 248
                && area.height >= 148
                && bounds.y + bounds.height < area.y + area.height.saturating_sub(28)
        });
        let shown = (height / row_height).max(1);
        Layout {
            controls,
            search,
            graphs,
            row_height,
            first: self.selected.saturating_add(1).saturating_sub(shown),
            rows: Bounds {
                x,
                y,
                width,
                height: (height / row_height) * row_height,
            },
        }
    }

    pub fn paint(&self, renderer: &mut Renderer, surface: &mut Surface, area: Bounds) {
        let palette = renderer.palette;
        if let Some(bottom) = palette.gradient {
            for offset in 0..area.height {
                surface.rect(
                    area.x,
                    area.y + offset,
                    area.width,
                    1,
                    mix(palette.surface, bottom, offset, area.height.max(1)),
                );
            }
        } else {
            fill(surface, area, palette.surface);
        }
        surface.rect(
            area.x,
            area.y,
            if self.focused { 2 } else { 1 },
            area.height,
            if self.focused {
                palette.accent
            } else {
                palette.border
            },
        );
        let layout = self.layout(area);
        let panel = self.current();
        if area.width < 248 || area.height < 148 {
            label(
                renderer,
                surface,
                area,
                area.y + 15,
                "Amplía la ventana · Esc para volver",
                palette.text,
            );
            return;
        }
        for &(bounds, text, action) in &layout.controls {
            let active = matches!(action, Action::Tab(view) if view == self.view);
            fill(
                surface,
                bounds,
                if active {
                    palette.selection
                } else {
                    palette.raised
                },
            );
            if active {
                surface.rect(
                    bounds.x,
                    bounds.y + bounds.height - 2,
                    bounds.width,
                    2,
                    palette.accent,
                );
            }
            label_inside(
                renderer,
                surface,
                bounds,
                6,
                text,
                if active { palette.accent } else { palette.text },
            );
        }
        let heading = if self.workspace_name.is_some() {
            "Guardar workspace nuevo"
        } else if self.busy() {
            "Consultando…"
        } else if panel.heading.is_empty() {
            self.view.name()
        } else {
            &panel.heading
        };
        let context = if self.workspace_name.is_some() {
            "Usa letras, números, guiones o _"
        } else {
            &panel.context
        };
        label(
            renderer,
            surface,
            area,
            area.y + 97,
            heading,
            palette.accent,
        );
        label(
            renderer,
            surface,
            area,
            area.y + 121,
            context,
            palette.muted,
        );
        if let Some(search) = layout.search {
            self.paint_search(renderer, surface, search, palette);
        }
        if let Some(graphs) = layout.graphs {
            self.paint_graphs(renderer, surface, graphs, palette);
        }
        let count = self.row_count();
        if count == 0 && !self.busy() && !panel.heading.is_empty() && layout.rows.height > 0 {
            label_inside(
                renderer,
                surface,
                layout.rows,
                8,
                if self.filtered_rows.is_some() {
                    "Sin coincidencias. Limpia la búsqueda para volver."
                } else {
                    "Sin resultados"
                },
                palette.muted,
            );
        }
        for offset in 0..layout.rows.height / layout.row_height {
            let index = layout.first + offset;
            let Some(row) = self.row(index) else {
                break;
            };
            let bounds = Bounds {
                y: layout.rows.y + offset * layout.row_height,
                height: layout.row_height - 2,
                ..layout.rows
            };
            let selected = index == self.selected;
            fill(
                surface,
                bounds,
                if selected {
                    palette.selection
                } else {
                    palette.background
                },
            );
            if selected {
                surface.rect(bounds.x, bounds.y, 2, bounds.height, palette.accent);
            }
            draw_row(renderer, surface, bounds, row, self.appearance, palette);
        }
        let footer = if self.workspace_name.is_some() && !self.notice.is_empty() {
            self.notice.clone()
        } else if self.workspace_name.is_some() {
            "Enter guardar · Esc cancelar".into()
        } else if self.review.is_some() {
            "s continuar · Esc volver".into()
        } else if self.draft.is_some() {
            "Enter revisar · Esc cancelar".into()
        } else if self.searching && self.focused {
            "Escribe para buscar · Enter / Esc termina".into()
        } else if self.notice.is_empty() {
            format!(
                "{} / {} · 1–9 pestañas · Esc volver",
                self.selected.min(count.saturating_sub(1)) + usize::from(count != 0),
                count
            )
        } else {
            self.notice.clone()
        };
        label(
            renderer,
            surface,
            area,
            area.y + area.height - 28,
            &footer,
            palette.muted,
        );
    }

    fn paint_search(
        &self,
        renderer: &mut Renderer,
        surface: &mut Surface,
        area: Bounds,
        palette: Palette,
    ) {
        let editing = (self.searching || self.draft.is_some() || self.workspace_name.is_some())
            && self.focused;
        fill(surface, area, palette.background);
        surface.rect(
            area.x,
            area.y + area.height - 2,
            area.width,
            2,
            if editing {
                palette.accent
            } else {
                palette.border
            },
        );
        let text = if let Some(name) = &self.workspace_name {
            if name.is_empty() {
                "Nombre del workspace  │".into()
            } else {
                format!("{name}│")
            }
        } else if let Some(draft) = &self.draft {
            format!(
                "mmaeterm {}",
                draft.input.display(area.width.saturating_sub(112) / 10)
            )
        } else if editing {
            let tail = self
                .query
                .chars()
                .rev()
                .take(area.width.saturating_sub(50) / 10)
                .collect::<Vec<_>>();
            format!("{}│", tail.into_iter().rev().collect::<String>())
        } else if self.query.is_empty() {
            if self.view == View::Ports {
                "Buscar puerto, nombre o proceso  /".into()
            } else {
                "Buscar comando o categoría  /".into()
            }
        } else {
            self.query.clone()
        };
        let show_clear =
            self.draft.is_none() && self.workspace_name.is_none() && !self.query.is_empty();
        let width = if !show_clear {
            area.width
        } else {
            area.width.saturating_sub(31)
        };
        label_inside(
            renderer,
            surface,
            Bounds { width, ..area },
            5,
            &text,
            if editing || !self.query.is_empty() {
                palette.text
            } else {
                palette.muted
            },
        );
        if show_clear {
            let clear = Bounds {
                x: area.x + area.width.saturating_sub(31),
                width: 31,
                ..area
            };
            fill(surface, clear, palette.raised);
            label_inside(renderer, surface, clear, 5, "×", palette.text);
        }
    }

    fn paint_graphs(
        &self,
        renderer: &mut Renderer,
        surface: &mut Surface,
        area: Bounds,
        palette: Palette,
    ) {
        const GAP: usize = 7;
        let width = area.width.saturating_sub(GAP) / 2;
        if width < 60 {
            return;
        }
        let samples = self.monitor.samples().collect::<Vec<_>>();
        let capacity = width.saturating_sub(20) / 4;
        let visible = &samples[samples.len().saturating_sub(capacity)..];
        for (index, title) in ["CPU", "RAM"].into_iter().enumerate() {
            let tile = Bounds {
                x: area.x + index * (width + GAP),
                width,
                ..area
            };
            fill(surface, tile, palette.raised);
            let metric =
                |sample: &(Option<f64>, Option<f64>)| if index == 0 { sample.0 } else { sample.1 };
            let value = mmaeterm_core::processes::percent(visible.last().and_then(metric));
            label_inside(
                renderer,
                surface,
                tile,
                5,
                &format!("{title} {value}"),
                palette.text,
            );
            let floor = tile.y + tile.height - 9;
            surface.rect(
                tile.x + 9,
                floor,
                width.saturating_sub(18),
                1,
                palette.border,
            );
            for (offset, sample) in visible.iter().enumerate() {
                if let Some(value) = metric(sample) {
                    let bar = (value.clamp(0.0, 100.0) * 0.38).round().max(1.0) as usize;
                    surface.rect(tile.x + 9 + offset * 4, floor - bar, 3, bar, palette.accent);
                }
            }
        }
    }
}

struct Layout {
    controls: Vec<(Bounds, &'static str, Action)>,
    search: Option<Bounds>,
    graphs: Option<Bounds>,
    rows: Bounds,
    row_height: usize,
    first: usize,
}

fn command_help(entry: &commands::Entry) -> Content {
    Content {
        heading: "Preparar comando".into(),
        context: entry.description.into(),
        rows: vec![crate::tool_data::Row::text(
            entry.options,
            "Opciones disponibles",
        )],
    }
}

fn matches_port(row: &crate::tool_data::Row, query: &str) -> bool {
    let Item::Port {
        address, origin, ..
    } = &row.item
    else {
        return false;
    };
    if let Ok(port) = query.trim().parse::<u16>() {
        return address.port() == port;
    }
    let text = format!("{} {} {origin}", row.title, row.summary).to_lowercase();
    query.split_whitespace().all(|term| text.contains(term))
}

fn draw_row(
    renderer: &mut Renderer,
    surface: &mut Surface,
    bounds: Bounds,
    row: &crate::tool_data::Row,
    appearance: Appearance,
    palette: Palette,
) {
    let mut text = bounds;
    if let Item::Port { origin, .. } = row.item {
        let width = origin.chars().count() * 10 + 18;
        if bounds.width >= width + 85 {
            let tag = Bounds {
                x: bounds.x + bounds.width - width - 6,
                y: bounds.y + 4,
                width,
                height: 21,
            };
            fill(surface, tag, palette.raised);
            label_inside(
                renderer,
                surface,
                tag,
                0,
                origin,
                if origin == "Docker" {
                    palette.accent
                } else {
                    palette.text
                },
            );
            text.width -= width + 11;
        }
    }
    if let Item::Theme(theme) = row.item {
        let active = theme == appearance.theme;
        let preview = if active { palette } else { theme.palette() };
        let swatches = [
            preview.background,
            preview.surface,
            preview.selection,
            preview.accent,
        ];
        if text.width >= 250 {
            text.width -= 72;
            for (i, color) in swatches.into_iter().enumerate() {
                surface.rect(
                    bounds.x + bounds.width - 67 + i * 14,
                    bounds.y + 12,
                    12,
                    20,
                    color,
                );
            }
        }
        let title = if active {
            format!("{} · Activo", row.title)
        } else {
            row.title.clone()
        };
        label_inside(renderer, surface, text, 4, &title, palette.text);
    } else {
        label_inside(
            renderer,
            surface,
            text,
            if row.summary.is_empty() { 2 } else { 4 },
            &row.title,
            palette.text,
        );
    }
    if !row.summary.is_empty() {
        let summary = if matches!(row.item, Item::Port { .. }) {
            bounds
        } else {
            text
        };
        label_inside(renderer, surface, summary, 24, &row.summary, palette.muted);
    }
}

fn fill(surface: &mut Surface, bounds: Bounds, color: u32) {
    surface.rect(bounds.x, bounds.y, bounds.width, bounds.height, color);
}

fn label(
    renderer: &mut Renderer,
    surface: &mut Surface,
    area: Bounds,
    y: usize,
    text: &str,
    color: u32,
) {
    renderer.clipped_label(
        surface,
        text,
        Bounds {
            x: area.x + MARGIN,
            y,
            width: area.width.saturating_sub(2 * MARGIN),
            height: 24,
        },
        color,
    );
}

fn label_inside(
    renderer: &mut Renderer,
    surface: &mut Surface,
    bounds: Bounds,
    top: usize,
    text: &str,
    color: u32,
) {
    renderer.clipped_label(
        surface,
        text,
        Bounds {
            x: bounds.x + 9,
            y: bounds.y + top,
            width: bounds.width.saturating_sub(14),
            height: 22,
        },
        color,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_naming_preserves_the_layout_before_opening_the_editor() {
        let mut tools = Tools::new(Appearance::default());
        tools.restore_view("git");
        tools.name_workspace();
        assert_eq!(tools.saved_view().as_deref(), Some("git"));
        for ch in "demo_01\r".chars() {
            assert!(tools.key(Input::Text(ch)));
        }
        assert!(
            matches!(tools.take_workspace_action(), Some(WorkspaceAction::Save(name)) if name == "demo_01")
        );
        tools.workspace_saved("demo_01");
        assert_eq!(tools.saved_view().as_deref(), Some("workspaces"));
    }

    #[test]
    fn edited_command_requires_review_and_preserves_values_with_spaces() {
        let mut tools = Tools::new(Appearance::default());
        tools.view = View::Commands;
        tools.content.rows.push(crate::tool_data::Row {
            title: "mmaeterm git status".into(),
            summary: "Git".into(),
            item: Item::Command(
                PathBuf::from(r"C:\fixture"),
                commands::Entry {
                    category: "Git",
                    args: "git status".into(),
                    description: "Estado del repositorio.",
                    options: "--cwd RUTA",
                },
            ),
        });
        assert!(tools.key(Input::Text('\r')));
        for ch in " --cwd \"C:\\fixture space\"".chars() {
            assert!(tools.key(Input::Text(ch)));
        }
        assert!(tools.review.is_none());
        assert!(tools.key(Input::Text('\r')));
        assert_eq!(
            tools.review.as_ref().unwrap().args,
            ["git", "status", "--cwd", r"C:\fixture space"]
        );
        assert!(!tools.launch_requested);
        assert!(!tools.key(Input::Text('\r')));
        assert!(tools.key(Input::Text('s')));
        assert!(tools.launch_requested);
    }

    #[test]
    fn port_search_keeps_copy_bound_to_the_visible_result() {
        use crate::tool_data::Row;
        let mut tools = Tools::new(Appearance::default());
        for (port, origin, service) in
            [(8000, "Local", "dev server"), (4321, "Docker", "portfolio")]
        {
            tools.content.rows.push(Row {
                title: format!("127.0.0.1:{port} · {service}"),
                summary: "node.exe · PID 123".into(),
                item: Item::Port {
                    protocol: mmaeterm_core::ports::Protocol::Tcp,
                    address: ([127, 0, 0, 1], port).into(),
                    pid: Some(123),
                    origin,
                },
            });
        }
        for ch in "/4321\r".chars() {
            assert!(tools.key(Input::Text(ch)));
        }
        assert_eq!(tools.row_count(), 1);
        assert!(tools.key(Input::Copy));
        assert_eq!(tools.copy_address.as_deref(), Some("http://127.0.0.1:4321"));
        let panel = Bounds {
            x: 0,
            y: 0,
            width: 422,
            height: 560,
        };
        let search = tools.layout(panel).search.unwrap();
        tools.click(panel, search.x + search.width - 8, search.y + 5);
        assert_eq!(tools.row_count(), 2);
        for ch in "node Docker\r".chars() {
            assert!(tools.key(Input::Text(ch)));
        }
        assert_eq!(tools.row_count(), 1);
        assert!(matches!(
            tools.selected_row(),
            Some(Item::Port {
                origin: "Docker",
                ..
            })
        ));
    }

    #[test]
    fn tools_dock_in_large_windows_and_overlay_small_ones() {
        let large = Bounds {
            x: 0,
            y: 40,
            width: 960,
            height: 560,
        };
        let (terminal, panel) = regions(large, true);
        let panel = panel.unwrap();
        assert_eq!(terminal.width, panel.x);
        assert_eq!(terminal.width + panel.width, large.width);
        let small = Bounds {
            width: 640,
            ..large
        };
        assert_eq!(regions(small, true), (small, Some(small)));
        assert_eq!(regions(large, false), (large, None));
    }

    #[test]
    fn tool_actions_are_excluded_when_the_window_cannot_draw_them() {
        let tools = Tools::new(Appearance::default());
        let tiny = Bounds {
            x: 0,
            y: 0,
            width: 250,
            height: 120,
        };
        assert!(tools.layout(tiny).controls.is_empty());
        let panel = Bounds {
            width: 422,
            height: 560,
            ..tiny
        };
        let layout = tools.layout(panel);
        assert_eq!(layout.controls.len(), View::ALL.len() + 2);
        assert!(
            layout
                .controls
                .iter()
                .any(|(_, _, action)| matches!(action, Action::Tab(View::Usage)))
        );
        assert!(
            layout
                .controls
                .iter()
                .any(|(_, _, action)| matches!(action, Action::Tab(View::Http)))
        );
        assert!(
            layout
                .controls
                .iter()
                .all(|(bounds, _, _)| bounds.x + bounds.width <= panel.width)
        );
    }
}
