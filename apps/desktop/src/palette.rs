//! Global fuzzy action palette (default Ctrl+K, configurable) with contextual Tab completion.

use crate::input::Input;
use crate::panes::Bounds;
use crate::render::{Renderer, Surface};
use crate::tool_data::View;
use mmaeterm_core::{command_history, commands, complete, library, project, tasks};
use std::path::{Path, PathBuf};

const MAX_VISIBLE_ROWS: usize = 8;
const ROW_HEIGHT: usize = 42;

#[derive(Clone)]
pub enum PaletteOutcome {
    Close,
    InsertCommand(String),
    OpenTab,
    ShellMenu,
    SplitSideBySide,
    SplitStacked,
    ToggleFind,
    ToggleFullscreen,
    SaveWorkspace,
    OpenTool(View),
}

struct PaletteEntry {
    badge: &'static str,
    title: String,
    subtitle: String,
    search_text: String,
    library_name: Option<String>,
    outcome: PaletteOutcome,
}

pub struct ActionPalette {
    input: commands::Input,
    cwd: PathBuf,
    shell: String,
    shortcut_label: String,
    base_entries: Vec<PaletteEntry>,
    completion_entries: Option<Vec<PaletteEntry>>,
    filtered: Vec<usize>,
    selected: usize,
    notice: String,
}

impl ActionPalette {
    pub fn open(cwd: &Path, shell: &str, shortcut_label: String) -> Self {
        let mut base_entries = Vec::new();
        for (title, subtitle, outcome) in [
            ("Nueva pestaña", "Ctrl+Shift+T", PaletteOutcome::OpenTab),
            (
                "Selector de shells",
                "Ctrl+Shift+N · PowerShell, CMD, WSL",
                PaletteOutcome::ShellMenu,
            ),
            (
                "Dividir paneles laterales",
                "Ctrl+Shift+D",
                PaletteOutcome::SplitSideBySide,
            ),
            (
                "Dividir paneles apilados",
                "Ctrl+Shift+H",
                PaletteOutcome::SplitStacked,
            ),
            (
                "Buscar en la salida",
                "Ctrl+Shift+F",
                PaletteOutcome::ToggleFind,
            ),
            (
                "Pantalla completa",
                "F11 · terminal pura",
                PaletteOutcome::ToggleFullscreen,
            ),
            (
                "Guardar workspace",
                "Ctrl+Shift+S",
                PaletteOutcome::SaveWorkspace,
            ),
            (
                "Abrir Puertos",
                "Herramientas · inspeccionar y detener puertos",
                PaletteOutcome::OpenTool(View::Ports),
            ),
            (
                "Abrir Docker",
                "Herramientas · contenedores, logs y Compose",
                PaletteOutcome::OpenTool(View::Docker),
            ),
            (
                "Abrir Entorno",
                "Herramientas · versiones y doctor",
                PaletteOutcome::OpenTool(View::Environment),
            ),
            (
                "Abrir Git",
                "Herramientas · estado y diffs locales",
                PaletteOutcome::OpenTool(View::Git),
            ),
            (
                "Abrir Tareas",
                "Herramientas · scripts, tareas e historial",
                PaletteOutcome::OpenTool(View::Tasks),
            ),
            (
                "Abrir Comandos",
                "Herramientas · explorador editable",
                PaletteOutcome::OpenTool(View::Commands),
            ),
            (
                "Abrir Recursos",
                "Herramientas · CPU, RAM y procesos",
                PaletteOutcome::OpenTool(View::Resources),
            ),
            (
                "Abrir Consumo de Codex",
                "Herramientas · tokens por modelo y nivel",
                PaletteOutcome::OpenTool(View::Usage),
            ),
            (
                "Abrir cliente HTTP",
                "Herramientas · peticiones y entornos del proyecto",
                PaletteOutcome::OpenTool(View::Http),
            ),
            (
                "Abrir Salud del proyecto",
                "Herramientas · disponibilidad y alertas de servicios locales",
                PaletteOutcome::OpenTool(View::Health),
            ),
            (
                "Abrir centro de registros",
                "Herramientas · salida de tareas y Docker",
                PaletteOutcome::OpenTool(View::Logs),
            ),
            (
                "Abrir Workspaces",
                "Herramientas · perfiles y carpetas",
                PaletteOutcome::OpenTool(View::Workspaces),
            ),
            (
                "Abrir Apariencia y Temas",
                "Herramientas · 8 temas y acento propio",
                PaletteOutcome::OpenTool(View::Appearance),
            ),
        ] {
            base_entries.push(PaletteEntry {
                badge: "Acción",
                title: title.into(),
                subtitle: subtitle.into(),
                search_text: format!("accion {title} {subtitle}"),
                library_name: None,
                outcome,
            });
        }

        if let Ok(saved) = library::list(None, None) {
            for item in saved {
                let badge = item.kind.label();
                let subtitle = if item.description.is_empty() {
                    item.command.clone()
                } else {
                    format!("{} · {}", item.description, item.command)
                };
                let search_text = format!(
                    "{badge} {} {} {} {}",
                    item.name,
                    item.command,
                    item.description,
                    item.tags.join(" ")
                );
                base_entries.push(PaletteEntry {
                    badge,
                    title: item.name.clone(),
                    subtitle,
                    search_text,
                    library_name: Some(item.name),
                    outcome: PaletteOutcome::InsertCommand(item.command),
                });
            }
        }

        if let Ok(info) = project::inspect_bounded(cwd, Some(cwd)) {
            for script in info.scripts {
                let cmd = format!("npm run {script}");
                base_entries.push(PaletteEntry {
                    badge: "Script",
                    title: cmd.clone(),
                    subtitle: format!("package.json · {}", info.name),
                    search_text: format!("script npm {script} {}", info.name),
                    library_name: None,
                    outcome: PaletteOutcome::InsertCommand(cmd),
                });
            }
        }
        if let Ok(project_tasks) = tasks::ProjectTasks::load(cwd) {
            for name in project_tasks.names() {
                let cmd = format!("mmaeterm tasks run {name}");
                base_entries.push(PaletteEntry {
                    badge: "Tarea",
                    title: cmd.clone(),
                    subtitle: "mmaeterm.tasks.json".into(),
                    search_text: format!("tarea tasks {name}"),
                    library_name: None,
                    outcome: PaletteOutcome::InsertCommand(cmd),
                });
            }
        }

        if let Ok(history) = command_history::search(&command_history::Query {
            limit: 40,
            ..Default::default()
        }) {
            for item in history {
                let cmd = item.entry.command;
                let shell_tag = item.entry.shell.as_deref().unwrap_or("shell");
                base_entries.push(PaletteEntry {
                    badge: "Historial",
                    title: cmd.clone(),
                    subtitle: format!("{shell_tag} · {}×", item.entry.count),
                    search_text: format!("historial {cmd} {shell_tag}"),
                    library_name: None,
                    outcome: PaletteOutcome::InsertCommand(cmd),
                });
            }
        }

        for entry in commands::catalogue(cwd) {
            let cmd = format!("mmaeterm {}", entry.args);
            base_entries.push(PaletteEntry {
                badge: entry.category,
                title: cmd.clone(),
                subtitle: entry.description.into(),
                search_text: format!("{} {} {}", entry.category, cmd, entry.description),
                library_name: None,
                outcome: PaletteOutcome::InsertCommand(cmd),
            });
        }

        let mut palette = Self {
            input: commands::Input::new(String::new()),
            cwd: cwd.to_path_buf(),
            shell: shell.to_owned(),
            shortcut_label,
            base_entries,
            completion_entries: None,
            filtered: Vec::new(),
            selected: 0,
            notice: String::new(),
        };
        palette.refilter();
        palette
    }

