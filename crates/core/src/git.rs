use crate::local_command::{self, Output};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

mod changes;
pub use changes::{Conflict, ConflictStage, Edit, FileAction, Hunk, Transfer, branches, conflict};

#[derive(Default, Serialize)]
pub struct Status {
    pub root: PathBuf,
    pub branch: Option<String>,
    pub head: Option<String>,
    pub detached: bool,
    pub upstream: Option<String>,
    pub ahead: Option<u32>,
    pub behind: Option<u32>,
    pub changes: Vec<Change>,
    pub remotes: Vec<Remote>,
}

#[derive(Serialize)]
pub struct Change {
    pub kind: &'static str,
    pub staged: Option<char>,
    pub unstaged: Option<char>,
    pub path: String,
    pub original_path: Option<String>,
}

#[derive(Default, Serialize)]
pub struct Remote {
    pub name: String,
    pub fetch: Vec<String>,
    pub push: Vec<String>,
}

#[derive(Serialize)]
pub struct Diff {
    pub staged: bool,
    pub path: Option<String>,
    pub patch: String,
    pub hunks: Vec<Hunk>,
}

pub fn status(directory: &Path) -> io::Result<Status> {
    let git = Git::open(directory)?;
    let mut result = git.status()?;
    result.remotes = git.remotes()?;
    Ok(result)
}

impl Git {
    fn root(&self) -> io::Result<PathBuf> {
        let root = self.require(&["rev-parse", "--show-toplevel"], 32 * 1024)?;
        let root = std::str::from_utf8(&root).map_err(io::Error::other)?;
        Ok(PathBuf::from(root.trim_end_matches(['\r', '\n'])))
    }

    fn status(&self) -> io::Result<Status> {
        let root = self.root()?;
        let bytes = self.require(
            &[
                "status",
                "--porcelain=v2",
                "--branch",
                "--ahead-behind",
                "--untracked-files=all",
                "--ignore-submodules=dirty",
                "--renames",
                "-z",
            ],
            8 * 1024 * 1024,
        )?;
        let mut result = parse_status(&bytes)?;
        result.root = root;
        Ok(result)
    }
}

pub fn diff(directory: &Path, staged: bool, path: Option<&str>) -> io::Result<Diff> {
    let git = Git::open(directory)?;
    // A diff outside a worktree can make Git fall back to --no-index.
    git.root()?;
    let patch = git.patch(staged, path)?;
    let hunks = if path.is_some() {
        changes::hunks(&patch)
    } else {
        Vec::new()
    };
    Ok(Diff {
        staged,
        path: path.map(str::to_owned),
        patch: String::from_utf8_lossy(&patch).into_owned(),
        hunks,
    })
}

impl Git {
    fn patch(&self, staged: bool, path: Option<&str>) -> io::Result<Vec<u8>> {
        let mut args = vec![
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--ignore-submodules=dirty",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--no-relative",
            "--patch",
            "--unified=3",
            "--inter-hunk-context=0",
            "--full-index",
        ];
        if staged {
            args.push("--cached");
        }
        args.push("--");
        args.extend(path);
        self.require(&args, 4 * 1024 * 1024)
    }
}

struct Git {
    exe: PathBuf,
    directory: PathBuf,
    filter_overrides: Vec<String>,
}

