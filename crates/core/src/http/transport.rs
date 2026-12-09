use super::{MAX_HEADER, Method, Piece, Prepared, credential_header, invalid};
use crate::local_command;
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::env;
use std::io;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

const MAX_RESPONSE: usize = 1024 * 1024;
const MAX_METADATA: usize = 16 * 1024;
const BODY_PREVIEW_CHARS: usize = 16 * 1024;
const HIDDEN: &str = "[oculto]";

#[derive(Serialize)]
pub struct Response {
    pub method: Method,
    pub origin: String,
    pub status: u16,
    pub category: &'static str,
    pub duration_ms: u64,
    pub headers: BTreeMap<String, Vec<String>>,
    pub body_type: &'static str,
    pub body_bytes: usize,
    pub body: Option<Value>,
}

impl Response {
    pub fn heading(&self) -> String {
        let category = match self.category {
            "success" => "Correcta",
            "redirect" => "Redirección",
            "client_error" => "Error de petición",
            "server_error" => "Error de servidor",
            _ => "Informativa",
        };
        format!(
            "HTTP {} · {category} · {} ms",
            self.status, self.duration_ms
        )
    }

    pub fn lines(&self) -> Vec<String> {
        let mut lines = vec![
            format!(
                "{} {} · {} bytes",
                self.method.name(),
                self.origin,
                self.body_bytes
            ),
            "CABECERAS".into(),
        ];
        lines.extend(
            self.headers.iter().flat_map(|(name, values)| {
                values.iter().map(move |value| format!("{name}: {value}"))
            }),
        );
        lines.push(String::new());
        lines.push("CUERPO".into());
        let text = match &self.body {
            Some(Value::String(text)) if self.body_type == "text" => text.clone(),
            Some(body) => serde_json::to_string_pretty(body).unwrap_or_default(),
            None if self.body_type == "binary" => "Contenido binario.".into(),
            None => "Sin cuerpo.".into(),
        };
        let preview: String = text.chars().take(BODY_PREVIEW_CHARS).collect();
        lines.extend(preview.lines().map(str::to_owned));
        if preview.len() < text.len() {
            lines.push(
                "Vista previa recortada. Usa --json para leer el cuerpo textual completo.".into(),
            );
        }
        lines
    }
}

fn curl_command(timeout: Duration) -> io::Result<Command> {
    let directory = env::var_os("SystemRoot")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .map(|path| path.join("System32"))
        .ok_or_else(|| io::Error::other("No se encontró System32."))?;
    let curl = directory.join("curl.exe");
    if !curl.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "El cliente HTTP requiere curl.exe de Windows.",
        ));
    }

    let mut command = Command::new(&curl);
    command
        .current_dir(directory)
        .env_remove("SSLKEYLOGFILE")
        .env_remove("QLOGDIR")
        .env_remove("CURL_CA_BUNDLE")
        .env_remove("SSL_CERT_FILE")
        .env_remove("SSL_CERT_DIR")
        .args([
            "--disable",
            "--silent",
            "--globoff",
            "--noproxy",
            "*",
            "--proto",
            "=http,https",
            "--connect-timeout",
            "5",
            "--max-time",
            &format!("{:.3}", timeout.as_secs_f64().max(0.001)),
            "--max-filesize",
            &MAX_RESPONSE.to_string(),
        ]);
    Ok(command)
}

pub(super) fn read_status(url: &str, timeout: Duration) -> io::Result<u16> {
    let output = local_command::capture(
        curl_command(timeout)?.args([
            "--output",
            "NUL",
            "--write-out",
            "%{response_code}",
            "--url",
            url,
        ]),
        timeout + Duration::from_millis(300),
        16,
    )?;
    if !output.status.success() {
        return Err(transport_error(output.status.code()));
    }
    std::str::from_utf8(&output.stdout)
        .ok()
        .and_then(|status| status.trim().parse().ok())
        .filter(|status| (100..=599).contains(status))
        .ok_or_else(|| io::Error::other("curl no devolvió un estado HTTP válido."))
}

