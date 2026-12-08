#[cfg(windows)]
mod console;
#[cfg(windows)]
mod windows;

#[cfg(windows)]
fn main() {
    std::process::exit(windows::run());
}

#[cfg(not(windows))]
fn main() {
    eprintln!("MMaeTerm requiere Windows para este prototipo.");
    std::process::exit(1);
}

#[cfg(windows)]
mod tools;

#[cfg(windows)]
mod activity;
#[cfg(windows)]
mod productivity;
#[cfg(windows)]
mod screen;
#[cfg(windows)]
mod ui;
#[cfg(windows)]
mod workflows;
