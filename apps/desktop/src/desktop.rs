use crate::appearance::Appearance;
use crate::find::{self, Find};
use crate::input::{Events, Input, Keyboard};
use crate::palette::{ActionPalette, PaletteOutcome};
use crate::panes::{Axis, Bounds, Paste, Selection, Split};
use crate::render::{PaneView, Renderer, Surface, body};
use crate::tabs::{Action, BAR_HEIGHT, TabBar, Tabs};
use crate::tools::{self, Tools, WorkspaceAction};
use minifb::{MouseButton, MouseMode, Window, WindowOptions};
use mmaeterm_core::keybindings;
use mmaeterm_core::shell::Shell;
use mmaeterm_core::workspace::{self, DesktopProfile, SplitAxis, SplitProfile};
use mmaeterm_pty::SessionResult;
use std::ffi::OsString;
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub fn run() -> SessionResult<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let profile = match args.as_slice() {
        [flag, name] if flag == "--workspace" => Some(mmaeterm_core::workspace::load(
            name.to_str().ok_or("Nombre de workspace inválido.")?,
        )?),
        _ => None,
    };
    let (shell, directory) = if let Some(profile) = &profile {
        for tab in &profile.tabs {
            Shell::from_name(&tab.shell).unwrap().executable()?;
            if !tab.cwd.is_dir() {
                return Err(
                    format!("Carpeta de workspace inexistente: {}", tab.cwd.display()).into(),
                );
            }
        }
        (
            Shell::from_name(&profile.default_shell).unwrap(),
            Some(profile.tabs[profile.active_tab].cwd.clone()),
        )
    } else {
        options(args)?
    };
    crate::native::restrict_dll_search()?;
    let state = profile
        .as_ref()
        .and_then(|profile| profile.desktop.as_ref());
    let (saved_width, saved_height) = state.map_or((960, 600), |state| {
        (usize::from(state.width), usize::from(state.height))
    });
    let mut renderer = Renderer::new()?;
    let mut window = Window::new(
        "MMaeTerm",
        saved_width,
        saved_height,
        WindowOptions {
            resize: true,
            ..WindowOptions::default()
        },
    )?;
    let close_request = crate::native::CloseRequest::attach(&window)?;
    let appearance = state.map_or_else(Appearance::load, |state| {
        Appearance::parse(&state.appearance)
    });
    renderer.palette = appearance.palette();
    crate::native::dark_caption(&window, !renderer.palette.light);
    window.set_target_fps(60);

    let (width, height) = window.get_size();
    let mut tools = Tools::new(appearance);
    if let Some(view) = state.and_then(|state| state.tool.as_deref()) {
        tools.restore_view(view);
    }
    let shortcuts = keybindings::load();
    let (terminal, _) = tools::regions(body(width, height), tools.visible);
    let mut app = Desktop {
        tabs: Tabs::new(renderer.size(terminal)),
        shell,
        directory,
        rename: None,
        drag: None,
        workspace: profile.as_ref().map(|profile| profile.name.clone()),
        save_notice: None,
        tools,
        startup_directory: std::env::current_dir()?,
        find: None,
        find_query: String::new(),
        palette: None,
        shortcuts: shortcuts.clone(),
        fullscreen: None,
    };
    if let Some(profile) = profile {
        for tab in &profile.tabs {
            app.tabs
                .open(Shell::from_name(&tab.shell).unwrap(), Some(&tab.cwd))?;
            if let Some(title) = &tab.title {
                app.tabs.items[app.tabs.active].title = title.clone();
            }
            if let Some(saved) = tab.split {
                let split = Split {
                    axis: axis_from_profile(saved.axis),
                    ratio: saved.ratio,
                };
                let (regions, _) = split.layout(terminal);
                app.tabs
                    .split(split.axis, Some(&tab.cwd), renderer.size(regions[1]))?;
                let current = &mut app.tabs.items[app.tabs.active];
                current.split = Some(split);
                current.focus = saved.focus;
            }
        }
        app.tabs.active = profile.active_tab;
        mmaeterm_core::workspace::record_last(&profile.name)?;
    } else {
        app.tabs.open(shell, app.directory.as_deref())?;
    }
    let events = Events::default();
    window.set_input_callback(Box::new(Keyboard::with_palette_shortcut(
        events.clone(),
        shortcuts.palette,
    )));
    let mut surface = Surface::new(width, height);
    let mut focused = window.is_active();
    let mut mouse_down = false;
    let mut title = String::new();
    let mut last_appearance = appearance;

    while window.is_open() && !app.tabs.items.is_empty() {
        let mut changed = app.tabs.poll();
        if close_request.take() {
            let active = app
                .tabs
                .items
                .iter()
                .flat_map(|tab| &tab.panes)
                .filter(|pane| pane.is_running())
                .count();
            if active == 0
                || crate::native::confirm_action(
                    &window,
                    "Cerrar MMaeTerm",
                    &format!("Se cerrarán {active} sesiones abiertas. ¿Quieres cerrar la ventana?"),
                )
            {
                break;
            }
            changed = true;
        }
        if app.save_notice.is_some_and(|until| Instant::now() >= until) {
            app.save_notice = None;
            changed = true;
        }
        if app.tabs.items.is_empty() {
            break;
        }
        let (width, height) = window.get_size();
        if width == 0 || height == 0 {
            window.update();
            continue;
        }
        let area = app.terminal_area(width, height);
        let directory = app.tabs.items[app.tabs.active]
            .directory
            .as_deref()
            .unwrap_or(&app.startup_directory);
        changed |= app.tools.context(directory);
        app.tabs.whole_size = renderer.size(area);
        let tab = &app.tabs.items[app.tabs.active];
        if app
            .rename
            .as_ref()
            .is_some_and(|rename| rename.id != tab.id)
        {
            app.rename = None;
        }

        for pane in &mut app.tabs.items[app.tabs.active].panes {
            if pane.terminal.take_dirty() {
                pane.selection = None;
                changed = true;
            }
        }

        let batch = std::mem::take(&mut *events.borrow_mut());
        for event in batch {
            let (terminal, _) =
                tools::regions(app.terminal_area(width, height), app.dock_visible(width));
            app.tabs.whole_size = renderer.size(terminal);
            changed |= app.handle_input(event, &window, &renderer, terminal);
            renderer.pure = app.fullscreen.is_some();
            if app.tabs.items.is_empty() {
                break;
            }
        }
        if app.tabs.items.is_empty() {
            break;
        }

        let area = app.terminal_area(width, height);
        let pressed = window.get_mouse_down(MouseButton::Left);
        changed |= app.handle_pointer(&window, &renderer, area, pressed, mouse_down);
        mouse_down = pressed;
        if app.tabs.items.is_empty() {
            break;
        }
        let directory = app.tabs.items[app.tabs.active]
            .directory
            .as_deref()
            .unwrap_or(&app.startup_directory);
        changed |= app.tools.context(directory);
        if app.dock_visible(width) {
            changed |= app.tools.poll(&window);
        }
        if let Some(action) = app.tools.take_workspace_action() {
            if let Err(error) = app.workspace_action(action, &window, &renderer, area) {
                app.tools.launch_error(error.to_string());
            }
            changed = true;
        }
        if let Some(launch) = app.tools.take_launch() {
            app.tabs.whole_size = renderer.size(area);
            match app.tabs.open_tool(&launch) {
                Ok(()) => {
                    app.tools.toggle();
                    app.rename = None;
                    app.drag = None;
                }
                Err(error) => app.tools.launch_error(error.to_string()),
            }
            changed = true;
        }
        if last_appearance != app.tools.appearance {
            last_appearance = app.tools.appearance;
            renderer.palette = last_appearance.palette();
            crate::native::dark_caption(&window, !renderer.palette.light);
            changed = true;
        }
        let area = app.terminal_area(width, height);
        let (terminal, tool_area) = tools::regions(area, app.dock_visible(width));
        if let Some((_, wheel)) = window.get_scroll_wheel() {
            if tool_area
                .zip(window.get_mouse_pos(MouseMode::Discard))
                .is_some_and(|(panel, (x, y))| panel.contains(x as usize, y as usize))
            {
                app.tools.wheel(wheel);
            } else {
                let tab = &mut app.tabs.items[app.tabs.active];
                let pane = &mut tab.panes[tab.focus];
                pane.selection = None;
                pane.terminal.scroll((wheel / 3.0).round() as isize);
            }
            changed = true;
        }

        let resized = (surface.width, surface.height) != (width, height);
        if resized {
            surface = Surface::new(width, height);
        }
        let (regions, divider) = app.tabs.items[app.tabs.active].geometry(terminal);
        app.tabs
            .resize_active(regions.map(|region| renderer.size(region)))?;
        if let Some(find) = &mut app.find {
            let tab = &app.tabs.items[app.tabs.active];
            changed |= find.follow(&tab.panes[tab.focus].terminal);
            changed |= find.update();
        }
        let active = window.is_active();

        if changed || active != focused || resized || title.is_empty() {
            let tab = &app.tabs.items[app.tabs.active];
            let session_title = app.workspace.as_deref().map_or_else(
                || tab.title.clone(),
                |name| format!("{name} · {}", tab.title),
            );
            let next_title = if app.palette.is_some() {
                format!("MMaeTerm — {session_title} · Paleta")
            } else if app.find.is_some() {
                format!("MMaeTerm — {session_title} · Buscar")
            } else if app.fullscreen.is_some() {
                format!("MMaeTerm — {session_title} · Pantalla completa")
            } else if app.dock_visible(width) {
                format!(
                    "MMaeTerm — {} · {} · {}",
                    session_title,
                    app.tools.name(),
                    app.tools.appearance.theme.label()
                )
            } else if app.save_notice.is_some() {
                format!("MMaeTerm — {session_title} · Workspace guardado")
            } else {
                format!("MMaeTerm — {session_title}")
            };
            if next_title != title {
                window.set_title(&next_title);
                title = next_title;
            }
            focused = active;
            surface.clear(renderer.palette);
            for (index, (pane, region)) in tab
                .panes
                .iter()
                .zip(regions)
                .enumerate()
                .filter(|(_, (_, region))| tool_area != Some(area) && region.width > 0)
            {
                let frame = pane.terminal.frame();
                let found = app
                    .find
                    .as_ref()
                    .filter(|_| index == tab.focus)
                    .and_then(|find| find.highlight(&frame));
                renderer.paint_pane(
                    &mut surface,
                    region,
                    PaneView {
                        frame: &frame,
                        shell: pane.label(),
                        focused: focused
                            && !app.tools.focused
                            && app.palette.is_none()
                            && tab.focus == index,
                        number: (tab.panes.len() == 2).then_some(index + 1),
                        selection: pane.selection,
                        found,
                    },
                );
            }
            if let Some((divider, split)) = divider.zip(tab.split) {
                renderer.paint_divider(
                    &mut surface,
                    divider,
                    split.axis,
                    matches!(app.drag, Some(Drag::Divider { tab: id }) if id == tab.id),
                );
            }
            if let Some(tool_area) = tool_area {
                app.tools.paint(&mut renderer, &mut surface, tool_area);
            }
            if app.fullscreen.is_none() && app.find.is_none() {
                renderer.paint_tabs(
                    &mut surface,
                    &app.tabs,
                    app.rename.as_ref().map(|rename| rename.text.as_str()),
                    app.dock_visible(width),
                );
            }
            if let Some(find) = &app.find {
                find.paint(&mut renderer, &mut surface, app.find_area(width));
            }
            if let Some(palette) = &app.palette {
                palette.paint(&mut renderer, &mut surface, width, height);
            }
            window.update_with_buffer(&surface.pixels, width, height)?;
        } else {
            window.update();
        }
    }
    Ok(())
}

