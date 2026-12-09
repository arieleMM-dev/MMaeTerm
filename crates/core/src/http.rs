//! Project HTTP requests. Preparing a request does not start the transport.
mod transport;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv6Addr};
use std::path::{Path, PathBuf};

pub use transport::Response;

const FILE_NAME: &str = "mmaeterm.http.json";
const MAX_COLLECTION: usize = 256 * 1024;
pub const MAX_BODY: usize = 128 * 1024;
const MAX_HEADER: usize = 8 * 1024;
const MAX_HEADERS: usize = 48;

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "UPPERCASE")]
pub enum Method {
    Get,
    Head,
    Options,
    Post,
    Put,
    Patch,
    Delete,
}

impl Method {
    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_uppercase().as_str() {
            "GET" => Some(Self::Get),
            "HEAD" => Some(Self::Head),
            "OPTIONS" => Some(Self::Options),
            "POST" => Some(Self::Post),
            "PUT" => Some(Self::Put),
            "PATCH" => Some(Self::Patch),
            "DELETE" => Some(Self::Delete),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Head => "HEAD",
            Self::Options => "OPTIONS",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
        }
    }
}

#[derive(Clone, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Binding {
    Text(String),
    Environment { env: String },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub method: Method,
    pub url: String,
    #[serde(default)]
    pub headers: BTreeMap<String, Binding>,
    pub bearer_env: Option<String>,
    pub body: Option<Value>,
    pub timeout_seconds: Option<u8>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Collection {
    version: u8,
    default_environment: Option<String>,
    #[serde(default)]
    environments: BTreeMap<String, BTreeMap<String, Binding>>,
    requests: BTreeMap<String, Request>,
}

pub struct Catalog {
    pub directory: PathBuf,
    data: Collection,
}

#[derive(Serialize)]
pub struct Inventory<'a> {
    pub directory: &'a Path,
    pub environments: Vec<&'a str>,
    pub active_environment: Option<&'a str>,
    pub requests: Vec<SavedRequest<'a>>,
}

#[derive(Serialize)]
pub struct SavedRequest<'a> {
    pub name: &'a str,
    pub method: Method,
}

impl Catalog {
    pub fn load(directory: &Path) -> io::Result<Self> {
        let directory = fs::canonicalize(directory)?;
        if !directory.is_dir() {
            return Err(invalid("Indica una carpeta de proyecto."));
        }
        let file = directory
            .ancestors()
            .take(32)
            .map(|dir| dir.join(FILE_NAME))
            .find(|file| file.is_file())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "Sin colección HTTP. Crea una con mmaeterm http init.",
                )
            })?;
        let mut bytes = Vec::new();
        File::open(&file)?
            .take(MAX_COLLECTION as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > MAX_COLLECTION {
            return Err(invalid("La colección HTTP supera 256 KiB."));
        }
        let data: Collection = serde_json::from_slice(
            bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes),
        )
        .map_err(|error| {
            invalid(&format!(
                "Colección HTTP inválida en línea {}, columna {}.",
                error.line(),
                error.column()
            ))
        })?;
        if data.version != 1
            || data.requests.len() > 128
            || data.environments.len() > 24
            || data
                .requests
                .keys()
                .chain(data.environments.keys())
                .any(|name| !identifier(name))
            || data
                .default_environment
                .as_ref()
                .is_some_and(|name| !data.environments.contains_key(name))
            || data
                .environments
                .values()
                .any(|values| values.len() > 64 || values.keys().any(|name| !identifier(name)))
        {
            return Err(invalid(
                "Revisa la versión, nombres y entorno predeterminado de la colección HTTP.",
            ));
        }
        Ok(Self {
            directory: file.parent().expect("collection parent").into(),
            data,
        })
    }

    fn environment<'a>(&'a self, environment: Option<&str>) -> io::Result<Option<&'a str>> {
        if let Some(name) = environment {
            return self
                .data
                .environments
                .get_key_value(name)
                .map(|(name, _)| Some(name.as_str()))
                .ok_or_else(|| invalid("El entorno HTTP solicitado no existe."));
        }
        Ok(self
            .data
            .default_environment
            .as_deref()
            .or_else(|| self.data.environments.keys().next().map(String::as_str)))
    }

    pub fn inventory(&self, environment: Option<&str>) -> io::Result<Inventory<'_>> {
        Ok(Inventory {
            directory: &self.directory,
            environments: self.data.environments.keys().map(String::as_str).collect(),
            active_environment: self.environment(environment)?,
            requests: self
                .data
                .requests
                .iter()
                .map(|(name, request)| SavedRequest {
                    name,
                    method: request.method,
                })
                .collect(),
        })
    }

    pub fn next_environment(&self, current: Option<&str>) -> io::Result<Option<String>> {
        let current = self.environment(current)?;
        Ok(self
            .data
            .environments
            .keys()
            .find(|name| current.is_none_or(|current| name.as_str() > current))
            .or_else(|| self.data.environments.keys().next())
            .cloned())
    }

    pub fn prepare(&self, name: &str, environment: Option<&str>) -> io::Result<Prepared> {
        let request = self
            .data
            .requests
            .get(name)
            .ok_or_else(|| invalid("La petición HTTP no está en la colección."))?;
        let environment = self.environment(environment)?;
        let vars = environment.and_then(|name| self.data.environments.get(name));
        let empty = BTreeMap::new();
        request.prepare(Some(name), environment, vars.or(Some(&empty)))
    }
}