    fn active_entries(&self) -> &[PaletteEntry] {
        self.completion_entries
            .as_deref()
            .unwrap_or(&self.base_entries)
    }

    fn refilter(&mut self) {
        self.completion_entries = None;
        self.notice.clear();
        let query = self.input.text.trim();
        if query.is_empty() {
            self.filtered = (0..self.base_entries.len()).collect();
        } else {
            let mut scored: Vec<(i32, usize)> = self
                .base_entries
                .iter()
                .enumerate()
                .filter_map(|(idx, entry)| {
                    let title_score =
                        command_history::fuzzy_score(query, &entry.title).map(|s| s + 30);
                    let full_score = command_history::fuzzy_score(query, &entry.search_text);
                    match (title_score, full_score) {
                        (Some(t), Some(f)) => Some((t.max(f), idx)),
                        (Some(s), None) | (None, Some(s)) => Some((s, idx)),
                        (None, None) => None,
                    }
                })
                .collect();
            scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
            self.filtered = scored.into_iter().map(|(_, idx)| idx).collect();
        }
        self.selected = 0;
    }

    fn trigger_completion(&mut self) {
        let report = complete::complete(&self.input.text, &self.cwd, Some(&self.shell), 16);
        if report.suggestions.is_empty() {
            self.notice = "Sin sugerencias contextuales para esta entrada.".into();
            return;
        }
        if let Some(first) = report.suggestions.first() {
            self.input = commands::Input::new(first.insert_text.clone());
        }
        let entries: Vec<PaletteEntry> = report
            .suggestions
            .into_iter()
            .map(|item| PaletteEntry {
                badge: match item.kind {
                    "path" => "Ruta",
                    "script" => "Script",
                    "task" => "Tarea",
                    "flag" => "Opción",
                    "alias" => "Alias",
                    "favorite" => "Favorito",
                    "snippet" => "Snippet",
                    "history" => "Historial",
                    _ => "Completado",
                },
                title: item.insert_text.clone(),
                subtitle: item.description,
                search_text: item.value,
                library_name: None,
                outcome: PaletteOutcome::InsertCommand(item.insert_text),
            })
            .collect();
        self.filtered = (0..entries.len()).collect();
        self.completion_entries = Some(entries);
        self.selected = 0;
        self.notice = "Autocompletado contextual · Enter inserta en el panel".into();
    }