fn axis_from_profile(axis: SplitAxis) -> Axis {
    match axis {
        SplitAxis::SideBySide => Axis::SideBySide,
        SplitAxis::Stacked => Axis::Stacked,
    }
}

fn axis_to_profile(axis: Axis) -> SplitAxis {
    match axis {
        Axis::SideBySide => SplitAxis::SideBySide,
        Axis::Stacked => SplitAxis::Stacked,
    }
}

struct Desktop {
    tabs: Tabs,
    shell: Shell,
    directory: Option<PathBuf>,
    rename: Option<Rename>,
    drag: Option<Drag>,
    workspace: Option<String>,
    save_notice: Option<Instant>,
    tools: Tools,
    startup_directory: PathBuf,
    find: Option<Find>,
    find_query: String,
    palette: Option<ActionPalette>,
    shortcuts: keybindings::Shortcuts,
    fullscreen: Option<crate::native::Fullscreen>,
}

#[derive(Clone, Copy)]
enum Drag {
    Divider {
        tab: u64,
    },
    Text {
        tab: u64,
        pane: usize,
        anchor: usize,
    },
}

struct Rename {
    id: u64,
    text: String,
    replace_on_edit: bool,
}

impl Desktop {
    fn dock_visible(&self, width: usize) -> bool {
        self.tools.visible && self.fullscreen.is_none() && (self.find.is_none() || width >= 860)
    }

