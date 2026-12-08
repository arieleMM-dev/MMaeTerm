#![allow(unsafe_code)]

use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::path::Path;
use unicode_width::UnicodeWidthStr;
use winapi::um::shellapi::CommandLineToArgvW;
use winapi::um::winbase::LocalFree;

#[derive(Clone)]
pub struct Entry {
    pub category: &'static str,
    pub args: String,
    pub description: &'static str,
    pub options: &'static str,
}

pub fn catalogue(root: &Path) -> Vec<Entry> {
    let mut entries = [
        (
            "Git",
            "git status",
            "Revisa la rama, remotos y cambios.",
            "--cwd RUTA, --json",
        ),
        (
            "Git",
            "git diff",
            "Muestra el diff de trabajo.",
            "--staged, --path RUTA, --cwd RUTA, --json",
        ),
        (
            "Docker",
            "docker containers",
            "Lista los contenedores locales y sus estados.",
            "--json",
        ),
        (
            "Docker",
            "docker inventory",
            "Lista contenedores, imágenes, redes y volúmenes.",
            "--json",
        ),
        (
            "Docker",
            "docker compose plan",
            "Revisa los servicios y puertos publicados por el stack del proyecto.",
            "--cwd RUTA, --file RUTA, --json",
        ),
        (
            "npm",
            "project inspect",
            "Detecta scripts npm y tecnologías del proyecto.",
            "--cwd RUTA, --json",
        ),
        (
            "Red",
            "ports --recent",
            "Lista los puertos recientes del proyecto.",
            "--system, --port N, --pid N, --tcp, --udp, --limit N",
        ),
        (
            "Red",
            "ports inspect 3000",
            "Inspecciona ejecutable, propietario y argumentos saneados del puerto.",
            "--tcp, --udp, --pid PID, --json",
        ),
        (
            "Red",
            "ports stop 3000",
            "Detiene de forma controlada el proceso verificado que ocupa un puerto.",
            "--tcp, --udp, --pid PID, --creation-id ID, --force, --yes, --json",
        ),
        (
            "Procesos",
            "processes --sort cpu --limit 20",
            "Lista los procesos con más CPU.",
            "--sort cpu|memory|pid, --sample-ms N, --pid PID, --tree PID",
        ),
        (
            "Sistema",
            "doctor --json",
            "Consulta las herramientas y versiones del proyecto.",
            "--cwd RUTA, --json",
        ),
        (
            "Sistema",
            "workspace list",
            "Lista los workspaces guardados.",
            "--json",
        ),
        (
            "Productividad",
            "history --frequent",
            "Busca en el historial persistente o muestra comandos frecuentes.",
            "[BUSQUEDA], --cwd RUTA, --shell SHELL, --frequent, --limit N, --json",
        ),
        (
            "Productividad",
            "snippets list",
            "Lista favoritos, snippets y alias guardados.",
            "[BUSQUEDA], --kind favorite|snippet|alias, --json",
        ),
        (
            "Productividad",
            "complete \"mmaeterm \"",
            "Sugiere comandos, subcomandos, scripts y rutas contextuales.",
            "--cwd RUTA, --shell SHELL, --limit N, --json",
        ),
    ]
    .into_iter()
    .map(|(category, args, description, options)| Entry {
        category,
        args: args.into(),
        description,
        options,
    })
    .collect::<Vec<_>>();
    if let Ok(project) = crate::project::inspect_bounded(root, Some(root)) {
        entries.extend(
            project
                .scripts
                .into_iter()
                .filter(|script| {
                    !script.is_empty()
                        && script
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || b"-_:.@/".contains(&byte))
                })
                .map(|script| Entry {
                    category: "npm",
                    args: format!("project run {script}"),
                    description: "Prepara un script npm del proyecto con su plan de ejecución.",
                    options: "--cwd RUTA, --timeout SEGUNDOS",
                }),
        );
    }
    entries
}

impl Entry {
    pub fn matches(&self, query: &str) -> bool {
        let searchable = format!("{} {} {}", self.category, self.args, self.description);
        crate::command_history::fuzzy_score(query, &searchable).is_some()
    }

    pub fn score(&self, query: &str) -> Option<i32> {
        let searchable = format!("{} {} {}", self.category, self.args, self.description);
        crate::command_history::fuzzy_score(query, &searchable)
    }
}

pub struct Input {
    pub text: String,
    cursor: usize,
}

impl Input {
    pub fn new(text: String) -> Self {
        Self {
            cursor: text.len(),
            text,
        }
    }

    pub fn key(&mut self, key: u16, ch: Option<char>) -> bool {
        let previous = self.text[..self.cursor]
            .char_indices()
            .next_back()
            .map_or(self.cursor, |(i, _)| i);
        let next = self.text[self.cursor..]
            .chars()
            .next()
            .map_or(self.cursor, |ch| self.cursor + ch.len_utf8());
        match key {
            0x25 => self.cursor = previous,
            0x27 => self.cursor = next,
            0x24 => self.cursor = 0,
            0x23 => self.cursor = self.text.len(),
            0x08 => {
                self.text.drain(previous..self.cursor);
                self.cursor = previous;
            }
            0x2e => {
                self.text.drain(self.cursor..next);
            }
            _ => {
                let Some(ch) = ch.filter(|ch| !ch.is_control()) else {
                    return false;
                };
                if self.text.len() + ch.len_utf8() > 512 {
                    return false;
                }
                self.text.insert(self.cursor, ch);
                self.cursor += ch.len_utf8();
            }
        }
        true
    }

    pub fn display(&self, width: usize) -> String {
        let before = &self.text[..self.cursor];
        let start = before
            .char_indices()
            .find(|(index, _)| before[*index..].width() < width)
            .map_or(self.cursor, |(index, _)| index);
        format!(
            "{}{}│{}",
            if start > 0 { "…" } else { "" },
            &before[start..],
            &self.text[self.cursor..]
        )
    }
}
pub fn command_args(text: &str) -> io::Result<Vec<OsString>> {
    if text.contains('\0') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Los argumentos contienen un carácter nulo.",
        ));
    }
    let line = format!("mmaeterm {text}")
        .encode_utf16()
        .chain([0])
        .collect::<Vec<_>>();
    let mut count = 0;
    // SAFETY: The argument list and its terminated strings live until LocalFree.
    unsafe {
        let list = CommandLineToArgvW(line.as_ptr(), &mut count);
        if list.is_null() {
            return Err(io::Error::last_os_error());
        }
        let values = std::slice::from_raw_parts(list, count as usize)
            .iter()
            .skip(1)
            .map(|&arg| {
                let length = (0..).find(|&i| *arg.add(i) == 0).unwrap();
                OsString::from_wide(std::slice::from_raw_parts(arg, length))
            })
            .collect();
        LocalFree(list.cast());
        Ok(values)
    }
}
