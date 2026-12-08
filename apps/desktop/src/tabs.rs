use crate::panes::{Axis, Bounds, INPUT_LIMIT, Selection, Split};
use mmaeterm_core::shell::Shell;
use mmaeterm_pty::{Session, SessionResult, Size};
use mmaeterm_terminal::Terminal;
use std::path::{Path, PathBuf};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub const BAR_HEIGHT: usize = 40;
const MAX_OPEN: usize = 12;

pub struct Pane {
    pub shell: Shell,
    pub terminal: Terminal,
    pub selection: Option<Selection>,
    session: Option<Session<Terminal>>,
    tool: bool,
    status: Option<String>,
    size: Size,
    started: Instant,
    pending: Vec<u8>,
    draft_line: String,
}

impl Pane {
    fn spawn(shell: Shell, directory: Option<&Path>, size: Size) -> SessionResult<Self> {
        Self::start(
            shell,
            &shell.executable()?,
            shell.args(),
            directory,
            size,
            false,
        )
    }

    fn start(
        shell: Shell,
        executable: &Path,
        args: &[&str],
        directory: Option<&Path>,
        size: Size,
        tool: bool,
    ) -> SessionResult<Self> {
        let terminal = Terminal::new(size.rows, size.cols);
        let session = Session::spawn(executable, args, directory, size, terminal.clone())?;
        Ok(Self {
            shell,
            terminal,
            selection: None,
            session: Some(session),
            tool,
            status: None,
            size,
            started: Instant::now(),
            pending: Vec::new(),
            draft_line: String::new(),
        })
    }

    pub fn send(&mut self, bytes: &[u8]) -> bool {
        if self.session.is_none() || self.pending.len() + bytes.len() > INPUT_LIMIT {
            return false;
        }
        self.terminal.scroll_to_bottom();
        self.selection = None;
        self.pending.extend_from_slice(bytes);
        true
    }

    pub fn record_typed(&mut self, ch: char, cwd: Option<&Path>) {
        if self.tool || self.terminal.alternate_screen() {
            self.draft_line.clear();
            return;
        }
        match ch {
            '\r' | '\n' => {
                let line = std::mem::take(&mut self.draft_line);
                if !line.trim().is_empty() {
                    let _ =
                        mmaeterm_core::command_history::record(&line, cwd, Some(self.shell.name()));
                }
            }
            '\x08' | '\x7f' => {
                self.draft_line.pop();
            }
            '\x03' | '\x1b' | '\x15' => {
                self.draft_line.clear();
            }
            ch if !ch.is_control() && self.draft_line.len() < 2048 => {
                self.draft_line.push(ch);
            }
            _ => (),
        }
    }

    pub fn append_draft(&mut self, text: &str) {
        if self.tool
            || self.terminal.alternate_screen()
            || text.contains('\n')
            || text.contains('\r')
        {
            self.draft_line.clear();
            return;
        }
        if self.draft_line.len() + text.len() <= 2048 {
            self.draft_line.push_str(text);
        }
    }

    fn resize(&mut self, size: Size) -> SessionResult<()> {
        if self.size != size {
            self.terminal.resize(size.rows, size.cols);
            if let Some(session) = &self.session {
                session.resize(size)?;
            }
            self.size = size;
            self.selection = None;
        }
        Ok(())
    }

    pub fn is_tool(&self) -> bool {
        self.tool
    }

    pub fn is_running(&self) -> bool {
        self.session.is_some()
    }

    pub fn label(&self) -> &str {
        self.status.as_deref().unwrap_or(if self.tool {
            "MMaeTerm"
        } else {
            shell_label(self.shell)
        })
    }

    fn finish(&mut self, code: Option<u32>) -> (bool, Option<Session<Terminal>>) {
        if self.tool {
            self.status = Some(code.map_or_else(
                || "Ejecución interrumpida".into(),
                |code| format!("Terminó con código {code}"),
            ));
            self.pending.clear();
            (false, self.session.take())
        } else {
            (true, None)
        }
    }