    fn find_area(&self, width: usize) -> Bounds {
        Bounds {
            x: 0,
            y: 0,
            width,
            height: find::HEIGHT,
        }
    }

    fn terminal_area(&self, width: usize, height: usize) -> Bounds {
        if self.fullscreen.is_some() {
            Bounds {
                x: 0,
                y: 0,
                width,
                height,
            }
        } else {
            body(width, height)
        }
    }

    fn end_find(&mut self) -> bool {
        if let Some(find) = self.find.take() {
            self.find_query = find.query().to_owned();
            true
        } else {
            false
        }
    }

    fn toggle_find(&mut self) -> bool {
        if !self.end_find() {
            let tab = &self.tabs.items[self.tabs.active];
            self.find = Some(Find::new(
                tab.panes[tab.focus].terminal.clone(),
                self.find_query.clone(),
            ));
            self.tools.focused = false;
            self.rename = None;
            self.drag = None;
        }
        true
    }

    fn toggle_fullscreen(&mut self, window: &Window) -> bool {
        self.drag = None;
        let outcome = if let Some(state) = &self.fullscreen {
            state.restore(window).map(|()| None)
        } else {
            crate::native::Fullscreen::enter(window).map(Some)
        };
        match outcome {
            Ok(state) => {
                self.fullscreen = state;
                self.tools.focused = false;
                self.rename = None;
                true
            }
            Err(error) => {
                crate::native::error_dialog(&error.to_string());
                false
            }
        }
    }

