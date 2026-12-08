use mmaeterm_core::{command_history, complete, keybindings, library};
use std::env;
use std::error::Error;
use std::ffi::OsString;
use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;

type ResultCode = Result<i32, Box<dyn Error>>;

const HISTORY_HELP: &str = "mmaeterm history [BUSQUEDA] [--cwd RUTA] [--shell SHELL] [--frequent] [--limit N] [--json]\n  mmaeterm history add COMANDO [--cwd RUTA] [--shell SHELL] [--json]\n  mmaeterm history remove ID\n  mmaeterm history clear [--yes]\n  mmaeterm history config [--enable | --disable] [--leading-space on|off] [--exclude-add PATRON] [--exclude-remove PATRON] [--palette ATAJO] [--json]";

const SNIPPETS_HELP: &str = "mmaeterm snippets list [BUSQUEDA] [--kind favorite|snippet|alias] [--json]\n  mmaeterm snippets add NOMBRE COMANDO [--kind favorite|snippet|alias] [--desc TEXTO] [--tag TAG] [--shell SHELL] [--json]\n  mmaeterm snippets show NOMBRE [--json]\n  mmaeterm snippets remove NOMBRE\n  mmaeterm snippets frequent [--cwd RUTA] [--limit N] [--json]";

const COMPLETE_HELP: &str =
    "mmaeterm complete TEXTO [--cwd RUTA] [--shell SHELL] [--limit N] [--json]";

pub fn history(args: &[OsString]) -> ResultCode {
    if let Some((first, rest)) = args.split_first() {
        match first.to_str() {
            Some("--help" | "-h") => {
                println!("{HISTORY_HELP}");
                return Ok(0);
            }
            Some("add") => return history_add(rest),
            Some("remove") => return history_remove(rest),
            Some("clear") => return history_clear(rest),
            Some("config") => return history_config(rest),
            _ => (),
        }
    }
    let mut query = command_history::Query::default();
    let mut json = false;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let arg = arg.to_str().unwrap_or("");
        match arg {
            "--json" if !json => json = true,
            "--frequent" if !query.frequent => query.frequent = true,
            "--cwd" if query.cwd.is_none() => {
                let Some(path) = iter
                    .next()
                    .filter(|v| !v.is_empty() && !v.to_string_lossy().starts_with("--"))
                else {
                    return bad("Usa --cwd seguido de una carpeta.");
                };
                query.cwd = Some(PathBuf::from(path));
            }
            "--shell" if query.shell.is_none() => {
                let Some(shell) = iter
                    .next()
                    .and_then(|v| v.to_str())
                    .filter(|v| !v.is_empty() && !v.starts_with("--"))
                else {
                    return bad("Usa --shell con cmd, powershell, pwsh o wsl.");
                };
                query.shell = Some(shell.to_owned());
            }
            "--limit" if query.limit == 0 => {
                let Some(limit) = iter
                    .next()
                    .and_then(|v| v.to_str())
                    .and_then(|v| v.parse::<usize>().ok())
                    .filter(|n| (1..=2000).contains(n))
                else {
                    return bad("Usa --limit con un número de 1 a 2000.");
                };
                query.limit = limit;
            }
            _ if !arg.starts_with("--") && query.text.is_none() => {
                query.text = Some(arg.to_owned());
            }
            _ => return bad(&format!("Argumento inválido.\n{HISTORY_HELP}")),
        }
    }
    let matches = command_history::search(&query)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&matches)?);
    } else if matches.is_empty() {
        println!("No hay entradas en el historial para esos criterios.");
    } else {
        println!("{:>5}  {:>4}  {:<10}  COMANDO", "ID", "USOS", "SHELL");
        for item in &matches {
            println!(
                "{:>5}  {:>4}  {:<10}  {}",
                item.entry.id,
                item.entry.count,
                item.entry.shell.as_deref().unwrap_or("—"),
                visible(&item.entry.command)
            );
        }
    }
    Ok(0)
}