pub(super) fn send(request: Prepared) -> io::Result<Response> {
    let timeout = Duration::from_secs(u64::from(request.preview.timeout_seconds));
    let mut command = curl_command(timeout)?;
    let mut secrets = Vec::new();
    let mut config = String::new();
    option(&mut config, "url", &request.url);
    option(&mut config, "request", request.preview.method.name());
    for (name, parts) in request.headers {
        let mut value = String::new();
        for part in parts {
            match part {
                Piece::Text(text) => value.push_str(&text),
                Piece::Environment(key) => {
                    let secret = env::var(&key)
                        .ok()
                        .filter(|secret| !secret.is_empty())
                        .ok_or_else(|| {
                            invalid(&format!("La variable de entorno {key} necesita un valor."))
                        })?;
                    if secret.len() > MAX_HEADER || !valid_header_value(&secret) {
                        return Err(invalid(
                            "La credencial supera el tamaño admitido o contiene caracteres de control.",
                        ));
                    }
                    value.push_str(&secret);
                    secrets.push(secret);
                }
            }
            if value.len() > MAX_HEADER {
                return Err(invalid("Una cabecera HTTP supera 8 KiB."));
            }
        }
        if !valid_header_value(&value) {
            return Err(invalid("Una cabecera HTTP contiene caracteres de control."));
        }
        let header = if value.is_empty() {
            format!("{name};")
        } else {
            format!("{name}: {value}")
        };
        option(&mut config, "header", &header);
    }
    if let Some(body) = &request.body {
        option(&mut config, "data-raw", body);
    }

    command.args([
        "--write-out",
        r"%{stderr}%{response_code} %{time_total}\n%{header_json}",
    ]);
    if request.preview.method == Method::Head {
        command.args(["--head", "--output", "NUL"]);
    }
    let output = local_command::capture_input(
        command.args(["--config", "-"]),
        timeout + Duration::from_secs(2),
        MAX_RESPONSE,
        Some(config.into_bytes()),
    )?;
    if output.stderr.len() > MAX_METADATA {
        return Err(io::Error::other(
            "Las cabeceras de respuesta superan 16 KiB.",
        ));
    }
    if !output.status.success() {
        return Err(transport_error(output.status.code()));
    }
    secrets
        .sort_unstable_by(|left, right| right.len().cmp(&left.len()).then_with(|| left.cmp(right)));
    secrets.dedup();
    response(
        request.preview.method,
        request.preview.origin,
        output.stdout,
        &output.stderr,
        &secrets,
    )
}

fn option(config: &mut String, name: &str, value: &str) {
    config.push_str(name);
    config.push_str(" = \"");
    for ch in value.chars() {
        match ch {
            '\\' => config.push_str("\\\\"),
            '"' => config.push_str("\\\""),
            '\n' => config.push_str("\\n"),
            '\r' => config.push_str("\\r"),
            '\t' => config.push_str("\\t"),
            '\x0b' => config.push_str("\\v"),
            _ => config.push(ch),
        }
    }
    config.push_str("\"\n");
}

fn valid_header_value(value: &str) -> bool {
    value.chars().all(|ch| !ch.is_control() || ch == '\t')
}

fn transport_error(code: Option<i32>) -> io::Error {
    let (kind, message) = match code {
        Some(6) => (io::ErrorKind::NotFound, "No se pudo resolver el servidor."),
        Some(7) => (
            io::ErrorKind::ConnectionRefused,
            "No se pudo conectar. Comprueba host, puerto y que el servicio esté iniciado.",
        ),
        Some(28) => (
            io::ErrorKind::TimedOut,
            "La petición HTTP agotó su tiempo de espera.",
        ),
        Some(35 | 51 | 58 | 59 | 60 | 77 | 83 | 90 | 91) => (
            io::ErrorKind::PermissionDenied,
            "Falló la verificación TLS. Revisa el certificado del servidor.",
        ),
        Some(63) => (
            io::ErrorKind::InvalidData,
            "El cuerpo de la respuesta supera 1 MiB.",
        ),
        Some(52 | 55 | 56) => (
            io::ErrorKind::ConnectionAborted,
            "El servidor cerró la conexión antes de completar la respuesta.",
        ),
        _ => (
            io::ErrorKind::Other,
            "No se pudo completar la petición con curl de Windows.",
        ),
    };
    io::Error::new(kind, message)
}

