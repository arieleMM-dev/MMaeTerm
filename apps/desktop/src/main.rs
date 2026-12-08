#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod desktop;
#[cfg(windows)]
mod input;
#[cfg(windows)]
mod native;
#[cfg(windows)]
mod render;

#[cfg(windows)]
fn main() {
    if let Err(error) = desktop::run() {
        native::error_dialog(&error.to_string());
        std::process::exit(1);
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("MMaeTerm Desktop requiere Windows.");
    std::process::exit(1);
}

#[cfg(windows)]
mod tabs;

#[cfg(windows)]
mod appearance;
#[cfg(windows)]
mod find;
#[cfg(windows)]
mod palette;
#[cfg(windows)]
mod panes;
#[cfg(windows)]
mod productivity;
#[cfg(windows)]
mod tool_data;
#[cfg(windows)]
mod tools;