fn history_add(args: &[OsString]) -> ResultCode {
    let mut command: Option<String> = None;
    let mut cwd: Option<PathBuf> = None;
    let mut shell: Option<String> = None;
    let mut json = false;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let arg = arg.to_str().unwrap_or("");
        match arg {
            "--json" if !json => json = true,
            "--cwd" if cwd.is_none() => {
                let Some(path) = iter.next().filter(|v| !v.is_empty()) else {
                    return bad("Usa --cwd seguido de una carpeta.");
                };
                cwd = Some(PathBuf::from(path));
            }
            "--shell" if shell.is_none() => {
                let Some(value) = iter.next().and_then(|v| v.to_str()) else {
                    return bad("Usa --shell seguido del nombre del shell.");
                };
                shell = Some(value.to_owned());
            }
            _ if command.is_none() => command = Some(arg.to_owned()),
            _ => return bad("Uso: mmaeterm history add COMANDO [--cwd RUTA] [--shell SHELL]"),
        }
    }
    let Some(command) = command else {
        return bad("Indica el comando a registrar.");
    };
    let cwd = match cwd {
        Some(path) => Some(path),
        None => env::current_dir().ok(),
    };
    let outcome = command_history::record(&command, cwd.as_deref(), shell.as_deref())?;
    if json {
        println!("{}", serde_json::to_string_pretty(&outcome)?);
    } else if let Some(entry) = outcome.entry {
        println!(
            "Historial guardado (#{} · {}×): {}",
            entry.id,
            entry.count,
            visible(&entry.command)
        );
    } else {
        println!(
            "No registrado en el historial ({}).",
            outcome.skipped_reason.unwrap_or("omitido")
        );
    }
    Ok(0)
}

fn history_remove(args: &[OsString]) -> ResultCode {
    let [id] = args else {
        return bad("Uso: mmaeterm history remove ID");
    };
    let Some(id) = id.to_str().and_then(|s| s.parse::<u64>().ok()) else {
        return bad("Indica un ID numérico válido.");
    };
    if command_history::remove(id)? {
        println!("Entrada #{id} eliminada del historial.");
        Ok(0)
    } else {
        eprintln!("MMaeTerm: no existe la entrada #{id}.");
        Ok(1)
    }
}

fn history_clear(args: &[OsString]) -> ResultCode {
    let yes = match args {
        [] => false,
        [flag] if flag == "--yes" => true,
        _ => return bad("Uso: mmaeterm history clear [--yes]"),
    };
    if !yes {
        if !io::stdin().is_terminal() {
            return bad("Usa --yes para confirmar el borrado del historial.");
        }
        print!("¿Borrar todo el historial de comandos guardado? [s/N] ");
        io::stdout().flush()?;
        let mut answer = String::new();
        io::stdin().read_line(&mut answer)?;
        if !matches!(
            answer.trim().to_ascii_lowercase().as_str(),
            "s" | "si" | "sí"
        ) {
            println!("Operación cancelada.");
            return Ok(0);
        }
    }
    let count = command_history::clear()?;
    println!("Historial vaciado ({count} entradas eliminadas).");
    Ok(0)
}

