use super::{Change, Git};
use serde::Serialize;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy)]
pub enum FileAction {
    Stage,
    Unstage,
    Resolve,
}

#[derive(Clone, Copy)]
pub enum Transfer {
    Pull,
    Push,
}

impl FileAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::Stage => "Preparar",
            Self::Unstage => "Retirar del índice",
            Self::Resolve => "Marcar como resuelto",
        }
    }
}

#[derive(Clone, Serialize)]
pub struct Hunk {
    pub number: usize,
    pub line: usize,
    pub header: String,
    pub revision: String,
}

pub(super) fn hunks(patch: &[u8]) -> Vec<Hunk> {
    let Ok(text) = std::str::from_utf8(patch) else {
        return Vec::new();
    };
    let lines: Vec<_> = text.lines().collect();
    // Partial staging can split ordinary modifications. Renames, mode changes,
    // binary data, additions and deletions need the entire file operation.
    if !matches!(lines.as_slice(), [diff, index, old, new, first, ..]
        if diff.starts_with("diff --git ") && index.starts_with("index ")
        && old.starts_with("--- ") && new.starts_with("+++ ")
        && !old.ends_with(" /dev/null") && !new.ends_with(" /dev/null") && first.starts_with("@@ "))
        || lines
            .iter()
            .skip(1)
            .any(|line| line.starts_with("diff --git "))
    {
        return Vec::new();
    }
    let mut hash = DefaultHasher::new();
    patch.hash(&mut hash);
    let revision = format!("{:016x}", hash.finish());
    lines
        .iter()
        .enumerate()
        .filter(|(_, line)| line.starts_with("@@ "))
        .enumerate()
        .map(|(index, (line, header))| Hunk {
            number: index + 1,
            line,
            header: (*header).into(),
            revision: revision.clone(),
        })
        .collect()
}

#[derive(Clone)]
enum Intent {
    File(String, FileAction),
    Hunk(String, FileAction, usize, String),
    Commit(String),
    Switch(String),
    Sync(Transfer),
}

pub struct Edit {
    root: PathBuf,
    intent: Intent,
    snapshot: Snapshot,
    pub summary: String,
}

#[derive(PartialEq, Eq)]
struct Snapshot {
    args: Vec<String>,
    input: Option<Vec<u8>>,
    observed: Vec<u8>,
}

impl Edit {
    pub fn file(directory: &Path, path: String, action: FileAction) -> io::Result<Self> {
        Self::prepare(directory, Intent::File(path, action))
    }

    pub fn hunk(
        directory: &Path,
        path: String,
        action: FileAction,
        number: usize,
        revision: Option<String>,
    ) -> io::Result<Self> {
        let git = at_root(directory)?;
        let revision = match revision {
            Some(revision) => revision,
            None => hunks(&git.patch(matches!(action, FileAction::Unstage), Some(&path))?)
                .first()
                .ok_or_else(|| invalid("El diff no admite preparar fragmentos."))?
                .revision
                .clone(),
        };
        Self::prepare(&git.directory, Intent::Hunk(path, action, number, revision))
    }

    pub fn commit(directory: &Path, message: String) -> io::Result<Self> {
        if message.trim().is_empty()
            || message.len() > 4096
            || message.chars().any(|ch| ch.is_control() && ch != '\n')
        {
            return Err(invalid(
                "Escribe un mensaje de commit válido de hasta 4096 bytes.",
            ));
        }
        Self::prepare(directory, Intent::Commit(message))
    }

    pub fn switch(directory: &Path, branch: String) -> io::Result<Self> {
        Self::prepare(directory, Intent::Switch(branch))
    }

    pub fn sync(directory: &Path, action: Transfer) -> io::Result<Self> {
        Self::prepare(directory, Intent::Sync(action))
    }

    fn prepare(directory: &Path, intent: Intent) -> io::Result<Self> {
        let git = at_root(directory)?;
        let (snapshot, summary) = snapshot(&git, &intent)?;
        Ok(Self {
            root: git.directory,
            intent,
            snapshot,
            summary,
        })
    }

    pub fn apply(&self) -> io::Result<()> {
        let git = at_root(&self.root)?;
        let (current, _) = snapshot(&git, &self.intent)?;
        if current != self.snapshot {
            return Err(io::Error::other(
                "Git cambió después de la revisión. Abre un plan nuevo.",
            ));
        }
        let mut args = Vec::new();
        let transfer = matches!(self.intent, Intent::Sync(_));
        if transfer {
            args.extend([
                "-c",
                "protocol.allow=never",
                "-c",
                "protocol.ext.allow=never",
                "-c",
                "protocol.https.allow=always",
                "-c",
                "protocol.ssh.allow=always",
                "-c",
                "protocol.file.allow=always",
            ]);
        }
        args.extend(current.args.iter().map(String::as_str));
        git.mutate(&args, current.input, transfer)
    }
}

