#[cfg(windows)]
pub mod doctor;
#[cfg(windows)]
pub mod ports;
#[cfg(windows)]
pub mod project;
#[cfg(windows)]
pub mod shell;

#[cfg(windows)]
pub mod docker;
#[cfg(windows)]
pub mod git;
#[cfg(windows)]
mod local_command;

#[cfg(windows)]
pub mod port_context;

#[cfg(windows)]
pub mod command_history;
#[cfg(windows)]
pub mod commands;
#[cfg(windows)]
pub mod complete;
#[cfg(windows)]
pub mod health;
#[cfg(windows)]
pub mod history;
#[cfg(windows)]
pub mod http;
#[cfg(windows)]
mod job;
#[cfg(windows)]
pub mod keybindings;
#[cfg(windows)]
pub mod library;
#[cfg(windows)]
pub mod logs;
#[cfg(windows)]
pub mod monitor;
#[cfg(windows)]
pub mod process_control;
#[cfg(windows)]
pub mod processes;
#[cfg(windows)]
pub mod tasks;
#[cfg(windows)]
pub mod usage;
#[cfg(windows)]
pub mod workspace;