fn history_config(args: &[OsString]) -> ResultCode {
    let mut settings = command_history::load_settings()?;
    let mut shortcuts = keybindings::load();
    let mut changed_history = false;
    let mut changed_shortcuts = false;
    let mut json = false;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let arg = arg.to_str().unwrap_or("");
        match arg {
            "--json" if !json => json = true,
            "--enable" => {
                settings.enabled = true;
                changed_history = true;
            }
            "--disable" => {
                settings.enabled = false;
                changed_history = true;
            }
            "--leading-space" => match iter.next().and_then(|v| v.to_str()) {
                Some("on" | "true") => {
                    settings.ignore_leading_space = true;
                    changed_history = true;
                }
                Some("off" | "false") => {
                    settings.ignore_leading_space = false;
                    changed_history = true;
                }
                _ => return bad("Usa --leading-space on|off."),
            },
            "--exclude-add" => {
                let Some(pattern) = iter
                    .next()
                    .and_then(|v| v.to_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return bad("Usa --exclude-add seguido de un patrón.");
                };
                if !settings
                    .ignore_patterns
                    .iter()
                    .any(|p| p.eq_ignore_ascii_case(pattern))
                {
                    settings.ignore_patterns.push(pattern.to_owned());
                }
                changed_history = true;
            }
            "--exclude-remove" => {
                let Some(pattern) = iter.next().and_then(|v| v.to_str()).map(str::trim) else {
                    return bad("Usa --exclude-remove seguido de un patrón.");
                };
                settings
                    .ignore_patterns
                    .retain(|p| !p.eq_ignore_ascii_case(pattern));
                changed_history = true;
            }
            "--palette" => {
                let Some(spec) = iter.next().and_then(|v| v.to_str()) else {
                    return bad("Usa --palette ATAJO (por ejemplo: Ctrl+K o Ctrl+Shift+P).");
                };
                match keybindings::Shortcut::parse(spec) {
                    Ok(shortcut) => {
                        shortcuts.palette = shortcut;
                        changed_shortcuts = true;
                    }
                    Err(error) => return bad(&error.to_string()),
                }
            }
            _ => return bad(&format!("Opción inválida.\n{HISTORY_HELP}")),
        }
    }
    if changed_history {
        command_history::save_settings(&settings)?;
    }
    if changed_shortcuts {
        keybindings::save(&shortcuts)?;
    }
    if json {
        let payload = serde_json::json!({
            "history": settings,
            "palette_shortcut": shortcuts.palette.display(),
        });
        println!("{}", serde_json::to_string_pretty(&payload)?);
    } else {
        println!(
            "Historial: {} · Ignorar espacio inicial: {} · Filtro secretos: {}",
            if settings.enabled {
                "activo"
            } else {
                "pausado (opt-out)"
            },
            if settings.ignore_leading_space {
                "sí"
            } else {
                "no"
            },
            if settings.ignore_secrets { "sí" } else { "no" }
        );
        println!("Atajo paleta global: {}", shortcuts.palette.display());
        if settings.ignore_patterns.is_empty() {
            println!("Patrones excluidos: (ninguno)");
        } else {
            println!(
                "Patrones excluidos: {}",
                settings.ignore_patterns.join(", ")
            );
        }
    }
    Ok(0)
}

pub fn snippets(args: &[OsString]) -> ResultCode {
    let Some((action, rest)) = args.split_first() else {
        return snippets_list(&[]);
    };
    match action.to_str() {
        Some("--help" | "-h") => {
            println!("{SNIPPETS_HELP}");
            Ok(0)
        }
        Some("list") => snippets_list(rest),
        Some("add") => snippets_add(rest),
        Some("show") => snippets_show(rest),
        Some("remove") => snippets_remove(rest),
        Some("frequent") => snippets_frequent(rest),
        _ => bad(&format!("Subcomando desconocido.\n{SNIPPETS_HELP}")),
    }
}

fn snippets_list(args: &[OsString]) -> ResultCode {
    let mut query = None;
    let mut kind = None;
    let mut json = false;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let arg = arg.to_str().unwrap_or("");
        match arg {
            "--json" if !json => json = true,
            "--kind" if kind.is_none() => {
                kind = iter
                    .next()
                    .and_then(|v| v.to_str())
                    .and_then(library::Kind::parse);
                if kind.is_none() {
                    return bad("Usa --kind favorite|snippet|alias.");
                }
            }
            _ if !arg.starts_with("--") && query.is_none() => query = Some(arg.to_owned()),
            _ => return bad(&format!("Argumento inválido.\n{SNIPPETS_HELP}")),
        }
    }
    let items = library::list(kind, query.as_deref())?;
    if json {
        println!("{}", serde_json::to_string_pretty(&items)?);
    } else if items.is_empty() {
        println!("No hay favoritos, snippets ni alias guardados.");
    } else {
        println!("{:<18}  {:<10}  COMANDO", "NOMBRE", "TIPO");
        for item in &items {
            println!(
                "{:<18}  {:<10}  {}",
                visible(&item.name),
                item.kind.label(),
                visible(&item.command)
            );
            if !item.description.is_empty() {
                println!(
                    "                              {}",
                    visible(&item.description)
                );
            }
        }
    }
    Ok(0)
}