    fn poll(&mut self) -> (bool, Option<Session<Terminal>>) {
        let Some(session) = &mut self.session else {
            return (false, None);
        };
        match session.try_wait() {
            Ok(Some(code)) => return self.finish(Some(code)),
            Err(_) => return self.finish(None),
            Ok(None) => (),
        }
        if (!self.tool && session.output_closed())
            || (!session.ready() && self.started.elapsed() >= Duration::from_secs(10))
        {
            return self.finish(None);
        }
        if self.pending.is_empty() {
            return (false, None);
        }
        match session.try_send(std::mem::take(&mut self.pending)) {
            Ok(pending) => {
                self.pending = pending.unwrap_or_default();
                (false, None)
            }
            Err(_) => self.finish(None),
        }
    }
}

pub struct Tab {
    pub id: u64,
    pub title: String,
    pub directory: Option<PathBuf>,
    pub panes: Vec<Pane>,
    pub focus: usize,
    pub split: Option<Split>,
}

impl Tab {
    pub fn geometry(&self, area: Bounds) -> ([Bounds; 2], Option<Bounds>) {
        if let Some(split) = self.split {
            let (panes, divider) = split.layout(area);
            (panes, Some(divider))
        } else {
            ([area, Bounds::default()], None)
        }
    }
}

pub struct Tabs {
    pub items: Vec<Tab>,
    pub active: usize,
    pub whole_size: Size,
    next_id: u64,
    reapers: Vec<JoinHandle<()>>,
}

impl Tabs {
    pub fn new(whole_size: Size) -> Self {
        Self {
            items: Vec::new(),
            active: 0,
            whole_size,
            next_id: 1,
            reapers: Vec::new(),
        }
    }

    pub fn open(&mut self, shell: Shell, directory: Option<&Path>) -> SessionResult<()> {
        self.check_capacity()?;
        let pane = Pane::spawn(shell, directory, self.whole_size)?;
        self.insert(
            pane,
            format!("{} {}", shell_label(shell), self.next_id),
            directory,
        );
        Ok(())
    }

    pub fn open_tool(&mut self, launch: &crate::productivity::Launch) -> SessionResult<()> {
        self.check_capacity()?;
        let executable = std::env::current_exe()?.with_file_name("mmaeterm.exe");
        let args = launch.args.iter().map(String::as_str).collect::<Vec<_>>();
        let pane = Pane::start(
            Shell::Cmd,
            &executable,
            &args,
            Some(&launch.directory),
            self.whole_size,
            true,
        )?;
        self.insert(pane, launch.title.clone(), Some(&launch.directory));
        Ok(())
    }

    fn check_capacity(&self) -> SessionResult<()> {
        if self.items.len() >= MAX_OPEN {
            return Err(
                format!("Ya hay {MAX_OPEN} pestañas abiertas. Cierra una para continuar.").into(),
            );
        }
        Ok(())
    }

    fn insert(&mut self, pane: Pane, title: String, directory: Option<&Path>) {
        let tab = Tab {
            id: self.next_id,
            title,
            directory: directory.map(Path::to_path_buf),
            panes: vec![pane],
            focus: 0,
            split: None,
        };
        self.next_id += 1;
        self.active = self.items.len();
        self.items.push(tab);
    }

    pub fn split(
        &mut self,
        axis: Axis,
        directory: Option<&Path>,
        pane_size: Size,
    ) -> SessionResult<()> {
        let tab = &mut self.items[self.active];
        if tab.panes[0].is_tool() {
            return Err("Abre una pestaña de shell para dividirla.".into());
        }
        if tab.panes.len() == 1 {
            let pane = Pane::spawn(tab.panes[0].shell, directory, pane_size)?;
            tab.panes.push(pane);
            tab.focus = 1;
        }
        if tab.split.is_none_or(|split| split.axis != axis) {
            tab.split = Some(Split::new(axis));
        }
        Ok(())
    }

    pub fn resize_active(&mut self, sizes: [Size; 2]) -> SessionResult<()> {
        let tab = &mut self.items[self.active];
        for (pane, size) in tab.panes.iter_mut().zip(sizes) {
            pane.resize(size)?;
        }
        Ok(())
    }