    fn window_profile_size(&self, window: &Window) -> (usize, usize) {
        self.fullscreen
            .as_ref()
            .map_or_else(|| window.get_size(), |screen| screen.normal_size)
    }

    fn toggle_palette(&mut self) -> bool {
        if self.palette.take().is_some() {
            return true;
        }
        self.end_find();
        self.rename = None;
        self.drag = None;
        self.tools.focused = false;
        let tab = &self.tabs.items[self.tabs.active];
        let cwd = tab.directory.as_deref().unwrap_or(&self.startup_directory);
        let shell = tab.panes[tab.focus].shell.name();
        self.palette = Some(ActionPalette::open(
            cwd,
            shell,
            self.shortcuts.palette.display(),
        ));
        true
    }

    fn apply_palette_outcome(
        &mut self,
        outcome: PaletteOutcome,
        window: &Window,
        renderer: &Renderer,
        terminal: Bounds,
    ) -> bool {
        self.palette = None;
        match outcome {
            PaletteOutcome::Close => true,
            PaletteOutcome::InsertCommand(command) => {
                let tab = &mut self.tabs.items[self.tabs.active];
                let pane = &mut tab.panes[tab.focus];
                if let Some(paste) = Paste::from_text(&command, pane.terminal.bracketed_paste())
                    && pane.send(&paste.bytes)
                {
                    pane.append_draft(&command);
                }
                true
            }
            PaletteOutcome::OpenTab => self.open(self.shell),
            PaletteOutcome::ShellMenu => {
                let bar = TabBar::new(window.get_size().0, self.tabs.items.len(), self.tabs.active);
                self.open_menu(window, &bar)
            }
            PaletteOutcome::SplitSideBySide => self.split(Axis::SideBySide, renderer, terminal),
            PaletteOutcome::SplitStacked => self.split(Axis::Stacked, renderer, terminal),
            PaletteOutcome::ToggleFind => self.toggle_find(),
            PaletteOutcome::ToggleFullscreen => self.toggle_fullscreen(window),
            PaletteOutcome::SaveWorkspace => {
                self.handle_input(Input::SaveWorkspace, window, renderer, terminal)
            }
            PaletteOutcome::OpenTool(view) => {
                if self.fullscreen.is_some() && !self.toggle_fullscreen(window) {
                    return true;
                }
                self.end_find();
                self.rename = None;
                self.drag = None;
                self.tools.open_view(view);
                true
            }
        }
    }