fn snippets_add(args: &[OsString]) -> ResultCode {
    let mut name: Option<String> = None;
    let mut command: Option<String> = None;
    let mut kind = library::Kind::Snippet;
    let mut desc = String::new();
    let mut tags = Vec::new();
    let mut shell = None;
    let mut json = false;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let arg = arg.to_str().unwrap_or("");
        match arg {
            "--json" if !json => json = true,
            "--kind" => {
                let Some(parsed) = iter
                    .next()
                    .and_then(|v| v.to_str())
                    .and_then(library::Kind::parse)
                else {
                    return bad("Usa --kind favorite|snippet|alias.");
                };
                kind = parsed;
            }
            "--desc" => {
                let Some(value) = iter.next().and_then(|v| v.to_str()) else {
                    return bad("Usa --desc seguido de texto.");
                };
                desc = value.to_owned();
            }
            "--tag" => {
                let Some(value) = iter.next().and_then(|v| v.to_str()) else {
                    return bad("Usa --tag seguido de una etiqueta.");
                };
                tags.push(value.to_owned());
            }
            "--shell" if shell.is_none() => {
                let Some(value) = iter.next().and_then(|v| v.to_str()) else {
                    return bad("Usa --shell con cmd, powershell, pwsh o wsl.");
                };
                shell = Some(value.to_owned());
            }
            _ if name.is_none() && !arg.starts_with("--") => name = Some(arg.to_owned()),
            _ if command.is_none() => command = Some(arg.to_owned()),
            _ => return bad(&format!("Argumento inválido.\n{SNIPPETS_HELP}")),
        }
    }
    let (Some(name), Some(command)) = (name, command) else {
        return bad("Uso: mmaeterm snippets add NOMBRE COMANDO [--kind favorite|snippet|alias]");
    };
    let item = match library::save(&name, kind, &command, &desc, tags, shell) {
        Ok(item) => item,
        Err(error) if error.kind() == io::ErrorKind::InvalidInput => {
            return bad(&error.to_string());
        }
        Err(error) => return Err(error.into()),
    };
    if json {
        println!("{}", serde_json::to_string_pretty(&item)?);
    } else {
        println!(
            "{} guardado: {} -> {}",
            item.kind.label(),
            visible(&item.name),
            visible(&item.command)
        );
    }
    Ok(0)
}

fn snippets_show(args: &[OsString]) -> ResultCode {
    let (name, json) = match args {
        [name] => (name, false),
        [name, flag] if flag == "--json" => (name, true),
        _ => return bad("Uso: mmaeterm snippets show NOMBRE [--json]"),
    };
    let Some(name) = name.to_str() else {
        return bad("Nombre inválido.");
    };
    let Some(item) = library::get(name)? else {
        eprintln!("MMaeTerm: no se encontró «{name}».");
        return Ok(1);
    };
    if json {
        println!("{}", serde_json::to_string_pretty(&item)?);
    } else {
        println!("{} ({})", visible(&item.name), item.kind.label());
        println!("  Comando:     {}", visible(&item.command));
        if !item.description.is_empty() {
            println!("  Descripción: {}", visible(&item.description));
        }
        if !item.tags.is_empty() {
            println!("  Etiquetas:   {}", item.tags.join(", "));
        }
        if let Some(shell) = &item.shell {
            println!("  Shell:       {shell}");
        }
        println!("  Usos:        {}", item.uses);
    }
    Ok(0)
}

fn snippets_remove(args: &[OsString]) -> ResultCode {
    let [name] = args else {
        return bad("Uso: mmaeterm snippets remove NOMBRE");
    };
    let Some(name) = name.to_str() else {
        return bad("Nombre inválido.");
    };
    if library::remove(name)? {
        println!("Elemento eliminado: {}", visible(name));
        Ok(0)
    } else {
        eprintln!("MMaeTerm: no existe «{}».", visible(name));
        Ok(1)
    }
}

