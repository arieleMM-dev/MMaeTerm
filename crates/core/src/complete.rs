//! Contextual local autocompletion for commands, subcommands, flags, project scripts, and paths.

use crate::command_history::{self, fuzzy_score};
use crate::{commands, library, project, tasks, workspace};
use serde::Serialize;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

const MAX_DIR_SCAN: usize = 256;

#[derive(Clone, Debug, Serialize)]
pub struct Suggestion {
    pub value: String,
    pub insert_text: String,
    pub kind: &'static str,
    pub description: String,
    pub score: i32,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub input: String,
    pub prefix: String,
    pub token_start: usize,
    pub suggestions: Vec<Suggestion>,
}

struct ParsedLine {
    tokens_before: Vec<String>,
    prefix: String,
    token_start: usize,
    base_prefix: String,
}

pub fn complete(input: &str, cwd: &Path, shell: Option<&str>, limit: usize) -> Report {
    let limit = if limit == 0 { 20 } else { limit.min(100) };
    let parsed = parse_line(input);
    let mut candidates: Vec<Suggestion> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    let mut push = |value: String,
                    insert_text: String,
                    kind: &'static str,
                    description: String,
                    bonus: i32| {
        let Some(score) = score_candidate(&parsed.prefix, &value, &description, bonus) else {
            return;
        };
        let dedup_key = format!("{kind}:{}", insert_text.to_ascii_lowercase());
        if seen.insert(dedup_key) {
            candidates.push(Suggestion {
                value,
                insert_text,
                kind,
                description,
                score,
            });
        }
    };

    if parsed.tokens_before.is_empty() {
        complete_command_position(&parsed, cwd, shell, &mut push);
    } else {
        complete_argument_position(&parsed, cwd, &mut push);
    }

    candidates.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then(a.value.to_lowercase().cmp(&b.value.to_lowercase()))
    });
    candidates.truncate(limit);

    Report {
        input: input.to_owned(),
        prefix: parsed.prefix,
        token_start: parsed.token_start,
        suggestions: candidates,
    }
}