    fn handle_input(
        &mut self,
        input: Input,
        window: &Window,
        renderer: &Renderer,
        terminal: Bounds,
    ) -> bool {
        if input == Input::Palette {
            return self.toggle_palette();
        }
        if let Some(palette) = &mut self.palette {
            if let Some(outcome) = palette.key(input) {
                return self.apply_palette_outcome(outcome, window, renderer, terminal);
            }
            return true;
        }
        if input == Input::Fullscreen {
            return self.toggle_fullscreen(window);
        }
        if input == Input::Find {
            return self.toggle_find();
        }
        if input == Input::Rename && self.fullscreen.is_some() && !self.toggle_fullscreen(window) {
            return false;
        }
        if input == Input::Tools {
            if self.fullscreen.is_some() {
                return false;
            }
            if self.end_find() {
                if !self.tools.visible {
                    self.toggle_tools();
                }
                self.tools.focused = true;
                return true;
            }
            return self.toggle_tools();
        }
        if input == Input::SaveWorkspace && self.workspace.is_none() {
            if self.fullscreen.is_some() && !self.toggle_fullscreen(window) {
                return false;
            }
            self.end_find();
            self.drag = None;
            self.rename = None;
            self.tools.name_workspace();
            return true;
        }
        if let Some(find) = &mut self.find {
            if matches!(
                input,
                Input::Open
                    | Input::Menu
                    | Input::Close
                    | Input::Cycle(_)
                    | Input::SaveWorkspace
                    | Input::FocusPane
                    | Input::Split(_)
                    | Input::ClosePane
                    | Input::Rename
                    | Input::AdjustPane(..)
            ) {
                self.end_find();
            } else {
                if find.key(input, window) {
                    self.end_find();
                }
                return true;
            }
        }
        if self.dock_visible(window.get_size().0)
            && self.tools.focused
            && !matches!(
                input,
                Input::Open | Input::Menu | Input::Close | Input::Cycle(_) | Input::SaveWorkspace
            )
        {
            return self.tools.key(input);
        }
        self.on_input(input, window, renderer, terminal)
    }

    fn toggle_tools(&mut self) -> bool {
        self.rename = None;
        self.drag = None;
        self.tools.toggle();
        true
    }

    fn handle_pointer(
        &mut self,
        window: &Window,
        renderer: &Renderer,
        area: Bounds,
        pressed: bool,
        was_pressed: bool,
    ) -> bool {
        let (terminal, panel) = tools::regions(area, self.dock_visible(area.width));
        if pressed
            && !was_pressed
            && let Some((x, y)) = window.get_mouse_pos(MouseMode::Discard)
        {
            let (x, y) = (x as usize, y as usize);
            if let Some(palette) = &mut self.palette {
                let (w, h) = window.get_size();
                if let Some(outcome) = palette.click(w, h, x, y) {
                    return self.apply_palette_outcome(outcome, window, renderer, terminal);
                }
                return true;
            }
            let find_area = self.find_area(area.width);
            if let Some(find) = &mut self.find {
                if find_area.contains(x, y) {
                    if find.click(find_area, x, y, window) {
                        self.end_find();
                    }
                    return true;
                }
                self.end_find();
                return true;
            }
            if panel.is_some_and(|panel| panel.contains(x, y)) {
                self.drag = None;
                self.tools.click(panel.unwrap(), x, y);
                return true;
            }
            if y >= BAR_HEIGHT {
                self.tools.focused = false;
            }
        }
        self.on_pointer(window, renderer, terminal, area.width, pressed, was_pressed)
    }

    fn open(&mut self, shell: Shell) -> bool {
        self.rename = None;
        self.drag = None;
        let directory = self
            .tabs
            .items
            .get(self.tabs.active)
            .and_then(|tab| tab.directory.clone())
            .or_else(|| self.directory.clone());
        match self.tabs.open(shell, directory.as_deref()) {
            Ok(()) => true,
            Err(error) => {
                crate::native::error_dialog(&error.to_string());
                false
            }
        }
    }

    fn close(&mut self, index: usize, window: &Window) -> bool {
        if crate::native::confirm_tab_close(window, &self.tabs.items[index].title) {
            self.rename = None;
            self.drag = None;
            self.tabs.close(index);
            true
        } else {
            false
        }
    }