fn at_root(directory: &Path) -> io::Result<Git> {
    let mut git = Git::open(directory)?;
    git.directory = git.root()?;
    Ok(git)
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn change<'a>(changes: &'a [Change], path: &str) -> io::Result<&'a Change> {
    changes
        .iter()
        .find(|change| change.path == path)
        .ok_or_else(|| {
            invalid("Selecciona una ruta literal del estado de Git, relativa a la raíz.")
        })
}

fn snapshot(git: &Git, intent: &Intent) -> io::Result<(Snapshot, String)> {
    let status = git.status()?;
    let oid = status.head.as_deref().unwrap_or_default();
    let mut observed = oid.as_bytes().to_vec();
    observed.push(0);
    observed.extend_from_slice(status.branch.as_deref().unwrap_or_default().as_bytes());
    let args;
    let (remote, refspec);
    let mut input = None;
    let summary;
    match intent {
        Intent::File(path, action) => {
            let change = change(&status.changes, path)?;
            match (action, change.kind) {
                (FileAction::Resolve, "unmerged") => {
                    let check = git.run(
                        &[
                            "diff",
                            "--check",
                            "--no-ext-diff",
                            "--no-textconv",
                            "--",
                            path,
                        ],
                        128 * 1024,
                    )?;
                    let output = String::from_utf8_lossy(&check.stdout);
                    if output
                        .lines()
                        .any(|line| line.ends_with(": leftover conflict marker"))
                    {
                        return Err(invalid(
                            "Git encontró marcadores de conflicto. Revísalos antes de marcar el archivo como resuelto.",
                        ));
                    }
                }
                (FileAction::Resolve, _) => {
                    return Err(invalid("El archivo no tiene un conflicto pendiente."));
                }
                (_, "unmerged") => {
                    return Err(invalid(
                        "Revisa el conflicto y usa git resolve después de editar.",
                    ));
                }
                (FileAction::Unstage, _) if change.staged.is_none() => {
                    return Err(invalid("El archivo no tiene cambios preparados."));
                }
                (FileAction::Stage, "untracked") => (),
                (FileAction::Stage, _) if change.unstaged.is_none() => {
                    return Err(invalid("El archivo no tiene cambios de trabajo."));
                }
                _ => (),
            }
            let paths: Vec<_> = change
                .original_path
                .as_deref()
                .into_iter()
                .chain([path.as_str()])
                .collect();
            let mut index = vec!["ls-files", "--stage", "-z", "--"];
            index.extend(&paths);
            observed.extend(git.require(&index, 128 * 1024)?);
            let mut command = match action {
                FileAction::Unstage => vec!["reset", "--quiet", "--"],
                _ => vec!["add", "-A", "--"],
            };
            if !matches!(action, FileAction::Unstage) {
                for path in &paths {
                    let file = git.directory.join(path);
                    match std::fs::symlink_metadata(file) {
                        Ok(metadata) if metadata.file_type().is_symlink() => {
                            observed.extend(
                                std::fs::read_link(git.directory.join(path))?
                                    .as_os_str()
                                    .as_encoded_bytes(),
                            );
                        }
                        Ok(metadata) if metadata.is_file() => observed.extend(
                            git.require(&["hash-object", "--no-filters", "--", path], 128)?,
                        ),
                        Ok(_) => {
                            return Err(invalid(
                                "Selecciona un archivo individual. Los submódulos requieren el flujo normal de Git.",
                            ));
                        }
                        Err(error) if error.kind() == io::ErrorKind::NotFound => {
                            observed.extend(b"(ausente)")
                        }
                        Err(error) => return Err(error),
                    }
                    observed.push(0);
                }
            }
            command.extend(paths);
            args = command;
            summary = format!(
                "{} {} · {}. El archivo de trabajo se conserva.",
                action.label(),
                path,
                git.directory.display()
            );
        }
        Intent::Hunk(path, action, number, revision) => {
            let change = change(&status.changes, path)?;
            if change.kind != "tracked" || matches!(action, FileAction::Resolve) {
                return Err(invalid(
                    "La selección por fragmentos requiere un archivo de texto modificado.",
                ));
            }
            let attr = git.require(&["check-attr", "-z", "filter", "--", path], 4096)?;
            if !attr.ends_with(b"\0unspecified\0") && !attr.ends_with(b"\0unset\0") {
                return Err(invalid(
                    "El archivo usa un filtro Git. Usa la operación por archivo.",
                ));
            }
            let staged = matches!(action, FileAction::Unstage);
            let patch = git.patch(staged, Some(path))?;
            let ranges = hunks(&patch);
            let first = ranges
                .first()
                .ok_or_else(|| invalid("El diff no admite preparar fragmentos."))?;
            if &first.revision != revision {
                return Err(invalid(
                    "El diff cambió. Vuelve a abrirlo y selecciona el fragmento.",
                ));
            }
            let index = number
                .checked_sub(1)
                .ok_or_else(|| invalid("Los fragmentos empiezan en 1."))?;
            let hunk = ranges
                .get(index)
                .ok_or_else(|| invalid("Fragmento inexistente."))?;
            let lines: Vec<_> = patch.split_inclusive(|byte| *byte == b'\n').collect();
            let end = ranges.get(index + 1).map_or(lines.len(), |next| next.line);
            let selected = lines[..first.line]
                .iter()
                .chain(lines[hunk.line..end].iter())
                .copied()
                .flatten()
                .copied()
                .collect();
            args = if staged {
                vec!["apply", "--cached", "--reverse", "--whitespace=nowarn", "-"]
            } else {
                vec!["apply", "--cached", "--whitespace=nowarn", "-"]
            };
            input = Some(selected);
            summary = format!(
                "{} fragmento {number} de {path} · {}",
                action.label(),
                hunk.header
            );
        }
        Intent::Commit(message) => {
            if status
                .changes
                .iter()
                .any(|change| change.kind == "unmerged")
            {
                return Err(invalid(
                    "Resuelve los conflictos pendientes antes del commit.",
                ));
            }
            let diff = git.require(
                &[
                    "diff",
                    "--cached",
                    "--raw",
                    "--no-abbrev",
                    "--no-renames",
                    "-z",
                ],
                1024 * 1024,
            )?;
            if diff.is_empty() {
                return Err(invalid("No hay cambios preparados para el commit."));
            }
            observed.extend(diff);
            let files = status
                .changes
                .iter()
                .filter(|change| change.staged.is_some())
                .map(|change| change.path.as_str())
                .collect::<Vec<_>>();
            summary = format!(
                "Commit en {} · {} archivo(s) preparado(s)\n{}\n\n{}",
                status.branch.as_deref().unwrap_or("HEAD separado"),
                files.len(),
                message,
                files.join("\n")
            );
            args = vec!["commit", "-m", message];
        }
        Intent::Switch(branch) => {
            if branch.is_empty() || branch.starts_with('-') {
                return Err(invalid("Indica el nombre de una rama local."));
            }
            let reference = format!("refs/heads/{branch}");
            git.require(&["check-ref-format", &reference], 4096)?;
            observed.extend(git.require(&["rev-parse", "--verify", &reference], 128)?);
            if !status.changes.is_empty() {
                return Err(invalid(
                    "Prepara y confirma tus cambios o guárdalos antes de cambiar de rama.",
                ));
            }
            summary = format!(
                "Cambiar a la rama local {branch} · {}",
                git.directory.display()
            );
            args = vec![
                "switch",
                "--no-guess",
                "--no-recurse-submodules",
                "--",
                branch,
            ];
        }
        Intent::Sync(action) => {
            let branch = status
                .branch
                .as_deref()
                .ok_or_else(|| invalid("Selecciona una rama local con seguimiento."))?;
            if status.upstream.is_none() || oid.is_empty() {
                return Err(invalid(
                    "La rama actual necesita un commit y una rama de seguimiento configurada.",
                ));
            }
            if matches!(action, Transfer::Pull) && !status.changes.is_empty() {
                return Err(invalid(
                    "Guarda tus cambios antes de descargar actualizaciones.",
                ));
            }
            remote = setting(git, &format!("branch.{branch}.remote"))?;
            let reference = setting(git, &format!("branch.{branch}.merge"))?;
            if remote == "." || !reference.starts_with("refs/heads/") {
                return Err(invalid(
                    "El seguimiento debe apuntar a una rama de un remoto Git.",
                ));
            }
            git.require(&["check-ref-format", &reference], 4096)?;
            let push = matches!(action, Transfer::Push);
            let mut get_url = vec!["remote", "get-url", "--all"];
            if push {
                get_url.push("--push");
            }
            get_url.extend(["--", &remote]);
            let resolved = git.require(&get_url, 32 * 1024)?;
            let resolved = std::str::from_utf8(&resolved).map_err(io::Error::other)?;
            let urls: Vec<_> = resolved.lines().collect();
            let [url] = urls.as_slice() else {
                return Err(invalid(
                    "El remoto debe tener una sola URL para esta operación.",
                ));
            };
            let display = super::safe_remote_url(url);
            if display == "[transporte personalizado]" {
                return Err(invalid("Este transporte Git requiere el cliente directo."));
            }
            for field in [remote.as_str(), reference.as_str(), *url] {
                observed.push(0);
                observed.extend_from_slice(field.as_bytes());
            }
            if push {
                refspec = format!("{oid}:{reference}");
                args = vec![
                    "-c",
                    "push.autoSetupRemote=false",
                    "push",
                    "--no-mirror",
                    "--no-force",
                    "--no-tags",
                    "--no-follow-tags",
                    "--recurse-submodules=no",
                    "--",
                    &remote,
                    &refspec,
                ];
                summary = format!(
                    "Enviar commits de {branch} a {remote}/{}\n{display}\nAvance normal, sin forzar.",
                    reference.trim_start_matches("refs/heads/")
                );
            } else {
                refspec = reference;
                args = vec![
                    "pull",
                    "--ff-only",
                    "--no-rebase",
                    "--no-autostash",
                    "--no-recurse-submodules",
                    "--",
                    &remote,
                    &refspec,
                ];
                summary = format!(
                    "Descargar {remote}/{} en {branch}\n{display}\nSolo avance rápido.",
                    refspec.trim_start_matches("refs/heads/")
                );
            }
        }
    }
    Ok((
        Snapshot {
            args: args.into_iter().map(str::to_owned).collect(),
            input,
            observed,
        },
        summary,
    ))
}

