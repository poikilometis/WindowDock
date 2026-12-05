#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::{env, io, path::PathBuf, process::ExitCode};

#[cfg(windows)]
mod agent_cli;
#[cfg(windows)]
mod desktop;
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
mod mcp_cli;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod portable_desktop;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod unix_cli;

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("WindowDock: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> io::Result<u8> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    #[cfg(windows)]
    if let Some(result) = windowdock_updates::portable_cli(&args) {
        return result;
    }
    #[cfg(windows)]
    if let Some(result) = windowdock_windows::terminal_cli(&args) {
        return result.map(|()| 0);
    }
    #[cfg(windows)]
    if let Some(result) = windowdock_windows::diagnostics_cli(&args) {
        return result.map(|()| 0);
    }
    match args.as_slice() {
        [version] if version == "--version" => {
            println!("{}", env!("CARGO_PKG_VERSION"));
            Ok(0)
        }
        [option] if option == "--platform-capabilities" => {
            report_platform()?;
            Ok(0)
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        [option] if option == "--list-windows" => {
            let mut backend = portable_desktop::connect()?;
            println!("{}", serde_json::to_string(&backend.windows()?)?);
            Ok(0)
        }
        #[cfg(windows)]
        [option, path] if option == "--native-guard" && !path.is_empty() => {
            windowdock_windows::run_guardian(std::path::Path::new(path)).map(|()| 0)
        }
        #[cfg(windows)]
        [option, ..] if option == "--agent-status" => {
            if windowdock_updates::legacy_probe(
                &args,
                env::var_os(windowdock_agent::PROFILE_VARIABLE).as_deref(),
            ) {
                Ok(0)
            } else {
                Ok(agent_cli::send_status(&args))
            }
        }
        #[cfg(windows)]
        [option, ..] if option == "--agent-hook" => {
            agent_cli::run_hook(&args);
            Ok(0)
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        [option, ..] if option == "--agent-status" => Ok(unix_cli::send_status(&args)),
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        [option, ..] if option == "--agent-hook" => {
            unix_cli::run_hook(&args);
            Ok(0)
        }
        #[cfg(windows)]
        [option, rest @ ..] if option == "--test-agent-hook" => Ok(agent_cli::test_hook(rest)),
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        [option, rest @ ..] if option == "--test-agent-hook" => Ok(unix_cli::test_hook(rest)),
        #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
        [option, rest @ ..] if option == "--workspace-mcp" || option == "--mcp" => {
            mcp_cli::run(rest)
        }
        #[cfg(windows)]
        [option] if option == "--apply-update" => windowdock_updates::apply_current_worker(),
        _ => {
            let options = launch_options(&args)?;
            launch(options).map(|()| 0)
        }
    }
}

#[derive(Default)]
struct LaunchOptions {
    profile: Option<PathBuf>,
    language: Option<String>,
    update_restart: bool,
}

fn launch_options(args: &[std::ffi::OsString]) -> io::Result<LaunchOptions> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "Usage: windowdock [--version | --platform-capabilities] [--data-dir DIRECTORY] [--language LANGUAGE]",
        )
    };
    let mut options = LaunchOptions::default();
    let mut args = args.iter();
    while let Some(option) = args.next() {
        if option == "--update-restart" && !options.update_restart {
            options.update_restart = true;
            continue;
        }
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
    if windowdock_updates::in_progress(&env::current_exe()?) && !options.update_restart {
        return Ok(());
    }
    if let Err(error) = desktop::run(options) {
        desktop::startup_error(&error);
        return Err(error);
    }
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn launch(options: LaunchOptions) -> io::Result<()> {
    portable_desktop::run(options)
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn launch(_: LaunchOptions) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "WindowDock has no backend for this operating system.",
    ))
}

#[cfg(windows)]
fn report_platform() -> io::Result<()> {
    println!(
        "{}",
        serde_json::json!({
            "backend": "Win32",
            "permission": windowdock_platform::Permission::NotRequired,
            "capabilities": windowdock_platform::Capabilities {
                discover: true,
                dock: true,
                arrange: true,
                focus: true,
                scroll: true,
                clip: true,
                transparency: true,
                hotkeys: true,
                restore: true,
            }
        })
    );
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn report_platform() -> io::Result<()> {
    let report = match portable_desktop::connect() {
        Ok(backend) => serde_json::json!({
            "backend": backend.name(),
            "permission": backend.permission(),
            "capabilities": backend.capabilities(),
        }),
        Err(error) => serde_json::json!({
            "backend": null,
            "capabilities": windowdock_platform::Capabilities::default(),
            "error": error.to_string(),
        }),
    };
    println!("{report}");
    Ok(())
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn report_platform() -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "WindowDock has no backend for this operating system.",
    ))
}