fn complete_command_position(
    parsed: &ParsedLine,
    cwd: &Path,
    shell: Option<&str>,
    push: &mut impl FnMut(String, String, &'static str, String, i32),
) {
    if let Ok(saved) = library::list(None, None) {
        for item in saved {
            if let Some(target_shell) = &item.shell
                && let Some(active) = shell
                && !target_shell.eq_ignore_ascii_case(active)
            {
                continue;
            }
            let kind = match item.kind {
                library::Kind::Alias => "alias",
                library::Kind::Favorite => "favorite",
                library::Kind::Snippet => "snippet",
            };
            let desc = if item.description.is_empty() {
                format!("{} · {}", item.kind.label(), item.command)
            } else {
                format!("{} · {}", item.description, item.command)
            };
            push(
                item.name,
                item.command,
                kind,
                desc,
                30 + item.uses.min(20) as i32,
            );
        }
    }

    for (cmd, desc) in [
        ("mmaeterm", "CLI y consola interactiva de MMaeTerm"),
        ("git", "Control de versiones Git"),
        ("docker", "Contenedores y Compose de Docker"),
        ("npm", "Gestor de paquetes y scripts Node"),
        ("pnpm", "Gestor rápido de paquetes Node"),
        ("yarn", "Gestor de paquetes Yarn"),
        ("cargo", "Compilación y pruebas de Rust"),
        ("node", "Entorno de ejecución Node.js"),
        ("python", "Intérprete de Python"),
        ("dotnet", "CLI de .NET"),
        ("flutter", "SDK de Flutter"),
        ("go", "Herramientas de Go"),
        ("ssh", "Sesiones remotas SSH"),
        ("code", "Abrir archivo o carpeta en VS Code"),
        ("cd", "Cambiar directorio de trabajo"),
    ] {
        push(cmd.into(), cmd.into(), "command", desc.into(), 22);
    }

    for entry in commands::catalogue(cwd) {
        let full = format!("mmaeterm {}", entry.args);
        push(
            full.clone(),
            full,
            "command",
            format!("{} · {}", entry.category, entry.description),
            12,
        );
    }

    if let Ok(history) = command_history::search(&command_history::Query {
        text: (!parsed.prefix.is_empty()).then(|| parsed.prefix.clone()),
        shell: shell.map(str::to_owned),
        limit: 15,
        ..Default::default()
    }) {
        for item in history {
            push(
                item.entry.command.clone(),
                item.entry.command.clone(),
                "history",
                format!("Historial ({}×)", item.entry.count),
                18 + item.entry.count.min(20) as i32,
            );
        }
    }

    if looks_like_path(&parsed.prefix) {
        complete_paths(parsed, cwd, false, push);
    }
}

fn complete_argument_position(
    parsed: &ParsedLine,
    cwd: &Path,
    push: &mut impl FnMut(String, String, &'static str, String, i32),
) {
    let command = parsed.tokens_before[0].to_ascii_lowercase();
    let command = command.strip_suffix(".exe").unwrap_or(&command);
    let sub1 = parsed
        .tokens_before
        .get(1)
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let prev = parsed
        .tokens_before
        .last()
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let expects_dir_only = matches!(prev.as_str(), "--cwd" | "cd" | "-c");
    let expects_path = expects_dir_only
        || matches!(
            prev.as_str(),
            "--file" | "--path" | "-f" | "code" | "type" | "cat" | "dir" | "ls" | "notepad"
        );

    if expects_path || looks_like_path(&parsed.prefix) {
        complete_paths(parsed, cwd, expects_dir_only, push);
        if expects_path {
            return;
        }
    }

    match command {
        "mmaeterm" => complete_mmaeterm(parsed, cwd, &sub1, push),
        "npm" | "pnpm" | "yarn" | "bun" => complete_node_pm(parsed, cwd, command, &sub1, push),
        "git" => complete_git(parsed, &sub1, push),
        "docker" => complete_docker(parsed, &sub1, push),
        "cargo" => complete_cargo(parsed, &sub1, push),
        _ => complete_paths(parsed, cwd, false, push),
    }
}

fn complete_mmaeterm(
    parsed: &ParsedLine,
    cwd: &Path,
    sub1: &str,
    push: &mut impl FnMut(String, String, &'static str, String, i32),
) {
    if parsed.tokens_before.len() == 1 {
        for (sub, desc) in [
            ("ui", "Abrir consola interactiva con pestañas"),
            ("ports", "Listar, inspeccionar o detener puertos"),
            ("doctor", "Diagnosticar entorno y versiones"),
            ("project", "Inspeccionar proyecto o ejecutar scripts"),
            ("tasks", "Listar, planificar, ejecutar o consultar tareas"),
            ("git", "Estado y diffs de Git local"),
            ("docker", "Contenedores, logs, métricas y Compose"),
            ("workspace", "Gestionar perfiles de workspace"),
            ("history", "Consultar o configurar historial de comandos"),
            ("snippets", "Gestionar favoritos, snippets y alias"),
            ("complete", "Autocompletado contextual"),
            ("processes", "CPU, RAM y árbol de procesos"),
            ("monitor", "Monitor en vivo de recursos"),
            ("usage", "Consultar el consumo local de Codex"),
            ("http", "Peticiones HTTP y entornos del proyecto"),
            ("health", "Disponibilidad de servicios del proyecto"),
            ("logs", "Centro de registros e informe de diagnóstico"),
            ("commands", "Explorador de comandos"),
            ("shell", "Iniciar un shell local o vía ConPTY"),
            ("probe", "Comprobar sesión ConPTY con CMD"),
            ("capabilities", "Mostrar protocolo y capacidades en JSON"),
        ] {
            push_token(parsed, sub, "subcommand", desc, 28, push);
        }
        return;
    }

    match sub1 {
        "ports" => {
            if parsed.tokens_before.len() == 2 {
                for (sub, desc) in [
                    (
                        "inspect",
                        "Inspeccionar ejecutable, propietario y argumentos",
                    ),
                    ("stop", "Detener proceso de un puerto con verificación"),
                    ("label", "Guardar etiqueta manual para un puerto"),
                    ("unlabel", "Eliminar etiqueta de un puerto"),
                ] {
                    push_token(parsed, sub, "subcommand", desc, 26, push);
                }
            }
            for (flag, desc) in [
                ("--system", "Mostrar puertos de todo Windows"),
                ("--origin", "Incluir origen Local/Docker"),
                ("--recent", "Ordenar por apertura reciente"),
                ("--details", "Mostrar ruta de ejecutable y proyecto"),
                ("--tcp", "Filtrar TCP"),
                ("--udp", "Filtrar UDP"),
                ("--pid", "Filtrar por PID"),
                ("--port", "Filtrar por puerto"),
                ("--force", "Terminación forzada (segunda opción)"),
                ("--yes", "Confirmar explícitamente"),
                ("--json", "Salida en formato JSON"),
            ] {
                push_token(parsed, flag, "flag", desc, 16, push);
            }
        }
        "project" => {
            if parsed.tokens_before.len() == 2 {
                for (sub, desc) in [
                    ("inspect", "Inspeccionar manifiestos y tecnologías"),
                    ("run", "Ejecutar un script de package.json"),
                    ("action", "Ejecutar acción sugerida del proyecto"),
                ] {
                    push_token(parsed, sub, "subcommand", desc, 26, push);
                }
            } else if parsed.tokens_before.get(2).map(String::as_str) == Some("run")
                && let Ok(info) = project::inspect_bounded(cwd, Some(cwd))
            {
                for script in info.scripts {
                    push_token(
                        parsed,
                        &script,
                        "script",
                        "Script de package.json",
                        30,
                        push,
                    );
                }
            }
            for (flag, desc) in [
                ("--cwd", "Carpeta del proyecto"),
                ("--timeout", "Tiempo máximo en segundos"),
                ("--yes", "Confirmar plan"),
                ("--json", "Salida JSON"),
            ] {
                push_token(parsed, flag, "flag", desc, 14, push);
            }
        }
        "tasks" => {
            if parsed.tokens_before.len() == 2 {
                for (sub, desc) in [
                    ("list", "Listar tareas de mmaeterm.tasks.json"),
                    ("plan", "Previsualizar plan y conflictos de puertos"),
                    ("run", "Ejecutar tarea con confirmación"),
                    ("history", "Historial de ejecuciones"),
                    ("run-info", "Detalle de una ejecución"),
                    ("cancel", "Solicitar cancelación de una ejecución activa"),
                ] {
                    push_token(parsed, sub, "subcommand", desc, 26, push);
                }
            } else if matches!(
                parsed.tokens_before.get(2).map(String::as_str),
                Some("plan" | "run")
            ) && let Ok(project_tasks) = tasks::ProjectTasks::load(cwd)
            {
                for name in project_tasks.names() {
                    push_token(
                        parsed,
                        name,
                        "task",
                        "Tarea configurada en mmaeterm.tasks.json",
                        30,
                        push,
                    );
                }
            }
            for (flag, desc) in [
                ("--cwd", "Carpeta del proyecto"),
                ("--yes", "Confirmar ejecución"),
                ("--json", "Salida JSON"),
            ] {
                push_token(parsed, flag, "flag", desc, 14, push);
            }
        }
        "workspace" => {
            if parsed.tokens_before.len() == 2 {
                for (sub, desc) in [
                    ("list", "Listar workspaces guardados"),
                    ("open", "Abrir workspace en Desktop"),
                    ("show", "Ver pestañas del workspace"),
                    ("add", "Crear nuevo workspace"),
                    ("tab-add", "Añadir pestaña a un workspace"),
                    ("export", "Exportar perfil sin secretos"),
                    ("import", "Importar perfil validado"),
                    ("remove", "Eliminar workspace"),
                ] {
                    push_token(parsed, sub, "subcommand", desc, 26, push);
                }
            } else if matches!(
                parsed.tokens_before.get(2).map(String::as_str),
                Some("open" | "show" | "remove" | "export")
            ) && let Ok(profiles) = workspace::list()
            {
                for profile in profiles {
                    push_token(
                        parsed,
                        &profile.name,
                        "task",
                        "Workspace guardado",
                        28,
                        push,
                    );
                }
            }
        }
        "history" => {
            if parsed.tokens_before.len() == 2 {
                for (sub, desc) in [
                    ("add", "Registrar comando manualmente"),
                    ("config", "Activar/desactivar historial o exclusiones"),
                    ("remove", "Eliminar entrada por ID"),
                    ("clear", "Vaciar historial con confirmación"),
                ] {
                    push_token(parsed, sub, "subcommand", desc, 26, push);
                }
            }
            for (flag, desc) in [
                ("--frequent", "Ordenar por frecuencia"),
                ("--cwd", "Filtrar por carpeta"),
                ("--shell", "Filtrar por shell"),
                ("--limit", "Límite de resultados"),
                ("--json", "Salida JSON"),
            ] {
                push_token(parsed, flag, "flag", desc, 14, push);
            }
        }
        "snippets" => {
            if parsed.tokens_before.len() == 2 {
                for (sub, desc) in [
                    ("list", "Buscar favoritos, snippets y alias"),
                    ("add", "Guardar favorito, snippet o alias"),
                    ("show", "Mostrar detalle por nombre"),
                    ("remove", "Eliminar por nombre"),
                    ("frequent", "Comandos más frecuentes"),
                ] {
                    push_token(parsed, sub, "subcommand", desc, 26, push);
                }
            }
            for (flag, desc) in [
                ("--kind", "Tipo: favorite, snippet o alias"),
                ("--desc", "Descripción breve"),
                ("--tag", "Etiqueta de organización"),
                ("--shell", "Shell preferido"),
                ("--json", "Salida JSON"),
            ] {
                push_token(parsed, flag, "flag", desc, 14, push);
            }
        }
        "docker" => {
            if parsed.tokens_before.len() == 2 {
                for (sub, desc) in [
                    ("containers", "Listar contenedores"),
                    ("inventory", "Contenedores, imágenes, redes y volúmenes"),
                    ("compose", "Planificar o controlar Docker Compose"),
                    ("logs", "Ver logs con filtros"),
                    ("stats", "Ver métricas de contenedor"),
                    ("exec", "Abrir terminal en contenedor"),
                    ("start", "Iniciar contenedor"),
                    ("stop", "Detener contenedor"),
                    ("restart", "Reiniciar contenedor"),
                ] {
                    push_token(parsed, sub, "subcommand", desc, 26, push);
                }
            }
        }
        "logs" => {
            if parsed.tokens_before.len() == 2 {
                push_token(
                    parsed,
                    "report",
                    "subcommand",
                    "Informe de diagnóstico",
                    26,
                    push,
                );
            }
            for (flag, description) in [
                ("--cwd", "Carpeta del proyecto"),
                ("--source", "Origen de registros"),
                ("--container", "Contenedor Docker"),
                ("--level", "Severidad"),
                ("--since", "Intervalo en minutos"),
                ("--session", "Identificador de sesión"),
                ("--contains", "Buscar texto"),
                ("--limit", "Máximo de líneas"),
                ("--json", "Resultado JSON"),
                ("--output", "Guardar el informe en un archivo nuevo"),
            ] {
                push_token(parsed, flag, "flag", description, 14, push);
            }
        }
        "health" => {
            if parsed.tokens_before.len() == 2 {
                for (name, description) in [
                    ("init", "Crear configuración de salud"),
                    ("plan", "Revisar las comprobaciones configuradas"),
                    ("check", "Hacer una comprobación"),
                    ("wait", "Esperar que el proyecto esté disponible"),
                    ("watch", "Monitorear y mostrar alertas"),
                ] {
                    push_token(parsed, name, "subcommand", description, 26, push);
                }
            }
            for (flag, description) in [
                ("--cwd", "Carpeta del proyecto"),
                ("--timeout", "Tiempo máximo de espera"),
                ("--samples", "Cantidad de muestras"),
                ("--json", "Salida JSON"),
            ] {
                push_token(parsed, flag, "flag", description, 14, push);
            }
        }
        "http" => {
            if parsed.tokens_before.len() == 2 {
                for (name, description) in [
                    ("init", "Crear una colección HTTP"),
                    ("list", "Listar peticiones y entornos"),
                    ("plan", "Revisar una petición guardada"),
                    ("run", "Enviar una petición guardada"),
                    ("GET", "Consultar un recurso"),
                    ("HEAD", "Consultar las cabeceras"),
                    ("OPTIONS", "Consultar las opciones"),
                    ("POST", "Enviar datos"),
                    ("PUT", "Reemplazar un recurso"),
                    ("PATCH", "Actualizar un recurso"),
                    ("DELETE", "Solicitar la eliminación de un recurso"),
                ] {
                    push_token(parsed, name, "subcommand", description, 26, push);
                }
            }
            for (flag, description) in [
                ("--cwd", "Carpeta de la colección"),
                ("--env", "Entorno de la colección"),
                ("--header", "Cabecera HTTP"),
                ("--header-env", "Cabecera desde una variable de entorno"),
                ("--bearer-env", "Token Bearer desde el entorno"),
                ("--body-json", "Cuerpo JSON"),
                ("--body-file", "Archivo del cuerpo HTTP"),
                ("--timeout", "Tiempo máximo de espera"),
                ("--json", "Salida JSON"),
                ("--yes", "Autorizar el envío"),
            ] {
                push_token(parsed, flag, "flag", description, 14, push);
            }
        }
        "usage" => {
            if parsed.tokens_before.len() == 2 {
                push_token(
                    parsed,
                    "source",
                    "subcommand",
                    "Gestionar la fuente local de Codex",
                    26,
                    push,
                );
            } else if parsed
                .tokens_before
                .get(2)
                .is_some_and(|sub| sub == "source")
            {
                for (name, description) in [
                    ("set", "Seleccionar una fuente local"),
                    ("show", "Ver la fuente seleccionada"),
                    ("clear", "Retirar la selección"),
                ] {
                    push_token(parsed, name, "subcommand", description, 26, push);
                }
            }
            for (flag, description) in [
                ("--source", "Archivo o carpeta de registros Codex"),
                ("--codex-local", "Usar la carpeta local de Codex"),
                ("--days", "Periodo: 7, 30, 90 o all"),
                ("--from", "Fecha inicial UTC"),
                ("--until", "Fecha final UTC"),
                ("--json", "Exportar datos derivados en JSON"),
                ("--csv", "Exportar datos derivados en CSV"),
            ] {
                push_token(parsed, flag, "flag", description, 14, push);
            }
        }
        "git" => {
            if parsed.tokens_before.len() == 2 {
                for (sub, desc) in [
                    ("status", "Rama, cambios y remotos saneados"),
                    ("diff", "Diff de trabajo o preparado"),
                ] {
                    push_token(parsed, sub, "subcommand", desc, 26, push);
                }
            }
            for (flag, desc) in [
                ("--staged", "Diff de cambios preparados"),
                ("--path", "Ruta de archivo en el repositorio"),
                ("--cwd", "Carpeta del repositorio"),
                ("--json", "Salida JSON"),
            ] {
                push_token(parsed, flag, "flag", desc, 14, push);
            }
        }
        _ => {
            for (flag, desc) in [
                ("--cwd", "Carpeta de trabajo"),
                ("--json", "Salida JSON"),
                ("--help", "Mostrar ayuda"),
            ] {
                push_token(parsed, flag, "flag", desc, 12, push);
            }
        }
    }
}

fn complete_node_pm(
    parsed: &ParsedLine,
    cwd: &Path,
    command: &str,
    sub1: &str,
    push: &mut impl FnMut(String, String, &'static str, String, i32),
) {
    let scripts = project::inspect_bounded(cwd, Some(cwd))
        .map(|info| info.scripts)
        .unwrap_or_default();
    if parsed.tokens_before.len() == 1 {
        for (sub, desc) in [
            ("run", "Ejecutar script de package.json"),
            ("install", "Instalar dependencias"),
            ("test", "Ejecutar suite de pruebas"),
            ("ci", "Instalación limpia desde lockfile"),
            ("outdated", "Comprobar paquetes desactualizados"),
            ("audit", "Auditar vulnerabilidades conocidas"),
        ] {
            push_token(parsed, sub, "subcommand", desc, 24, push);
        }
        if matches!(command, "pnpm" | "yarn" | "bun") {
            for script in &scripts {
                push_token(parsed, script, "script", "Script de package.json", 28, push);
            }
        }
    } else if sub1 == "run" && parsed.tokens_before.len() == 2 {
        for script in &scripts {
            push_token(parsed, script, "script", "Script de package.json", 32, push);
        }
    } else {
        complete_paths(parsed, cwd, false, push);
    }
}

fn complete_git(
    parsed: &ParsedLine,
    _sub1: &str,
    push: &mut impl FnMut(String, String, &'static str, String, i32),
) {
    if parsed.tokens_before.len() == 1 {
        for (sub, desc) in [
            ("status", "Ver cambios del árbol de trabajo"),
            ("diff", "Mostrar diferencias"),
            ("log", "Historial de commits"),
            ("branch", "Listar o gestionar ramas"),
            ("switch", "Cambiar de rama"),
            ("checkout", "Cambiar rama o restaurar archivos"),
            ("add", "Preparar archivos para commit"),
            ("commit", "Registrar cambios preparados"),
            ("pull", "Traer e integrar cambios remotos"),
            ("push", "Subir commits al remoto"),
            ("fetch", "Descargar referencias remotas"),
            ("stash", "Guardar cambios temporalmente"),
            ("restore", "Descartar o quitar cambios preparados"),
        ] {
            push_token(parsed, sub, "subcommand", desc, 26, push);
        }
    } else {
        for (flag, desc) in [
            ("--short", "Salida compacta"),
            ("--staged", "Cambios en índice"),
            ("--oneline", "Un commit por línea"),
            ("--all", "Incluir todos los cambios o ramas"),
            ("-m", "Mensaje de commit"),
        ] {
            push_token(parsed, flag, "flag", desc, 14, push);
        }
    }
}

fn complete_docker(
    parsed: &ParsedLine,
    sub1: &str,
    push: &mut impl FnMut(String, String, &'static str, String, i32),
) {
    if parsed.tokens_before.len() == 1 {
        for (sub, desc) in [
            ("ps", "Listar contenedores"),
            ("images", "Listar imágenes locales"),
            ("logs", "Ver salida de un contenedor"),
            ("exec", "Ejecutar comando en contenedor"),
            ("start", "Iniciar contenedor"),
            ("stop", "Detener contenedor"),
            ("restart", "Reiniciar contenedor"),
            ("stats", "Consumo de CPU/RAM"),
            ("compose", "Gestionar aplicaciones Compose"),
            ("network", "Redes Docker"),
            ("volume", "Volúmenes Docker"),
        ] {
            push_token(parsed, sub, "subcommand", desc, 26, push);
        }
    } else if sub1 == "compose" && parsed.tokens_before.len() == 2 {
        for (sub, desc) in [
            ("up", "Crear e iniciar servicios"),
            ("down", "Detener y eliminar contenedores y redes"),
            ("restart", "Reiniciar servicios"),
            ("ps", "Estado de servicios Compose"),
            ("logs", "Ver logs del stack"),
            ("config", "Validar configuración Compose"),
            ("build", "Construir imágenes de servicios"),
        ] {
            push_token(parsed, sub, "subcommand", desc, 26, push);
        }
    }
}

fn complete_cargo(
    parsed: &ParsedLine,
    _sub1: &str,
    push: &mut impl FnMut(String, String, &'static str, String, i32),
) {
    if parsed.tokens_before.len() == 1 {
        for (sub, desc) in [
            ("build", "Compilar proyecto o workspace"),
            ("test", "Ejecutar pruebas"),
            ("run", "Compilar y ejecutar binario"),
            ("check", "Verificar compilación rápida"),
            ("clippy", "Linter de Rust"),
            ("fmt", "Formatear código Rust"),
            ("doc", "Generar documentación"),
            ("clean", "Limpiar artefactos de compilación"),
        ] {
            push_token(parsed, sub, "subcommand", desc, 26, push);
        }
    } else {
        for (flag, desc) in [
            ("--workspace", "Todos los miembros del workspace"),
            ("--release", "Perfil optimizado"),
            ("--locked", "Respetar Cargo.lock sin cambios"),
            ("--offline", "Sin acceso a red"),
            ("--all-targets", "Incluir tests y ejemplos"),
        ] {
            push_token(parsed, flag, "flag", desc, 16, push);
        }
    }
}

fn complete_paths(
    parsed: &ParsedLine,
    cwd: &Path,
    dirs_only: bool,
    push: &mut impl FnMut(String, String, &'static str, String, i32),
) {
    let raw = parsed.prefix.trim_matches('"');
    let (dir_prefix, name_prefix) = match raw.rfind(['\\', '/']) {
        Some(pos) => (&raw[..=pos], &raw[pos + 1..]),
        None => ("", raw),
    };
    let search_dir: PathBuf = if dir_prefix.is_empty() {
        cwd.to_path_buf()
    } else {
        let candidate = Path::new(dir_prefix);
        if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            cwd.join(candidate)
        }
    };
    let Ok(entries) = fs::read_dir(&search_dir) else {
        return;
    };
    for entry in entries.take(MAX_DIR_SCAN).flatten() {
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if dirs_only && !is_dir {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name_prefix.is_empty() && fuzzy_score(name_prefix, &name).is_none() {
            continue;
        }
        let mut display = format!("{dir_prefix}{name}");
        if is_dir && !display.ends_with(['\\', '/']) {
            display.push('\\');
        }
        let formatted = if display.contains(' ') {
            format!("\"{display}\"")
        } else {
            display.clone()
        };
        let insert_text = format!("{}{formatted}", parsed.base_prefix);
        push(
            display,
            insert_text,
            "path",
            if is_dir {
                "Carpeta".into()
            } else {
                "Archivo".into()
            },
            if is_dir { 14 } else { 10 },
        );
    }
}

fn push_token(
    parsed: &ParsedLine,
    token: &str,
    kind: &'static str,
    description: &str,
    bonus: i32,
    push: &mut impl FnMut(String, String, &'static str, String, i32),
) {
    let formatted = if token.contains(' ') {
        format!("\"{token}\"")
    } else {
        token.to_owned()
    };
    let insert_text = format!("{}{formatted}", parsed.base_prefix);
    push(
        token.to_owned(),
        insert_text,
        kind,
        description.to_owned(),
        bonus,
    );
}

fn score_candidate(prefix: &str, value: &str, description: &str, bonus: i32) -> Option<i32> {
    if prefix.is_empty() {
        return Some(bonus);
    }
    if let Some(score) = fuzzy_score(prefix, value) {
        return Some(score + bonus);
    }
    fuzzy_score(prefix, description).map(|score| score + bonus / 2 - 15)
}

fn looks_like_path(prefix: &str) -> bool {
    let p = prefix.trim_start_matches('"');
    p.starts_with('.')
        || p.contains('\\')
        || p.contains('/')
        || (p.len() >= 2 && p.as_bytes()[1] == b':')
}

fn parse_line(input: &str) -> ParsedLine {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut token_start = 0usize;
    let mut in_token = false;
    let mut in_quotes = false;

    for (idx, ch) in input.char_indices() {
        if ch == '"' {
            if !in_token {
                token_start = idx;
                in_token = true;
            }
            in_quotes = !in_quotes;
            continue;
        }
        if ch.is_whitespace() && !in_quotes {
            if in_token {
                tokens.push((token_start, std::mem::take(&mut current)));
                in_token = false;
            }
        } else {
            if !in_token {
                token_start = idx;
                in_token = true;
            }
            current.push(ch);
        }
    }

    if in_token {
        let base_prefix = input[..token_start].to_owned();
        ParsedLine {
            tokens_before: tokens.into_iter().map(|(_, t)| t).collect(),
            prefix: current,
            token_start,
            base_prefix,
        }
    } else {
        ParsedLine {
            tokens_before: tokens.into_iter().map(|(_, t)| t).collect(),
            prefix: String::new(),
            token_start: input.len(),
            base_prefix: input.to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completes_mmaeterm_subcommands_and_flags() {
        let report = complete("mmaeterm por", Path::new("."), None, 10);
        assert_eq!(report.prefix, "por");
        assert!(report.suggestions.iter().any(|s| s.value == "ports"));
        let sub = complete("mmaeterm ports ins", Path::new("."), None, 10);
        assert!(
            sub.suggestions
                .iter()
                .any(|s| s.insert_text == "mmaeterm ports inspect")
        );
    }

    #[test]
    fn completes_npm_scripts_and_paths_from_project_directory() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir =
            std::env::temp_dir().join(format!("mmaeterm-complete-{}-{stamp}", std::process::id()));
        fs::create_dir_all(dir.join("src folder")).unwrap();
        fs::write(
            dir.join("package.json"),
            r#"{"name":"demo","scripts":{"dev:api":"node index.js","build":"tsc"}}"#,
        )
        .unwrap();

        let scripts = complete("npm run dev", &dir, None, 10);
        assert!(
            scripts
                .suggestions
                .iter()
                .any(|s| s.value == "dev:api" && s.kind == "script")
        );

        let paths = complete("cd src", &dir, None, 10);
        assert!(
            paths
                .suggestions
                .iter()
                .any(|s| s.insert_text == r#"cd "src folder\""# && s.kind == "path")
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