    fn activate(&self) -> Option<PaletteOutcome> {
        let index = *self.filtered.get(self.selected)?;
        let entry = self.active_entries().get(index)?;
        if let Some(name) = &entry.library_name {
            let _ = library::record_use(name);
        }
        Some(entry.outcome.clone())
    }

    pub fn key(&mut self, input: Input) -> Option<PaletteOutcome> {
        match input {
            Input::Text('\x1b') | Input::Palette => return Some(PaletteOutcome::Close),
            Input::Text('\r') => {
                if let Some(outcome) = self.activate() {
                    return Some(outcome);
                }
                let text = self.input.text.trim();
                if !text.is_empty() {
                    return Some(PaletteOutcome::InsertCommand(text.to_owned()));
                }
                return Some(PaletteOutcome::Close);
            }
            Input::Text('\t') => {
                self.trigger_completion();
                return None;
            }
            Input::Arrow(b'A') => {
                self.selected = self.selected.saturating_sub(1);
                return None;
            }
            Input::Arrow(b'B') => {
                if self.selected + 1 < self.filtered.len() {
                    self.selected += 1;
                }
                return None;
            }
            input => {
                let edited = match input {
                    Input::Arrow(b'D') => self.input.key(0x25, None),
                    Input::Arrow(b'C') => self.input.key(0x27, None),
                    Input::Arrow(b'H') => self.input.key(0x24, None),
                    Input::Arrow(b'F') => self.input.key(0x23, None),
                    Input::Text('\x08' | '\x7f') => self.input.key(0x08, None),
                    Input::Vt(b"\x1b[3~") => self.input.key(0x2e, None),
                    Input::Text(ch) => self.input.key(0, Some(ch)),
                    _ => false,
                };
                if edited && !matches!(input, Input::Arrow(_)) {
                    self.refilter();
                }
            }
        }
        None
    }

    pub fn modal_bounds(window_width: usize, window_height: usize) -> Bounds {
        let width = window_width.saturating_sub(40).clamp(300, 640);
        let max_height = window_height.saturating_sub(48).min(460);
        Bounds {
            x: window_width.saturating_sub(width) / 2,
            y: 48.min(window_height.saturating_sub(max_height) / 2),
            width,
            height: max_height,
        }
    }

    pub fn click(
        &mut self,
        window_width: usize,
        window_height: usize,
        x: usize,
        y: usize,
    ) -> Option<PaletteOutcome> {
        let modal = Self::modal_bounds(window_width, window_height);
        if !modal.contains(x, y) {
            return Some(PaletteOutcome::Close);
        }
        let rows_top = modal.y + 56;
        let visible = self.visible_capacity(modal.height);
        let first = self.selected.saturating_sub(visible.saturating_sub(1));
        for slot in 0..visible {
            let row_y = rows_top + slot * ROW_HEIGHT;
            if y >= row_y && y < row_y + ROW_HEIGHT {
                let idx = first + slot;
                if idx < self.filtered.len() {
                    self.selected = idx;
                    return self.activate();
                }
            }
        }
        None
    }

    fn visible_capacity(&self, modal_height: usize) -> usize {
        modal_height
            .saturating_sub(90)
            .checked_div(ROW_HEIGHT)
            .unwrap_or(1)
            .clamp(1, MAX_VISIBLE_ROWS)
    }

