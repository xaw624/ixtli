//! Ixtli: usa tu celular Android como cámara web y micrófono en Linux.
//!
//! Por debajo automatiza scrcpy (captura la cámara y el micrófono del
//! teléfono), v4l2loopback (cámara virtual) y PipeWire/PulseAudio
//! (micrófono virtual).

#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

#[cfg(target_os = "linux")]
mod audio;
#[cfg(target_os = "linux")]
mod cli;
mod config;
mod direct;
#[cfg(target_os = "linux")]
mod engine;
mod interface;
mod pairing;
mod plat;
#[cfg(target_os = "linux")]
mod gui;
#[cfg(target_os = "linux")]
mod measure;
#[cfg(target_os = "linux")]
mod preview;
#[cfg(target_os = "linux")]
mod relay;
#[cfg(target_os = "linux")]
mod session;
mod stream_log;
mod sys;
mod update;

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    plat::run(&args)
}