fn snippets_frequent(args: &[OsString]) -> ResultCode {
    let mut cwd = None;
    let mut limit = 15;
    let mut has_limit = false;
    let mut json = false;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let arg = arg.to_str().unwrap_or("");
        match arg {
            "--json" if !json => json = true,
            "--cwd" if cwd.is_none() => {
                let Some(path) = iter.next().filter(|v| !v.is_empty()) else {
                    return bad("Usa --cwd seguido de una carpeta.");
                };
                cwd = Some(PathBuf::from(path));
            }
            "--limit" if !has_limit => {
                let Some(value) = iter
                    .next()
                    .and_then(|v| v.to_str())
                    .and_then(|s| s.parse::<usize>().ok())
                    .filter(|n| (1..=100).contains(n))
                else {
                    return bad("Usa --limit de 1 a 100.");
                };
                limit = value;
                has_limit = true;
            }
            _ => return bad(&format!("Argumento inválido.\n{SNIPPETS_HELP}")),
        }
    }
    let items = library::frequent(cwd.as_deref(), limit)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&items)?);
    } else if items.is_empty() {
        println!("Todavía no hay comandos frecuentes registrados.");
    } else {
        println!("{:>4}  {:<10}  COMANDO", "USOS", "ORIGEN");
        for item in &items {
            println!(
                "{:>4}  {:<10}  {}",
                item.uses,
                item.source,
                visible(&item.command)
            );
        }
    }
    Ok(0)
}

pub fn complete_cmd(args: &[OsString]) -> ResultCode {
    if args == ["--help"] || args == ["-h"] {
        println!("{COMPLETE_HELP}");
        return Ok(0);
    }
    let mut input: Option<String> = None;
    let mut cwd: Option<PathBuf> = None;
    let mut shell: Option<String> = None;
    let mut limit = 20;
    let mut has_limit = false;
    let mut json = false;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let arg = arg.to_str().unwrap_or("");
        match arg {
            "--json" if !json => json = true,
            "--cwd" if cwd.is_none() => {
                let Some(path) = iter.next().filter(|v| !v.is_empty()) else {
                    return bad("Usa --cwd seguido de una carpeta.");
                };
                cwd = Some(PathBuf::from(path));
            }
            "--shell" if shell.is_none() => {
                let Some(value) = iter.next().and_then(|v| v.to_str()) else {
                    return bad("Usa --shell seguido de un shell.");
                };
                shell = Some(value.to_owned());
            }
            "--limit" if !has_limit => {
                let Some(value) = iter
                    .next()
                    .and_then(|v| v.to_str())
                    .and_then(|s| s.parse::<usize>().ok())
                    .filter(|n| (1..=100).contains(n))
                else {
                    return bad("Usa --limit de 1 a 100.");
                };
                limit = value;
                has_limit = true;
            }
            _ if input.is_none() => input = Some(arg.to_owned()),
            _ => return bad(&format!("Argumento inválido.\n{COMPLETE_HELP}")),
        }
    }
    let text = input.unwrap_or_default();
    let cwd = match cwd {
        Some(path) => path,
        None => env::current_dir()?,
    };
    let report = complete::complete(&text, &cwd, shell.as_deref(), limit);
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else if report.suggestions.is_empty() {
        println!("Sin sugerencias contextuales.");
    } else {
        println!("{:<11}  {:<28}  DESCRIPCIÓN", "TIPO", "SUGERENCIA");
        for item in &report.suggestions {
            println!(
                "{:<11}  {:<28}  {}",
                item.kind,
                visible(&item.value),
                visible(&item.description)
            );
        }
    }
    Ok(0)
}

fn bad(message: &str) -> ResultCode {
    eprintln!("MMaeTerm: {message}");
    Ok(2)
}

fn visible(text: &str) -> String {
    text.chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect()
}