fn setting(git: &Git, key: &str) -> io::Result<String> {
    let value = git.require(&["config", "--get-all", key], 4096)?;
    let value = std::str::from_utf8(&value).map_err(io::Error::other)?;
    let mut values = value.lines();
    let setting = values
        .next()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| invalid("La rama necesita configurar un remoto de seguimiento."))?;
    if values.next().is_some() || setting.chars().any(char::is_control) {
        return Err(invalid("La rama necesita un único valor de seguimiento."));
    }
    Ok(setting.into())
}

pub fn branches(directory: &Path) -> io::Result<Vec<String>> {
    let git = Git::open(directory)?;
    let output = git.require(
        &["for-each-ref", "--format=%(refname:strip=2)", "refs/heads/"],
        1024 * 1024,
    )?;
    Ok(String::from_utf8_lossy(&output)
        .lines()
        .map(str::to_owned)
        .collect())
}

#[derive(Serialize)]
pub struct Conflict {
    pub path: String,
    pub code: String,
    pub explanation: &'static str,
    pub stages: Vec<ConflictStage>,
}

#[derive(Serialize)]
pub struct ConflictStage {
    pub number: u8,
    pub label: &'static str,
    pub object: String,
    pub preview: Option<String>,
}

pub fn conflict(directory: &Path, path: &str) -> io::Result<Conflict> {
    let git = at_root(directory)?;
    let status = git.status()?;
    let change = change(&status.changes, path)?;
    if change.kind != "unmerged" {
        return Err(invalid("El archivo no tiene un conflicto pendiente."));
    }
    let code = format!(
        "{}{}",
        change.staged.unwrap_or('.'),
        change.unstaged.unwrap_or('.')
    );
    let explanation = match code.as_str() {
        "UU" => {
            "Ambos lados modificaron el archivo. Combina los cambios compatibles y revisa los marcadores."
        }
        "AA" => {
            "Ambos lados añadieron el archivo. Compara las dos versiones y conserva o combina el contenido."
        }
        "DD" => "Ambos lados eliminaron el archivo. Confirma si debe seguir eliminado.",
        "DU" | "UD" => {
            "Un lado eliminó el archivo y el otro lo modificó. Decide si se conserva o se elimina."
        }
        "AU" | "UA" => "Hay un alta en un lado. Revisa qué versión debe quedar.",
        _ => {
            "Revisa las etapas que conserva Git y edita el archivo antes de marcarlo como resuelto."
        }
    };
    let entries = git.require(&["ls-files", "--unmerged", "-z", "--", path], 128 * 1024)?;
    let text = std::str::from_utf8(&entries).map_err(io::Error::other)?;
    let mut stages = Vec::new();
    for entry in text.split_terminator('\0') {
        let Some((data, _)) = entry.split_once('\t') else {
            continue;
        };
        let fields: Vec<_> = data.split(' ').collect();
        let [mode, object, number] = fields.as_slice() else {
            continue;
        };
        let (number, label) = match *number {
            "1" => (1, "Base común"),
            "2" => (2, "Lado 2 de Git"),
            "3" => (3, "Lado 3 de Git"),
            _ => continue,
        };
        if !matches!(object.len(), 40 | 64) || !object.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(io::Error::other(
                "Git devolvió un identificador de etapa inválido.",
            ));
        }
        let preview = if *mode != "160000" {
            // Large or binary objects still retain their identity in the report.
            git.require(&["cat-file", "blob", object], 64 * 1024)
                .ok()
                .filter(|bytes| !bytes.contains(&0))
                .and_then(|bytes| String::from_utf8(bytes).ok())
        } else {
            None
        };
        stages.push(ConflictStage {
            number,
            label,
            object: (*object).into(),
            preview,
        });
    }
    Ok(Conflict {
        path: path.into(),
        code,
        explanation,
        stages,
    })
}