    pub fn step(&mut self, next: bool) {
        let len = self.items.len();
        if len != 0 {
            self.active = if next {
                (self.active + 1) % len
            } else {
                (self.active + len - 1) % len
            };
        }
    }

    fn reap(&mut self, session: Session<Terminal>) {
        self.reapers.push(thread::spawn(move || {
            let _ = session.finish();
        }));
    }

    pub fn close(&mut self, index: usize) {
        let tab = self.items.remove(index);
        self.active = (self.active - usize::from(index < self.active))
            .min(self.items.len().saturating_sub(1));
        for pane in tab.panes {
            if let Some(session) = pane.session {
                self.reap(session);
            }
        }
    }

    pub fn close_pane(&mut self, tab_index: usize, pane_index: usize) {
        let tab = &mut self.items[tab_index];
        if tab.panes.len() == 1 {
            self.close(tab_index);
        } else {
            let pane = tab.panes.remove(pane_index);
            tab.focus = 0;
            tab.split = None;
            if let Some(session) = pane.session {
                self.reap(session);
            }
        }
    }

    pub fn poll(&mut self) -> bool {
        self.reapers.retain(|worker| !worker.is_finished());
        let mut changed = false;
        let mut tab_index = 0;
        while tab_index < self.items.len() {
            let mut pane_index = 0;
            let tab_id = self.items[tab_index].id;
            while self
                .items
                .get(tab_index)
                .is_some_and(|tab| tab.id == tab_id && pane_index < tab.panes.len())
            {
                let (close, reaped) = self.items[tab_index].panes[pane_index].poll();
                if let Some(session) = reaped {
                    self.reap(session);
                    changed = true;
                }
                if close {
                    self.close_pane(tab_index, pane_index);
                    changed = true;
                } else {
                    pane_index += 1;
                }
            }
            if self
                .items
                .get(tab_index)
                .is_some_and(|tab| tab.id == tab_id)
            {
                tab_index += 1;
            }
        }
        changed
    }
}

impl Drop for Tabs {
    fn drop(&mut self) {
        while !self.items.is_empty() {
            self.close(self.items.len() - 1);
        }
        for worker in self.reapers.drain(..) {
            let _ = worker.join();
        }
    }
}

