#[cfg(windows)]
mod capture;
#[cfg(windows)]
mod session;

#[cfg(windows)]
pub use capture::{Capture, capture};
#[cfg(windows)]
pub use session::{Session, SessionResult, Size};
