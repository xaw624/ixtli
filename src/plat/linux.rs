use std::ffi::OsStr;
use std::path::PathBuf;
use std::process::{Command, ExitCode};

pub fn run(args: &[String]) -> ExitCode {
    crate::cli::run(args)
}

pub fn command(bin: &OsStr) -> Command {
    Command::new(bin)
}

pub fn config_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
}
