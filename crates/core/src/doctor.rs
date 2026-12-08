use crate::project::{self, Project};
use serde::Serialize;
use std::env;
use std::io::{self, Read};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};
use winapi::um::winbase::CREATE_NO_WINDOW;

struct Spec {
    name: &'static str,
    files: &'static [&'static str],
    version: &'static [&'static str],
}

const SPECS: &[Spec] = &[
    Spec {
        name: "node",
        files: &["node.exe"],
        version: &["--version"],
    },
    Spec {
        name: "npm",
        files: &["npm.cmd", "npm.exe"],
        version: &["--version"],
    },
    Spec {
        name: "pnpm",
        files: &["pnpm.exe", "pnpm.cmd"],
        version: &[],
    },
    Spec {
        name: "yarn",
        files: &["yarn.exe", "yarn.cmd"],
        version: &[],
    },
    Spec {
        name: "bun",
        files: &["bun.exe"],
        version: &["--version"],
    },
    Spec {
        name: "git",
        files: &["git.exe"],
        version: &["--version"],
    },
    Spec {
        name: "docker",
        files: &["docker.exe"],
        version: &["--version"],
    },
    Spec {
        name: "psql",
        files: &["psql.exe"],
        version: &["--version"],
    },
    Spec {
        name: "rustc",
        files: &["rustc.exe"],
        version: &["--version"],
    },
    Spec {
        name: "cargo",
        files: &["cargo.exe"],
        version: &["--version"],
    },
    Spec {
        name: "ssh",
        files: &["ssh.exe"],
        version: &["-V"],
    },
    Spec {
        name: "code",
        files: &["code.cmd", "Code.exe"],
        version: &[],
    },
    Spec {
        name: "pwsh",
        files: &["pwsh.exe"],
        version: &["--version"],
    },
    Spec {
        name: "wsl",
        files: &["wsl.exe"],
        version: &[],
    },
    Spec {
        name: "codex",
        files: &["codex.exe", "codex.cmd"],
        version: &[],
    },
    Spec {
        name: "nvm",
        files: &["nvm.exe"],
        version: &[],
    },
    Spec {
        name: "fnm",
        files: &["fnm.exe"],
        version: &[],
    },
    Spec {
        name: "volta",
        files: &["volta.exe"],
        version: &[],
    },
    Spec {
        name: "mise",
        files: &["mise.exe"],
        version: &[],
    },
    Spec {
        name: "flutter",
        files: &["flutter.bat", "flutter.exe"],
        version: &[],
    },
    Spec {
        name: "dart",
        files: &["dart.exe", "dart.bat"],
        version: &[],
    },
    Spec {
        name: "python",
        files: &["python.exe"],
        version: &[],
    },
    Spec {
        name: "java",
        files: &["java.exe"],
        version: &["-version"],
    },
    Spec {
        name: "mvn",
        files: &["mvn.cmd", "mvn.exe"],
        version: &[],
    },
    Spec {
        name: "gradle",
        files: &["gradle.bat", "gradle.exe"],
        version: &[],
    },
    Spec {
        name: "go",
        files: &["go.exe"],
        version: &["version"],
    },
    Spec {
        name: "dotnet",
        files: &["dotnet.exe"],
        version: &[],
    },
    Spec {
        name: "php",
        files: &["php.exe"],
        version: &["--version"],
    },
    Spec {
        name: "composer",
        files: &["composer.bat", "composer.exe"],
        version: &[],
    },
    Spec {
        name: "ruby",
        files: &["ruby.exe"],
        version: &["--version"],
    },
    Spec {
        name: "cmake",
        files: &["cmake.exe"],
        version: &["--version"],
    },
    Spec {
        name: "make",
        files: &["make.exe"],
        version: &["--version"],
    },
    Spec {
        name: "deno",
        files: &["deno.exe"],
        version: &["--version"],
    },
    Spec {
        name: "swift",
        files: &["swift.exe"],
        version: &[],
    },
    Spec {
        name: "elixir",
        files: &["elixir.bat"],
        version: &[],
    },
    Spec {
        name: "mix",
        files: &["mix.bat"],
        version: &[],
    },
    Spec {
        name: "sbt",
        files: &["sbt.bat", "sbt.exe"],
        version: &[],
    },
    Spec {
        name: "ghc",
        files: &["ghc.exe"],
        version: &[],
    },
    Spec {
        name: "stack",
        files: &["stack.exe"],
        version: &[],
    },
    Spec {
        name: "zig",
        files: &["zig.exe"],
        version: &[],
    },
    Spec {
        name: "meson",
        files: &["meson.exe"],
        version: &[],
    },
    Spec {
        name: "v",
        files: &["v.exe"],
        version: &[],
    },
    Spec {
        name: "Rscript",
        files: &["Rscript.exe"],
        version: &[],
    },
];

#[derive(Serialize)]
pub struct Doctor {
    pub tools: Vec<Tool>,
    pub project: Project,
    pub warnings: Vec<String>,
}

#[derive(Serialize)]
pub struct Tool {
    pub name: &'static str,
    pub path: Option<PathBuf>,
    pub version: Option<String>,
    pub status: &'static str,
    pub detail: Option<String>,
}

pub fn inspect(directory: &Path) -> io::Result<Doctor> {
    inspect_bounded(directory, None)
}