    pub fn paint(
        &self,
        renderer: &mut Renderer,
        surface: &mut Surface,
        width: usize,
        height: usize,
    ) {
        let palette = renderer.palette;
        let modal = Self::modal_bounds(width, height);
        // Border + modal body
        surface.rect(
            modal.x.saturating_sub(1),
            modal.y.saturating_sub(1),
            modal.width + 2,
            modal.height + 2,
            palette.accent,
        );
        surface.rect(modal.x, modal.y, modal.width, modal.height, palette.surface);

        // Input box
        let input_box = Bounds {
            x: modal.x + 12,
            y: modal.y + 10,
            width: modal.width.saturating_sub(24),
            height: 34,
        };
        surface.rect(
            input_box.x,
            input_box.y,
            input_box.width,
            input_box.height,
            palette.background,
        );
        surface.rect(
            input_box.x,
            input_box.y + input_box.height - 2,
            input_box.width,
            2,
            palette.accent,
        );
        let input_text = if self.input.text.is_empty() {
            format!(
                "Paleta global ({}) · escribe o pulsa Tab │",
                self.shortcut_label
            )
        } else {
            self.input.display(input_box.width.saturating_sub(20) / 10)
        };
        renderer.clipped_label(
            surface,
            &input_text,
            Bounds {
                x: input_box.x + 10,
                y: input_box.y + 6,
                width: input_box.width.saturating_sub(16),
                height: 24,
            },
            if self.input.text.is_empty() {
                palette.muted
            } else {
                palette.text
            },
        );

        let rows_top = modal.y + 56;
        let visible = self.visible_capacity(modal.height);
        let first = self.selected.saturating_sub(visible.saturating_sub(1));
        let entries = self.active_entries();

        if self.filtered.is_empty() {
            renderer.clipped_label(
                surface,
                "Sin resultados · Enter inserta el texto o Tab autocompleta",
                Bounds {
                    x: modal.x + 16,
                    y: rows_top + 10,
                    width: modal.width.saturating_sub(32),
                    height: 24,
                },
                palette.muted,
            );
        } else {
            for slot in 0..visible {
                let Some(&entry_index) = self.filtered.get(first + slot) else {
                    break;
                };
                let entry = &entries[entry_index];
                let row = Bounds {
                    x: modal.x + 10,
                    y: rows_top + slot * ROW_HEIGHT,
                    width: modal.width.saturating_sub(20),
                    height: ROW_HEIGHT - 2,
                };
                if first + slot == self.selected {
                    surface.rect(row.x, row.y, row.width, row.height, palette.selection);
                }
                let badge_w = (entry.badge.chars().count() * 9 + 16).min(110);
                let badge = Bounds {
                    x: row.x + row.width.saturating_sub(badge_w + 6),
                    y: row.y + 6,
                    width: badge_w,
                    height: 20,
                };
                surface.rect(badge.x, badge.y, badge.width, badge.height, palette.raised);
                renderer.clipped_label(
                    surface,
                    entry.badge,
                    Bounds {
                        x: badge.x + 6,
                        y: badge.y + 1,
                        width: badge.width.saturating_sub(10),
                        height: 18,
                    },
                    palette.accent,
                );
                let text_w = row.width.saturating_sub(badge_w + 22);
                renderer.clipped_label(
                    surface,
                    &entry.title,
                    Bounds {
                        x: row.x + 10,
                        y: row.y + 3,
                        width: text_w,
                        height: 20,
                    },
                    palette.text,
                );
                renderer.clipped_label(
                    surface,
                    &entry.subtitle,
                    Bounds {
                        x: row.x + 10,
                        y: row.y + 21,
                        width: text_w,
                        height: 18,
                    },
                    palette.muted,
                );
            }
        }

        let footer = if !self.notice.is_empty() {
            self.notice.as_str()
        } else {
            "↑ ↓ navegar · Tab autocompletar · Enter aplicar/insertar · Esc cerrar"
        };
        renderer.clipped_label(
            surface,
            footer,
            Bounds {
                x: modal.x + 14,
                y: modal.y + modal.height.saturating_sub(26),
                width: modal.width.saturating_sub(28),
                height: 20,
            },
            palette.muted,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_filters_actions_fuzzily_and_triggers_tab_completion() {
        let mut palette = ActionPalette::open(Path::new("."), "powershell", "Ctrl+K".into());
        for ch in "prt".chars() {
            assert!(palette.key(Input::Text(ch)).is_none());
        }
        assert!(!palette.filtered.is_empty());
        let outcome = palette.key(Input::Text('\r')).unwrap();
        assert!(matches!(
            outcome,
            PaletteOutcome::OpenTool(View::Ports) | PaletteOutcome::InsertCommand(_)
        ));

        let mut completer = ActionPalette::open(Path::new("."), "powershell", "Ctrl+K".into());
        for ch in "mmaeterm por".chars() {
            completer.key(Input::Text(ch));
        }
        completer.key(Input::Text('\t'));
        assert!(completer.completion_entries.is_some());
        assert!(completer.input.text.contains("ports"));
    }
}