pub fn shell_label(shell: Shell) -> &'static str {
    match shell {
        Shell::Cmd => "CMD",
        Shell::PowerShell => "PowerShell 5.1",
        Shell::Pwsh => "PowerShell 7",
        Shell::Wsl => "WSL",
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Action {
    Activate(usize),
    Close(usize),
    Previous,
    Next,
    Menu,
    Split(Axis),
    Tools,
    Find,
}

#[derive(Clone, Copy)]
pub struct Rect {
    pub x: usize,
    pub width: usize,
}

impl Rect {
    pub fn contains(self, x: usize) -> bool {
        x >= self.x && x < self.x + self.width
    }
}

pub struct TabBar {
    first: usize,
    count: usize,
    width: usize,
    pub menu: Rect,
    pub split: [Option<Rect>; 2],
    pub tools: Option<Rect>,
    pub find: Option<Rect>,
    pub previous: Option<Rect>,
    pub next: Option<Rect>,
}

impl TabBar {
    pub fn new(width: usize, count: usize, active: usize) -> Self {
        let menu_width = 36.min(width);
        let menu = Rect {
            x: width - menu_width,
            width: menu_width,
        };
        let split = if width >= 300 {
            [
                Some(Rect {
                    x: menu.x - 68,
                    width: 34,
                }),
                Some(Rect {
                    x: menu.x - 34,
                    width: 34,
                }),
            ]
        } else {
            [None, None]
        };
        let split_width = if split[0].is_some() { 68 } else { 0 };
        let tools_width = if width >= 680 {
            132
        } else if width >= 180 {
            34
        } else {
            0
        };
        let right = menu.x - split_width - tools_width;
        let tools = (tools_width > 0).then_some(Rect {
            x: right,
            width: tools_width,
        });
        let search_width = if width >= 720 {
            78
        } else if width >= 380 {
            32
        } else {
            0
        };
        let right = right - search_width;
        let find = (search_width != 0).then_some(Rect {
            x: right,
            width: search_width,
        });
        let available = right.saturating_sub(8);
        let overflow = count > (available / 96).max(1);
        let (previous, next) = if overflow && available >= 152 {
            (
                Some(Rect {
                    x: right - 56,
                    width: 28,
                }),
                Some(Rect {
                    x: right - 28,
                    width: 28,
                }),
            )
        } else {
            (None, None)
        };
        let available = available.saturating_sub(if previous.is_some() { 56 } else { 0 });
        let shown = count.min((available / 96).max(1));
        let first = active
            .saturating_add(1)
            .saturating_sub(shown)
            .min(count - shown);
        Self {
            first,
            count: shown,
            width: (available / shown.max(1)).min(175),
            menu,
            split,
            tools,
            find,
            previous,
            next,
        }
    }

    pub fn items(&self) -> impl Iterator<Item = (usize, Rect)> + '_ {
        (0..self.count).map(|offset| {
            (
                self.first + offset,
                Rect {
                    x: 8 + offset * self.width,
                    width: self.width,
                },
            )
        })
    }

    pub fn hit(&self, x: usize, y: usize) -> Option<Action> {
        if y >= BAR_HEIGHT {
            return None;
        }
        if self.menu.contains(x) {
            return Some(Action::Menu);
        }
        if self.tools.is_some_and(|rect| rect.contains(x)) {
            return Some(Action::Tools);
        }
        if self.find.is_some_and(|rect| rect.contains(x)) {
            return Some(Action::Find);
        }
        for (region, axis) in self
            .split
            .into_iter()
            .zip([Axis::SideBySide, Axis::Stacked])
        {
            if region.is_some_and(|rect| rect.contains(x)) {
                return Some(Action::Split(axis));
            }
        }
        if self.previous.is_some_and(|rect| rect.contains(x)) {
            return Some(Action::Previous);
        }
        if self.next.is_some_and(|rect| rect.contains(x)) {
            return Some(Action::Next);
        }
        self.items().find_map(|(index, rect)| {
            rect.contains(x).then(|| {
                if rect.width >= 62 && x >= rect.x + rect.width - 26 {
                    Action::Close(index)
                } else {
                    Action::Activate(index)
                }
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_pane_retains_output_and_exit_status() {
        let mut pane = Pane::start(
            Shell::Cmd,
            &Shell::Cmd.executable().unwrap(),
            &["/d", "/c", "echo", "TOOL-OUTPUT"],
            None,
            Size { rows: 10, cols: 60 },
            true,
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            let (close, finished) = pane.poll();
            assert!(!close);
            if let Some(session) = finished {
                session.finish().unwrap();
                break;
            }
            assert!(
                Instant::now() < deadline,
                "La pestaña de prueba no terminó."
            );
            std::thread::sleep(Duration::from_millis(25));
        }
        assert_eq!(pane.label(), "Terminó con código 0");
        let output = pane
            .terminal
            .frame()
            .cells
            .iter()
            .map(|cell| cell.text.as_str())
            .collect::<String>();
        assert!(output.contains("TOOL-OUTPUT"));
        assert!(!pane.send(b"ignorado"));
    }

    #[test]
    fn bar_keeps_active_tab_visible_with_room_for_controls() {
        let bar = TabBar::new(410, 9, 7);
        let (active, rect) = bar.items().last().unwrap();
        assert_eq!(active, 7);
        assert!(rect.x + rect.width <= bar.previous.unwrap().x);
        assert_eq!(bar.hit(rect.x + 12, 18), Some(Action::Activate(7)));
        assert_eq!(bar.hit(rect.x + rect.width - 6, 18), Some(Action::Close(7)));
        assert_eq!(bar.hit(bar.menu.x + 6, 18), Some(Action::Menu));
        assert_eq!(bar.hit(bar.menu.x + 6, BAR_HEIGHT), None);
    }
}
