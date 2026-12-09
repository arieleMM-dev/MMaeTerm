use crate::tools::{confirm_action, visible};
use mmaeterm_core::http::{self, Binding, Catalog, Method, Prepared, Request};
use serde_json::Value;
use std::collections::BTreeMap;
use std::error::Error;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::Read;
use std::path::PathBuf;

type ResultCode = Result<i32, Box<dyn Error>>;

const HELP: &str = "mmaeterm http init [--cwd RUTA]\n\
mmaeterm http list [--cwd RUTA] [--env NOMBRE] [--json]\n\
mmaeterm http plan|run NOMBRE [--cwd RUTA] [--env NOMBRE] [--json] [--yes solo run]\n\
mmaeterm http GET|HEAD|OPTIONS|POST|PUT|PATCH|DELETE URL [--header \"NOMBRE: VALOR\"]\n\
  [--header-env NOMBRE=VARIABLE] [--bearer-env VARIABLE] [--timeout SEGUNDOS]\n\
  [--body TEXTO | --body-json JSON | --body-file RUTA] [--json] [--yes]\n\
mmaeterm ui http";

pub fn command(args: &[OsString]) -> ResultCode {
    let Some((action, rest)) = args.split_first() else {
        println!("{HELP}");
        return Ok(0);
    };
    let action = action.to_str().ok_or(HELP)?;
    if matches!(action, "--help" | "-h") && rest.is_empty() {
        println!("{HELP}");
        return Ok(0);
    }
    if let Some(method) = Method::parse(action) {
        return direct(method, rest);
    }
    let saved = matches!(action, "plan" | "run");
    if !saved && !matches!(action, "list" | "init") {
        return Err(HELP.into());
    }
    let mut args = rest.iter();
    let name = if saved {
        Some(required(args.next())?)
    } else {
        None
    };
    let (mut cwd, mut environment) = (None, None);
    let (mut json, mut yes) = (false, false);
    while let Some(flag) = args.next() {
        match flag.to_str() {
            Some("--cwd") if cwd.is_none() => {
                cwd = Some(PathBuf::from(
                    args.next().filter(|value| !value.is_empty()).ok_or(HELP)?,
                ))
            }
            Some("--env") if environment.is_none() && action != "init" => {
                environment = Some(required(args.next())?)
            }
            Some("--json") if !json && action != "init" => json = true,
            Some("--yes") if !yes && action == "run" => yes = true,
            _ => return Err(HELP.into()),
        }
    }
    let cwd = cwd.map_or_else(std::env::current_dir, Ok)?;
    if action == "init" {
        let path = http::init(&cwd)?;
        println!("Colección HTTP creada en {}", path.display());
        return Ok(0);
    }
    let catalog = Catalog::load(&cwd)?;
    if let Some(name) = name {
        let request = catalog.prepare(name, environment)?;
        if action == "plan" {
            if json {
                println!("{}", serde_json::to_string_pretty(&request.preview)?);
            } else {
                print_lines(request.preview.lines());
            }
            return Ok(0);
        }
        return send(request, yes, json);
    }
    let report = catalog.inventory(environment)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "Entorno activo: {}",
            report.active_environment.unwrap_or("—")
        );
        println!("Entornos: {}", report.environments.join(", "));
        for request in report.requests {
            println!("{:7} {}", request.method.name(), request.name);
        }
    }
    Ok(0)
}

fn direct(method: Method, args: &[OsString]) -> ResultCode {
    let mut args = args.iter();
    let url = required(args.next())?.to_owned();
    let (mut body, mut bearer_env, mut timeout_seconds) = (None, None, None);
    let (mut json, mut yes, mut json_body) = (false, false, false);
    let mut headers = BTreeMap::new();
    while let Some(flag) = args.next() {
        match flag.to_str() {
            Some("--header" | "--header-env") => {
                let from_env = flag == "--header-env";
                let header = required(args.next())?;
                let (name, value) = header
                    .split_once(if from_env { '=' } else { ':' })
                    .ok_or(HELP)?;
                let value = if from_env {
                    Binding::Environment {
                        env: value.trim().into(),
                    }
                } else {
                    Binding::Text(value.trim().into())
                };
                if headers.insert(name.trim().into(), value).is_some() {
                    return Err("Cabecera repetida.".into());
                }
            }
            Some("--body" | "--body-file" | "--body-json") if body.is_none() => {
                let raw = args.next().ok_or(HELP)?;
                let content = if flag == "--body-file" {
                    read_body(raw)?
                } else {
                    raw.to_str()
                        .ok_or("El cuerpo HTTP debe ser texto UTF-8.")?
                        .to_owned()
                };
                if flag == "--body-json" {
                    json_body = true;
                    let parsed: Value = serde_json::from_str(&content).map_err(|error| {
                        format!(
                            "JSON del cuerpo inválido en línea {}, columna {}.",
                            error.line(),
                            error.column()
                        )
                    })?;
                    body = Some(if matches!(parsed, Value::Null | Value::String(_)) {
                        Value::String(content)
                    } else {
                        parsed
                    });
                } else {
                    body = Some(Value::String(content));
                }
            }
            Some("--bearer-env") if bearer_env.is_none() => {
                bearer_env = Some(required(args.next())?.into())
            }
            Some("--timeout") if timeout_seconds.is_none() => {
                timeout_seconds = Some(required(args.next())?.parse()?)
            }
            Some("--json") if !json => json = true,
            Some("--yes") if !yes => yes = true,
            _ => return Err(HELP.into()),
        }
    }
    if json_body
        && !headers
            .keys()
            .any(|key: &String| key.eq_ignore_ascii_case("content-type"))
    {
        headers.insert(
            "Content-Type".into(),
            Binding::Text("application/json".into()),
        );
    }
    let request = Request {
        method,
        url,
        headers,
        bearer_env,
        body,
        timeout_seconds,
    };
    send(request.direct()?, yes, json)
}

fn send(request: Prepared, yes: bool, json: bool) -> ResultCode {
    if !yes {
        if !crate::ui::interactive() {
            return Err("Usa --yes para autorizar la petición HTTP en modo no interactivo.".into());
        }
        let plan = request
            .preview
            .lines()
            .into_iter()
            .map(|line| visible(&line))
            .collect::<Vec<_>>()
            .join("\n");
        if !confirm_action(&format!("{plan}\n¿Enviar?"))? {
            return Ok(0);
        }
    }
    let report = request.send()?;
    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("{}", report.heading());
        print_lines(report.lines());
    }
    Ok(0)
}

fn print_lines(lines: impl IntoIterator<Item = String>) {
    for line in lines {
        println!("{}", visible(&line));
    }
}

fn read_body(path: &OsStr) -> Result<String, Box<dyn Error>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take(http::MAX_BODY as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > http::MAX_BODY {
        return Err("El cuerpo HTTP supera 128 KiB.".into());
    }
    Ok(String::from_utf8(bytes)?)
}

fn required(value: Option<&OsString>) -> Result<&str, Box<dyn Error>> {
    value
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty())
        .ok_or(HELP.into())
}