    fn split(&mut self, axis: Axis, renderer: &Renderer, area: Bounds) -> bool {
        let size = renderer.size(Split::new(axis).layout(area).0[1]);
        let directory = self.tabs.items[self.tabs.active].directory.clone();
        match self.tabs.split(axis, directory.as_deref(), size) {
            Ok(()) => {
                self.rename = None;
                self.drag = None;
                true
            }
            Err(error) => {
                crate::native::error_dialog(&error.to_string());
                false
            }
        }
    }

    fn on_pointer(
        &mut self,
        window: &Window,
        renderer: &Renderer,
        area: Bounds,
        window_width: usize,
        pressed: bool,
        was_pressed: bool,
    ) -> bool {
        if !pressed {
            return self
                .drag
                .take()
                .is_some_and(|drag| matches!(drag, Drag::Divider { .. }));
        }
        if self.rename.is_some() {
            return false;
        }
        if !was_pressed && let Some((x, y)) = window.get_mouse_pos(MouseMode::Discard) {
            let (x, y) = (x as usize, y as usize);
            let bar = TabBar::new(window_width, self.tabs.items.len(), self.tabs.active);
            if self.fullscreen.is_none()
                && let Some(action) = bar.hit(x, y)
            {
                return match action {
                    Action::Activate(index) => {
                        self.tabs.active = index;
                        true
                    }
                    Action::Close(index) => self.close(index, window),
                    Action::Previous => self.cycle(false),
                    Action::Next => self.cycle(true),
                    Action::Menu => self.open_menu(window, &bar),
                    Action::Split(axis) => self.split(axis, renderer, area),
                    Action::Tools => self.toggle_tools(),
                    Action::Find => self.toggle_find(),
                };
            }
            let tab = &mut self.tabs.items[self.tabs.active];
            let (regions, divider) = tab.geometry(area);
            if divider.is_some_and(|divider| divider.contains(x, y)) {
                self.drag = Some(Drag::Divider { tab: tab.id });
                return true;
            }
            if let Some(index) = (0..tab.panes.len()).find(|&index| regions[index].contains(x, y)) {
                tab.focus = index;
                tab.panes[index].selection = None;
                self.drag =
                    renderer
                        .cell_at(regions[index], x, y, false)
                        .map(|anchor| Drag::Text {
                            tab: tab.id,
                            pane: index,
                            anchor,
                        });
                return true;
            }
        }
        let tab = &mut self.tabs.items[self.tabs.active];
        let Some((x, y)) = window.get_mouse_pos(MouseMode::Clamp) else {
            return false;
        };
        let (x, y) = (x as usize, y as usize);
        match self.drag {
            Some(Drag::Divider { tab: id }) if id == tab.id => tab
                .split
                .as_mut()
                .is_some_and(|split| split.drag(area, x, y)),
            Some(Drag::Text {
                tab: id,
                pane: index,
                anchor,
            }) if id == tab.id && index < tab.panes.len() => {
                let region = tab.geometry(area).0[index];
                let end = renderer.cell_at(region, x, y, true).unwrap_or(anchor);
                let selection = &mut tab.panes[index].selection;
                if selection.map(|s| s.end) == (anchor != end).then_some(end) {
                    return false;
                }
                *selection = (anchor != end).then_some(Selection { anchor, end });
                true
            }
            _ => false,
        }
    }

    fn cycle(&mut self, next: bool) -> bool {
        self.rename = None;
        self.drag = None;
        self.tabs.step(next);
        true
    }

    fn open_menu(&mut self, window: &Window, bar: &TabBar) -> bool {
        crate::native::choose_shell(window, bar.menu.x as i32, BAR_HEIGHT as i32)
            .is_some_and(|shell| self.open(shell))
    }