fn response(
    method: Method,
    origin: String,
    bytes: Vec<u8>,
    metadata: &[u8],
    secrets: &[String],
) -> io::Result<Response> {
    let malformed = || io::Error::other("curl no devolvió metadatos HTTP compatibles.");
    let metadata = std::str::from_utf8(metadata).map_err(|_| malformed())?;
    let (values, headers) = metadata.split_once('\n').ok_or_else(malformed)?;
    let (code, elapsed) = values.split_once(' ').ok_or_else(malformed)?;
    let status: u16 = code
        .parse()
        .ok()
        .filter(|status| (100..=599).contains(status))
        .ok_or_else(malformed)?;
    let duration = elapsed
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|number| number.is_finite() && (0.0..=60.0).contains(number))
        .ok_or_else(malformed)?;
    let mut headers: BTreeMap<String, Vec<String>> =
        serde_json::from_str(headers).map_err(|_| malformed())?;
    for (name, values) in &mut headers {
        for value in values {
            *value = if credential_header(name) {
                HIDDEN.into()
            } else {
                mask(value, secrets)
            };
        }
    }
    let body_bytes = bytes.len();
    let (body_type, body) = if bytes.is_empty() {
        ("empty", None)
    } else if let Ok(mut body) = serde_json::from_slice::<Value>(&bytes) {
        mask_json(&mut body, secrets);
        ("json", Some(body))
    } else if let Ok(text) = String::from_utf8(bytes) {
        if text.contains('\0') {
            ("binary", None)
        } else {
            ("text", Some(Value::String(mask(&text, secrets))))
        }
    } else {
        ("binary", None)
    };
    let category = match status {
        200..=299 => "success",
        300..=399 => "redirect",
        400..=499 => "client_error",
        500..=599 => "server_error",
        _ => "informational",
    };
    Ok(Response {
        method,
        origin,
        status,
        category,
        duration_ms: (duration * 1000.0).round() as u64,
        headers,
        body_type,
        body_bytes,
        body,
    })
}

fn mask(text: &str, secrets: &[String]) -> String {
    if secrets.is_empty() {
        return text.to_owned();
    }
    let mut remainder = text;
    let mut masked = String::with_capacity(text.len());
    while let Some(ch) = remainder.chars().next() {
        if let Some(secret) = secrets
            .iter()
            .find(|secret| remainder.starts_with(secret.as_str()))
        {
            masked.push_str(HIDDEN);
            remainder = &remainder[secret.len()..];
        } else {
            masked.push(ch);
            remainder = &remainder[ch.len_utf8()..];
        }
    }
    masked
}

fn mask_json(value: &mut Value, secrets: &[String]) {
    match value {
        Value::String(text) => *text = mask(text, secrets),
        Value::Number(number) if secrets.iter().any(|secret| secret == &number.to_string()) => {
            *value = Value::String(HIDDEN.into());
        }
        Value::Array(items) => {
            for item in items {
                mask_json(item, secrets);
            }
        }
        Value::Object(items) => {
            *items = std::mem::take(items)
                .into_iter()
                .map(|(key, mut value)| {
                    let normalized = key.to_ascii_lowercase();
                    if credential_header(&normalized)
                        || matches!(
                            normalized.as_str(),
                            "token"
                                | "access_token"
                                | "refresh_token"
                                | "id_token"
                                | "api_key"
                                | "password"
                                | "secret"
                        )
                    {
                        value = Value::String(HIDDEN.into());
                    } else {
                        mask_json(&mut value, secrets);
                    }
                    (mask(&key, secrets), value)
                })
                .collect();
        }
        _ => (),
    }
}