pub fn init(directory: &Path) -> io::Result<PathBuf> {
    let file = directory.join(FILE_NAME);
    let template = r#"{
  "version": 1,
  "default_environment": "local",
  "environments": {
    "local": { "base": "http://127.0.0.1:3000" },
    "test": { "base": "http://127.0.0.1:3001" }
  },
  "requests": {
    "salud": {
      "method": "GET",
      "url": "{{base}}/health",
      "headers": { "Accept": "application/json" }
    }
  }
}"#;
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&file)?;
    writeln!(output, "{template}")?;
    Ok(file)
}

#[derive(Serialize)]
pub struct Preview {
    pub name: Option<String>,
    pub environment: Option<String>,
    pub method: Method,
    pub origin: String,
    pub route: String,
    pub has_query: bool,
    pub header_names: Vec<String>,
    pub credential_variables: Vec<String>,
    pub body_bytes: usize,
    pub timeout_seconds: u8,
}

impl Preview {
    pub fn lines(&self) -> Vec<String> {
        let mut lines = vec![
            format!("{} {}{}", self.method.name(), self.origin, self.route),
            format!(
                "Entorno: {} · {} s",
                self.environment.as_deref().unwrap_or("directo"),
                self.timeout_seconds
            ),
            format!(
                "Cabeceras: {}",
                if self.header_names.is_empty() {
                    "—".into()
                } else {
                    self.header_names.join(", ")
                }
            ),
            format!(
                "Cuerpo: {} bytes · Query: {}",
                self.body_bytes,
                if self.has_query {
                    "valores ocultos"
                } else {
                    "—"
                }
            ),
        ];
        lines.extend(
            self.credential_variables
                .iter()
                .map(|key| format!("Credencial del entorno · {key}")),
        );
        lines
    }
}

enum Piece {
    Text(String),
    Environment(String),
}

pub struct Prepared {
    pub preview: Preview,
    url: String,
    headers: Vec<(String, Vec<Piece>)>,
    body: Option<String>,
}

impl Prepared {
    pub fn send(self) -> io::Result<Response> {
        transport::send(self)
    }
}

impl Request {
    pub fn direct(&self) -> io::Result<Prepared> {
        self.prepare(None, None, None)
    }

