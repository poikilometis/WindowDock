#[cfg(windows)]
fn main() -> std::io::Result<()> {
    use std::{env, io, path::Path};
    use windowdock_updates::{package_windows, verify_windows_package};

    let args: Vec<_> = env::args_os().skip(1).collect();
    match args.as_slice() {
        [mode, stage, output] if mode == "build" => {
            println!(
                "{}",
                package_windows(Path::new(stage), Path::new(output))?.display()
            );
        }
        [mode, archive, destination] if mode == "verify" => {
            verify_windows_package(Path::new(archive), Path::new(destination))?;
        }
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Usage: windowdock-package build STAGING-DIR OUTPUT-DIR | verify ARCHIVE EXTRACT-DIR",
            ));
        }
    }
    Ok(())
}

#[cfg(not(windows))]
fn main() -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "Package on Windows x64.",
    ))
}
