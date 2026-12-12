#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) mod windows_camera;
#[cfg(windows)]
mod windows_diagnostics;
#[cfg(windows)]
mod windows_update;

#[cfg(target_os = "linux")]
pub use linux::*;
#[cfg(windows)]
pub use windows::*;
