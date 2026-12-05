#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::{env, io, path::PathBuf, process::ExitCode};

#[cfg(windows)]
mod desktop;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("WindowDock: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> io::Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    match args.as_slice() {
        [version] if version == "--version" => {
            println!("{}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        #[cfg(windows)]
        [option, path] if option == "--native-guard" && !path.is_empty() => {
            windowdock_windows::run_guardian(std::path::Path::new(path))
        }
        _ => {
            let options = launch_options(&args)?;
            launch(options)
        }
    }
}

#[derive(Default)]
struct LaunchOptions {
    profile: Option<PathBuf>,
    language: Option<String>,
}

fn launch_options(args: &[std::ffi::OsString]) -> io::Result<LaunchOptions> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "Usage: windowdock [--version] [--data-dir DIRECTORY] [--language LANGUAGE]",
        )
    };
    let mut options = LaunchOptions::default();
    let mut args = args.iter();
    while let Some(option) = args.next() {
        let value = args
            .next()
            .filter(|value| !value.is_empty())
            .ok_or_else(invalid)?;
        match option.to_str() {
            Some("--data-dir") if options.profile.is_none() => {
                options.profile = Some(PathBuf::from(value))
            }
            Some("--language") if options.language.is_none() => {
                options.language = Some(value.to_str().ok_or_else(invalid)?.to_owned());
            }
            _ => return Err(invalid()),
        }
    }
    Ok(options)
}

#[cfg(windows)]
fn launch(options: LaunchOptions) -> io::Result<()> {
    if let Err(error) = desktop::run(options) {
        desktop::startup_error(&error);
        return Err(error);
    }
    Ok(())
}

#[cfg(not(windows))]
fn launch(_: LaunchOptions) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Native window management currently requires Windows.",
    ))
}