    fn on_input(
        &mut self,
        input: Input,
        window: &Window,
        renderer: &Renderer,
        area: Bounds,
    ) -> bool {
        match input {
            Input::Open => return self.open(self.shell),
            Input::Menu => {
                let bar = TabBar::new(window.get_size().0, self.tabs.items.len(), self.tabs.active);
                return self.open_menu(window, &bar);
            }
            Input::Close => return self.close(self.tabs.active, window),
            Input::Cycle(next) => return self.cycle(next),
            Input::Split(axis) => return self.split(axis, renderer, area),
            Input::SaveWorkspace => {
                if let Err(error) = self.save_workspace(self.window_profile_size(window)) {
                    crate::native::error_dialog(&error.to_string());
                } else {
                    self.save_notice = Some(Instant::now() + Duration::from_secs(2));
                }
                return true;
            }
            Input::Rename => {
                let tab = &self.tabs.items[self.tabs.active];
                self.rename = Some(Rename {
                    id: tab.id,
                    text: tab.title.clone(),
                    replace_on_edit: true,
                });
                self.drag = None;
                return true;
            }
            _ => (),
        }
        if self.rename.is_some() {
            if let Input::Text(ch) = input {
                return self.edit_title(ch);
            }
            return false;
        }
        let tab = &mut self.tabs.items[self.tabs.active];
        match input {
            Input::FocusPane if tab.panes.len() > 1 => {
                tab.focus = (tab.focus + 1) % tab.panes.len();
                self.drag = None;
                return true;
            }
            Input::AdjustPane(axis, advance) => {
                return tab
                    .split
                    .as_mut()
                    .filter(|split| split.axis == axis)
                    .is_some_and(|split| split.adjust(area, advance));
            }
            Input::ClosePane => {
                if crate::native::confirm_pane_close(window) {
                    self.drag = None;
                    let pane = tab.focus;
                    self.tabs.close_pane(self.tabs.active, pane);
                    return true;
                }
                return false;
            }
            _ => (),
        }
        let tab_dir = tab
            .directory
            .clone()
            .unwrap_or_else(|| self.startup_directory.clone());
        let pane = &mut tab.panes[tab.focus];
        if input == Input::Copy {
            if let Some(selection) = pane.selection {
                let copied = selection.text(&pane.terminal.frame());
                if !copied.is_empty()
                    && let Err(error) = crate::native::set_clipboard_text(window, &copied)
                {
                    crate::native::error_dialog(&error.to_string());
                }
            }
            return false;
        }
        if input == Input::Paste {
            let paste = match crate::native::clipboard_text(window) {
                Ok(Some(text)) => Paste::from_text(&text, pane.terminal.bracketed_paste()),
                Ok(None) => return false,
                Err(error) => {
                    crate::native::error_dialog(&error.to_string());
                    return false;
                }
            };
            if let Some(paste) = paste
                && (!paste.multiline || crate::native::confirm_multiline_paste(window))
            {
                if pane.send(&paste.bytes) {
                    return true;
                }
                crate::native::error_dialog(
                    "El panel todavía tiene texto pendiente. Intenta pegar de nuevo.",
                );
            }
            return false;
        }

        let selected = pane.selection.is_some();
        match input {
            Input::Text('\x08') => {
                pane.record_typed('\x08', Some(&tab_dir));
                pane.send(b"\x7f")
            }
            Input::Text(ch) => {
                pane.record_typed(ch, Some(&tab_dir));
                pane.send(ch.encode_utf8(&mut [0; 4]).as_bytes())
            }
            Input::Arrow(suffix) => {
                let prefix = if pane.terminal.application_cursor() {
                    b'O'
                } else {
                    b'['
                };
                pane.send(&[0x1b, prefix, suffix])
            }
            Input::Vt(bytes) => pane.send(bytes),
            _ => false,
        };
        selected && pane.selection.is_none()
    }