    fn prepare(
        &self,
        name: Option<&str>,
        environment: Option<&str>,
        variables: Option<&BTreeMap<String, Binding>>,
    ) -> io::Result<Prepared> {
        let url = plain(expand(&self.url, variables)?)?;
        let Destination {
            origin,
            route,
            has_query,
            protected,
            ..
        } = destination(&url)?;
        let timeout = self.timeout_seconds.unwrap_or(10);
        if !(1..=30).contains(&timeout) || self.headers.len() > MAX_HEADERS {
            return Err(invalid(
                "Usa un tiempo de espera entre 1 y 30 segundos y hasta 48 cabeceras.",
            ));
        }
        let mut seen = BTreeSet::new();
        let mut headers = Vec::new();
        for (name, value) in &self.headers {
            let normalized = name.to_ascii_lowercase();
            if !header_name(name)
                || !seen.insert(normalized.clone())
                || transport_header(&normalized)
            {
                return Err(invalid(
                    "Cabecera HTTP inválida, repetida o reservada para el transporte.",
                ));
            }
            let parts = pieces(value, variables)?;
            let secret = parts
                .iter()
                .any(|part| matches!(part, Piece::Environment(_)));
            if (credential_header(&normalized) && !secret) || (secret && !protected) {
                return Err(invalid(
                    "Usa credenciales por variable de entorno con HTTPS o loopback local.",
                ));
            }
            headers.push((name.clone(), parts));
        }
        if let Some(key) = &self.bearer_env {
            if !protected || !seen.insert("authorization".into()) {
                return Err(invalid(
                    "Bearer requiere HTTPS o loopback y una sola cabecera Authorization.",
                ));
            }
            headers.push((
                "Authorization".into(),
                vec![Piece::Text("Bearer ".into()), env_piece(key)?],
            ));
        }
        let body = match &self.body {
            None => None,
            Some(_) if matches!(self.method, Method::Get | Method::Head) => {
                return Err(invalid("GET y HEAD se envían sin cuerpo."));
            }
            Some(Value::String(text)) => Some(plain(expand(text, variables)?)?),
            Some(body) => {
                let mut body = body.clone();
                let mut budget = MAX_BODY;
                expand_json(&mut body, variables, &mut budget)?;
                if !seen.contains("content-type") {
                    headers.push((
                        "Content-Type".into(),
                        vec![Piece::Text("application/json".into())],
                    ));
                }
                Some(serde_json::to_string(&body).map_err(io::Error::other)?)
            }
        };
        if body
            .as_ref()
            .is_some_and(|body| body.len() > MAX_BODY || body.contains('\0'))
        {
            return Err(invalid(
                "El cuerpo HTTP admite texto UTF-8 de hasta 128 KiB y requiere contenido sin NUL.",
            ));
        }
        let keys: BTreeSet<_> = headers
            .iter()
            .flat_map(|(_, parts)| parts.iter())
            .filter_map(|part| {
                if let Piece::Environment(key) = part {
                    Some(key.clone())
                } else {
                    None
                }
            })
            .collect();
        if keys.len() > 16 {
            return Err(invalid(
                "Usa hasta 16 variables de credenciales por petición.",
            ));
        }
        let preview = Preview {
            name: name.map(str::to_owned),
            environment: environment.map(str::to_owned),
            method: self.method,
            origin,
            route,
            has_query,
            header_names: headers.iter().map(|(name, _)| name.clone()).collect(),
            credential_variables: keys.into_iter().collect(),
            body_bytes: body.as_ref().map_or(0, String::len),
            timeout_seconds: timeout,
        };
        Ok(Prepared {
            preview,
            url,
            headers,
            body,
        })
    }
}

fn identifier(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 48
        && name
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || b"_-".contains(&ch))
}

fn env_piece(name: &str) -> io::Result<Piece> {
    if name.len() > 128
        || !name
            .as_bytes()
            .first()
            .is_some_and(|first| first.is_ascii_alphabetic() || *first == b'_')
        || !name
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == b'_')
    {
        return Err(invalid("Nombre de variable de entorno inválido."));
    }
    Ok(Piece::Environment(name.into()))
}

fn pieces(binding: &Binding, vars: Option<&BTreeMap<String, Binding>>) -> io::Result<Vec<Piece>> {
    match binding {
        Binding::Text(text) => expand(text, vars),
        Binding::Environment { env } => Ok(vec![env_piece(env)?]),
    }
}

fn expand(text: &str, vars: Option<&BTreeMap<String, Binding>>) -> io::Result<Vec<Piece>> {
    // Arguments to the direct CLI are literal, including braces in JSON.
    let Some(vars) = vars else {
        return Ok(vec![Piece::Text(text.into())]);
    };
    let mut parts = Vec::new();
    let mut remaining = text;
    let mut length = 0;
    while let Some((prefix, trailing)) = remaining.split_once("{{") {
        let (name, suffix) = trailing
            .split_once("}}")
            .ok_or_else(|| invalid("Variable HTTP sin cierre."))?;
        let binding = vars
            .get(name)
            .ok_or_else(|| invalid("Variable HTTP sin definir en el entorno seleccionado."))?;
        parts.push(Piece::Text(prefix.into()));
        let piece = match binding {
            Binding::Text(text) => {
                length += text.len();
                Piece::Text(text.clone())
            }
            Binding::Environment { env } => env_piece(env)?,
        };
        length += prefix.len();
        if length > MAX_BODY || parts.len() > 128 {
            return Err(invalid(
                "La expansión de variables HTTP supera el tamaño admitido.",
            ));
        }
        parts.push(piece);
        remaining = suffix;
    }
    parts.push(Piece::Text(remaining.into()));
    Ok(parts)
}

