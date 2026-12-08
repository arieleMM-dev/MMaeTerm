use std::env;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Copy, Debug)]
pub enum Shell {
    PowerShell,
    Pwsh,
    Cmd,
    Wsl,
}

impl Shell {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "powershell" => Some(Self::PowerShell),
            "pwsh" => Some(Self::Pwsh),
            "cmd" => Some(Self::Cmd),
            "wsl" => Some(Self::Wsl),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::PowerShell => "powershell",
            Self::Pwsh => "pwsh",
            Self::Cmd => "cmd",
            Self::Wsl => "wsl",
        }
    }

    pub fn executable(self) -> io::Result<PathBuf> {
        if matches!(self, Self::Pwsh) {
            let path = env::var_os("PATH").unwrap_or_default();
            return env::split_paths(&path)
                .filter(|directory| directory.is_absolute())
                .map(|directory| directory.join("pwsh.exe"))
                .find(|path| path.is_file())
                .ok_or_else(|| not_found("PowerShell 7 (pwsh.exe) no está en PATH"));
        }

        let root = env::var_os("SystemRoot")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .ok_or_else(|| not_found("SystemRoot no contiene una ruta absoluta"))?;
        let relative = match self {
            Self::PowerShell => "WindowsPowerShell\\v1.0\\powershell.exe",
            Self::Cmd => "cmd.exe",
            Self::Wsl => "wsl.exe",
            Self::Pwsh => unreachable!(),
        };
        let executable = root.join("System32").join(relative);
        if executable.is_file() {
            Ok(executable)
        } else {
            Err(not_found(format!(
                "No se encontró {}",
                executable.display()
            )))
        }
    }

    pub fn args(self) -> &'static [&'static str] {
        match self {
            Self::Cmd => &["/d"],
            // WSL translates the process working directory to its mounted
            // Windows path. --cd requires an absolute directory, not ".".
            _ => &[],
        }
    }

    pub fn launch(self, directory: Option<&Path>) -> io::Result<i32> {
        let mut command = Command::new(self.executable()?);
        command.args(self.args());
        if let Some(directory) = directory {
            command.current_dir(directory);
        }
        Ok(command.status()?.code().unwrap_or(1))
    }
}

fn not_found(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, message.into())
}