    fn workspace_action(
        &mut self,
        action: WorkspaceAction,
        window: &Window,
        renderer: &Renderer,
        area: Bounds,
    ) -> SessionResult<()> {
        match action {
            WorkspaceAction::Folder => {
                let initial = self.tabs.items[self.tabs.active]
                    .directory
                    .as_deref()
                    .unwrap_or(&self.startup_directory);
                if let Some(directory) = crate::native::choose_folder(window, initial)? {
                    self.tabs.whole_size = renderer.size(area);
                    self.tabs.open(self.shell, Some(&directory))?;
                    if let Some(name) = directory.file_name().and_then(|name| name.to_str()) {
                        self.tabs.items[self.tabs.active].title = name
                            .chars()
                            .filter(|ch| !ch.is_control())
                            .take(24)
                            .collect();
                    }
                    self.tools.toggle();
                    self.drag = None;
                    self.rename = None;
                }
            }
            WorkspaceAction::Open(name) => {
                workspace::load(&name)?;
                std::process::Command::new(std::env::current_exe()?)
                    .args(["--workspace", &name])
                    .spawn()?;
            }
            WorkspaceAction::Save(name) => {
                let profile = self.workspace_profile(&name, window.get_size())?;
                workspace::create(&profile).map_err(|error| {
                    if error.kind() == std::io::ErrorKind::AlreadyExists {
                        std::io::Error::new(error.kind(), "Ya existe un workspace con ese nombre.")
                    } else {
                        error
                    }
                })?;
                self.tools.workspace_saved(&name);
                if let Err(error) = workspace::record_last(&name) {
                    self.tools
                        .launch_error(format!("Workspace guardado. Último workspace: {error}"));
                }
                self.workspace = Some(name);
            }
        }
        Ok(())
    }

    fn save_workspace(&self, window_size: (usize, usize)) -> SessionResult<()> {
        let name = self
            .workspace
            .as_ref()
            .ok_or("Abre un workspace guardado para actualizarlo con Ctrl+Shift+S.")?;
        workspace::save(&self.workspace_profile(name, window_size)?)?;
        Ok(())
    }

    fn workspace_profile(
        &self,
        name: &str,
        (width, height): (usize, usize),
    ) -> SessionResult<workspace::Profile> {
        let mut tabs = Vec::new();
        let mut active_tab = 0;
        for (index, tab) in self
            .tabs
            .items
            .iter()
            .enumerate()
            .filter(|(_, tab)| !tab.panes[0].is_tool())
        {
            let cwd = tab.directory.as_ref().unwrap_or(&self.startup_directory);
            if index <= self.tabs.active {
                active_tab = tabs.len();
            }
            let mut profile = workspace::TabProfile::new(
                cwd,
                tab.panes[0].shell.name(),
                Some(tab.title.clone()),
            )?;
            profile.split = tab.split.map(|split| SplitProfile {
                axis: axis_to_profile(split.axis),
                ratio: split.ratio,
                focus: tab.focus,
            });
            tabs.push(profile);
        }
        if tabs.is_empty() {
            return Err("Abre una sesión de shell antes de guardar el workspace.".into());
        }
        Ok(workspace::Profile {
            version: 1,
            name: name.to_owned(),
            default_shell: self.shell.name().to_owned(),
            active_tab,
            tabs,
            desktop: Some(DesktopProfile {
                width: width.clamp(360, 7680) as u16,
                height: height.clamp(240, 4320) as u16,
                appearance: self.tools.appearance.encode(),
                tool: self.tools.saved_view(),
            }),
        })
    }

    fn edit_title(&mut self, ch: char) -> bool {
        let rename = self.rename.as_mut().unwrap();
        match ch {
            '\r' | '\n' => {
                let title = rename.text.trim();
                if !title.is_empty() {
                    self.tabs.items[self.tabs.active].title = title.to_owned();
                }
                self.rename = None;
            }
            '\x1b' => self.rename = None,
            '\x08' => {
                if rename.replace_on_edit {
                    rename.text.clear();
                } else {
                    rename.text.pop();
                }
                rename.replace_on_edit = false;
            }
            ch if !ch.is_control() => {
                if rename.replace_on_edit {
                    rename.text.clear();
                    rename.replace_on_edit = false;
                }
                if rename.text.chars().count() < 24 {
                    rename.text.push(ch);
                }
            }
            _ => return false,
        }
        true
    }
}

fn options(args: Vec<OsString>) -> SessionResult<(Shell, Option<PathBuf>)> {
    let (shell, rest) = match args.split_first() {
        Some((first, rest)) if first != "--cwd" => {
            let shell = first
                .to_str()
                .and_then(Shell::from_name)
                .ok_or("Shell desconocido. Usa cmd, powershell, pwsh o wsl.")?;
            (shell, rest)
        }
        _ => (Shell::Cmd, args.as_slice()),
    };
    let directory = match rest {
        [] => None,
        [flag, path] if flag == "--cwd" && !path.is_empty() => Some(PathBuf::from(path)),
        _ => return Err("Usa --cwd seguido de una carpeta.".into()),
    };
    Ok((shell, directory))
}