fn plain(parts: Vec<Piece>) -> io::Result<String> {
    let mut text = String::new();
    for part in parts {
        let Piece::Text(part) = part else {
            return Err(invalid(
                "Las variables de credenciales se usan en cabeceras HTTP.",
            ));
        };
        text.push_str(&part);
    }
    Ok(text)
}

fn expand_json(
    value: &mut Value,
    vars: Option<&BTreeMap<String, Binding>>,
    budget: &mut usize,
) -> io::Result<()> {
    match value {
        Value::String(value) => {
            let expanded = plain(expand(value, vars)?)?;
            *budget = budget
                .checked_sub(expanded.len())
                .ok_or_else(|| invalid("La expansión del cuerpo HTTP supera 128 KiB."))?;
            *value = expanded;
        }
        Value::Array(items) => {
            for item in items {
                expand_json(item, vars, budget)?;
            }
        }
        Value::Object(items) => {
            for item in items.values_mut() {
                expand_json(item, vars, budget)?;
            }
        }
        _ => (),
    }
    Ok(())
}

struct Destination {
    origin: String,
    route: String,
    has_query: bool,
    protected: bool,
    loopback_ip: bool,
}

fn destination(url: &str) -> io::Result<Destination> {
    let unsupported =
        || invalid("Indica una URL HTTP o HTTPS absoluta, sin credenciales ni fragmento.");
    if url.len() > 4096
        || url.chars().any(|ch| {
            ch.is_control()
                || ch.is_whitespace()
                || matches!(ch, '\\' | '#' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
    {
        return Err(unsupported());
    }
    let (scheme, rest) = url.split_once("://").ok_or_else(unsupported)?;
    if !matches!(scheme, "http" | "https") {
        return Err(unsupported());
    }
    let split = rest.find(['/', '?']).unwrap_or(rest.len());
    let (authority, target) = rest.split_at(split);
    if authority.is_empty() || authority.contains('@') {
        return Err(unsupported());
    }
    let (host, port) = if let Some(ip) = authority.strip_prefix('[') {
        let (ip, suffix) = ip.split_once(']').ok_or_else(unsupported)?;
        if ip.parse::<Ipv6Addr>().is_err() {
            return Err(unsupported());
        }
        (
            ip,
            if suffix.is_empty() {
                None
            } else {
                Some(suffix.strip_prefix(':').ok_or_else(unsupported)?)
            },
        )
    } else {
        let (host, port) = authority
            .split_once(':')
            .map_or((authority, None), |(host, port)| (host, Some(port)));
        if host.is_empty()
            || !host
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b".-".contains(&byte))
        {
            return Err(unsupported());
        }
        (host, port)
    };
    if port.is_some_and(|port| {
        port.is_empty()
            || !port.bytes().all(|byte| byte.is_ascii_digit())
            || port.parse::<u16>().ok().filter(|port| *port > 0).is_none()
    }) {
        return Err(unsupported());
    }
    let route = target.split('?').next().unwrap_or_default();
    let loopback_ip = host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback());
    Ok(Destination {
        origin: format!("{scheme}://{authority}"),
        route: if route.is_empty() {
            "/".into()
        } else {
            route.into()
        },
        has_query: target.contains('?'),
        protected: scheme == "https" || loopback_ip || host.eq_ignore_ascii_case("localhost"),
        loopback_ip,
    })
}

pub(crate) fn local_health_target(url: &str) -> io::Result<()> {
    let target = destination(url)?;
    if !target.loopback_ip || target.has_query {
        return Err(invalid(
            "Usa una URL de loopback con IP local y sin parámetros de consulta.",
        ));
    }
    Ok(())
}

pub(crate) fn local_health_status(url: &str, timeout: std::time::Duration) -> io::Result<u16> {
    local_health_target(url)?;
    transport::read_status(url, timeout)
}

fn transport_header(name: &str) -> bool {
    name.starts_with("proxy-")
        || matches!(
            name,
            "host"
                | "content-length"
                | "transfer-encoding"
                | "connection"
                | "upgrade"
                | "expect"
                | "te"
                | "trailer"
        )
}

fn header_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 100
        && name
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&ch))
}

fn credential_header(name: &str) -> bool {
    matches!(
        name,
        "authorization"
            | "proxy-authorization"
            | "cookie"
            | "set-cookie"
            | "x-api-key"
            | "api-key"
            | "x-auth-token"
            | "authentication-info"
    )
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}