impl Git {
    fn open(directory: &Path) -> io::Result<Self> {
        let mut git = Self {
            exe: local_command::find("git.exe")?,
            directory: std::path::absolute(directory)?,
            filter_overrides: Vec::new(),
        };
        // Read only the keys. Clean/process filters are external programs.
        let output = git.run(
            &[
                "config",
                "--null",
                "--name-only",
                "--get-regexp",
                r"^filter\..*\.(clean|process|required)$",
            ],
            256 * 1024,
        )?;
        if !output.status.success() && output.status.code() != Some(1) {
            return Err(failed(&output));
        }
        let mut filters = BTreeSet::new();
        for entry in output
            .stdout
            .split(|&byte| byte == 0)
            .filter(|entry| !entry.is_empty())
        {
            let key = std::str::from_utf8(entry)
                .map_err(|_| io::Error::other("Una clave de filtro Git no es UTF-8."))?;
            if let Some((prefix, _)) = key.rsplit_once('.') {
                if prefix.contains('=') {
                    return Err(io::Error::other("Nombre de filtro Git no admitido."));
                }
                filters.insert(prefix);
            }
        }
        for filter in filters {
            git.filter_overrides.extend([
                format!("{filter}.process="),
                format!("{filter}.clean="),
                format!("{filter}.required=false"),
            ]);
        }
        Ok(git)
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.exe);
        command
            .current_dir(&self.directory)
            .args([
                "--no-pager",
                "--literal-pathspecs",
                "-c",
                "core.fsmonitor=false",
                "-c",
                "core.untrackedCache=false",
                "-c",
                "diff.suppressBlankEmpty=false",
            ])
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("LC_ALL", "C");
        for name in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_COMMON_DIR",
            "GIT_INDEX_FILE",
            "GIT_EXTERNAL_DIFF",
            "GIT_CONFIG_COUNT",
            "GIT_CONFIG_PARAMETERS",
            "GIT_TRACE",
            "GIT_TRACE2",
            "GIT_TRACE2_EVENT",
            "GIT_TRACE2_PERF",
        ] {
            command.env_remove(name);
        }
        command
    }

    fn run(&self, args: &[&str], limit: usize) -> io::Result<Output> {
        let mut command = self.command();
        command.args(["-c", "core.hooksPath=NUL"]);
        for config in &self.filter_overrides {
            command.args(["-c", config]);
        }
        local_command::capture(command.args(args), Duration::from_secs(12), limit)
    }

    fn mutate(&self, args: &[&str], input: Option<Vec<u8>>, transfer: bool) -> io::Result<()> {
        let output = local_command::capture_input(
            self.command().args(args),
            Duration::from_secs(60),
            512 * 1024,
            input,
        )?;
        if !output.status.success() {
            if transfer {
                let detail = String::from_utf8_lossy(&output.stderr);
                let message = if detail.contains("non-fast-forward")
                    || detail.contains("fast-forward")
                    || detail.contains("fetch first")
                {
                    "Las ramas no permiten un avance rápido. Revisa su divergencia antes de repetir."
                } else if detail.contains("Authentication failed")
                    || detail.contains("could not read Username")
                    || detail.contains("Permission denied")
                {
                    "El remoto rechazó la autenticación. Revisa tus credenciales de Git."
                } else {
                    "Git rechazó la transferencia. Revisa la conectividad, los permisos y la protección de la rama."
                };
                return Err(io::Error::other(message));
            }
            return Err(failed(&output));
        }
        Ok(())
    }

    fn require(&self, args: &[&str], limit: usize) -> io::Result<Vec<u8>> {
        let output = self.run(args, limit)?;
        if output.status.success() {
            Ok(output.stdout)
        } else {
            Err(failed(&output))
        }
    }

    fn remotes(&self) -> io::Result<Vec<Remote>> {
        let output = self.run(
            &[
                "config",
                "--null",
                "--get-regexp",
                r"^remote\..*\.(url|pushurl)$",
            ],
            512 * 1024,
        )?;
        if !output.status.success() && output.status.code() != Some(1) {
            return Err(failed(&output));
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let mut remotes = BTreeMap::<String, Remote>::new();
        for entry in text.split('\0') {
            let Some((key, value)) = entry.split_once('\n') else {
                continue;
            };
            let Some((name, kind)) = key
                .strip_prefix("remote.")
                .and_then(|key| key.rsplit_once('.'))
            else {
                continue;
            };
            let remote = remotes.entry(name.into()).or_insert_with(|| Remote {
                name: name.into(),
                ..Remote::default()
            });
            let url = safe_remote_url(value);
            if kind == "url" {
                remote.fetch.push(url);
            } else if kind == "pushurl" {
                remote.push.push(url);
            }
        }
        Ok(remotes.into_values().collect())
    }
}

fn failed(output: &Output) -> io::Error {
    io::Error::other(format!("Git: {}", local_command::error_detail(output)))
}

fn parse_status(bytes: &[u8]) -> io::Result<Status> {
    let mut result = Status::default();
    let text = String::from_utf8_lossy(bytes);
    let mut records = text.split_terminator('\0');
    while let Some(record) = records.next() {
        if let Some(header) = record.strip_prefix("# ") {
            if let Some((key, value)) = header.split_once(' ') {
                match key {
                    "branch.oid" if value != "(initial)" => result.head = Some(value.into()),
                    "branch.head" if value == "(detached)" => result.detached = true,
                    "branch.head" => result.branch = Some(value.into()),
                    "branch.upstream" => result.upstream = Some(value.into()),
                    "branch.ab" => {
                        if let Some((ahead, behind)) = value.split_once(' ') {
                            result.ahead =
                                ahead.strip_prefix('+').and_then(|count| count.parse().ok());
                            result.behind = behind
                                .strip_prefix('-')
                                .and_then(|count| count.parse().ok());
                        }
                    }
                    _ => (),
                }
            }
            continue;
        }
        let (kind, fields, renamed) = match record.as_bytes().first() {
            Some(b'1') => ("tracked", 9, false),
            Some(b'2') => ("renamed", 10, true),
            Some(b'u') => ("unmerged", 11, false),
            Some(b'?') => {
                result.changes.push(Change {
                    kind: "untracked",
                    path: record[2..].into(),
                    staged: None,
                    unstaged: None,
                    original_path: None,
                });
                continue;
            }
            _ => continue,
        };
        let parts: Vec<_> = record.splitn(fields, ' ').collect();
        if parts.len() != fields || parts[1].len() != 2 {
            return Err(io::Error::other("Git devolvió un estado incompleto."));
        }
        let mut xy = parts[1]
            .chars()
            .map(|status| (status != '.').then_some(status));
        let previous = if renamed {
            Some(
                records
                    .next()
                    .ok_or_else(|| io::Error::other("Git omitió la ruta anterior."))?
                    .into(),
            )
        } else {
            None
        };
        result.changes.push(Change {
            kind,
            staged: xy.next().flatten(),
            unstaged: xy.next().flatten(),
            path: parts[fields - 1].into(),
            original_path: previous,
        });
    }
    Ok(result)
}

fn safe_remote_url(value: &str) -> String {
    let truncated = value.split(['?', '#']).next().unwrap_or_default();
    if let Some((scheme, rest)) = truncated.split_once("://") {
        if !matches!(scheme, "https" | "http" | "ssh" | "git" | "file") {
            return "[transporte personalizado]".into();
        }
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        let authority = authority.rsplit('@').next().unwrap_or_default();
        return if path.is_empty() {
            format!("{scheme}://{authority}")
        } else {
            format!("{scheme}://{authority}/{path}")
        };
    }
    if truncated.contains("::") {
        return "[transporte personalizado]".into();
    }
    if let Some((host, path)) = truncated.split_once(':')
        && let Some((_, hostname)) = host.rsplit_once('@')
    {
        return format!("{hostname}:{path}");
    }
    truncated.into()
}