pub fn inspect_bounded(directory: &Path, boundary: Option<&Path>) -> io::Result<Doctor> {
    let project = project::inspect_bounded(directory, boundary)?;
    let path = env::var_os("PATH").unwrap_or_default();
    let directories: Vec<_> = env::split_paths(&path)
        .filter(|path| path.is_absolute())
        .collect();
    let safe_directory = env::var_os("SystemRoot")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute() && path.is_dir())
        .ok_or_else(|| {
            io::Error::other(
                "No se encontró la carpeta del sistema para ejecutar las comprobaciones",
            )
        })?;
    let tools = thread::scope(|scope| {
        let workers: Vec<_> = SPECS
            .iter()
            .map(|spec| {
                let directories = &directories;
                let safe_directory = &safe_directory;
                let inspect_version = boundary.is_none()
                    || project.recommended_tools.contains(&spec.name)
                    || (spec.name == "git" && project.git_root.is_some());
                scope.spawn(move || probe(spec, directories, safe_directory, inspect_version))
            })
            .collect();
        workers
            .into_iter()
            .map(|worker| worker.join().expect("probe worker panicked"))
            .collect::<Vec<_>>()
    });
    let mut warnings = project.warnings.clone();
    if let Some(requirement) = &project.node_requirement {
        let node = tools
            .iter()
            .find(|tool| tool.name == "node")
            .and_then(|tool| tool.version.as_deref());
        match (
            numeric_version(&requirement.version),
            node.and_then(numeric_version),
        ) {
            (Some(required), Some(actual)) if !actual.starts_with(&required) => {
                warnings.push(format!(
                    "{} pide Node {} y la versión detectada es {}.",
                    requirement.source,
                    requirement.version,
                    node.unwrap(),
                ))
            }
            (None, _) => warnings.push(format!(
                "{} usa un alias o rango ({}); se requiere verificarlo con el gestor de Node.",
                requirement.source, requirement.version,
            )),
            (Some(_), None) => warnings
                .push("No se pudo comprobar la versión de Node requerida por el proyecto.".into()),
            _ => (),
        }
    }
    Ok(Doctor {
        tools,
        project,
        warnings,
    })
}

fn probe(
    spec: &Spec,
    directories: &[PathBuf],
    safe_directory: &Path,
    inspect_version: bool,
) -> Tool {
    let executable = directories
        .iter()
        .flat_map(|dir| spec.files.iter().map(|name| dir.join(name)))
        .find(|path| path.is_file());
    let mut tool = Tool {
        name: spec.name,
        path: executable,
        version: None,
        status: "missing",
        detail: Some("No se encontró en PATH.".into()),
    };
    if let Some(path) = &tool.path {
        if spec.version.is_empty() || !inspect_version {
            tool.status = "found";
            tool.detail =
                Some("Detectado en PATH; no se ejecutó para consultar la versión.".into());
        } else {
            match version(path, spec.version, safe_directory) {
                Ok(version) => {
                    tool.version = Some(version);
                    tool.status = "available";
                    tool.detail = None;
                }
                Err(error) => {
                    tool.status = "unverified";
                    tool.detail = Some(error.to_string());
                }
            }
        }
    }
    tool
}

fn version(executable: &Path, args: &[&str], directory: &Path) -> io::Result<String> {
    let mut child = Command::new(executable)
        .args(args)
        .current_dir(directory)
        .creation_flags(CREATE_NO_WINDOW)
        .env("RUSTUP_AUTO_INSTALL", "0")
        .env("RUSTUP_NO_UPDATE_CHECK", "1")
        .env("NO_UPDATE_NOTIFIER", "1")
        .env("npm_config_offline", "true")
        .env("npm_config_update_notifier", "false")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout = read_pipe(child.stdout.take().expect("stdout is piped"));
    let stderr = read_pipe(child.stderr.take().expect("stderr is piped"));
    let deadline = Instant::now() + Duration::from_secs(3);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            other => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(other.err().unwrap_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::TimedOut,
                        "La consulta de versión tardó más de 3 segundos",
                    )
                }));
            }
        }
    };
    if !status.success() {
        return Err(io::Error::other(format!(
            "La consulta de versión salió con {status}."
        )));
    }
    for source in [stdout, stderr] {
        if let Ok(Ok(bytes)) = source.recv_timeout(Duration::from_millis(120))
            && let Some(line) = String::from_utf8_lossy(&bytes)
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
        {
            let safe: String = line
                .chars()
                .filter(|ch| !ch.is_control())
                .take(160)
                .collect();
            if !safe.is_empty() {
                return Ok(safe);
            }
        }
    }
    Err(io::Error::other(
        "La herramienta no devolvió una versión reconocible.",
    ))
}

fn read_pipe(pipe: impl Read + Send + 'static) -> mpsc::Receiver<io::Result<Vec<u8>>> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let result = pipe.take(4096).read_to_end(&mut bytes).map(|_| bytes);
        let _ = sender.send(result);
    });
    receiver
}

fn numeric_version(value: &str) -> Option<Vec<u32>> {
    let parts = value
        .trim()
        .trim_start_matches('v')
        .split('.')
        .map(|part| part.parse().ok())
        .collect::<Option<Vec<u32>>>()?;
    (parts.len() <= 3).then_some(parts)
}
