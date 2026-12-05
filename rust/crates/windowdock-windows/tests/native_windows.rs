#[cfg(windows)]
#[path = "support/native_windows.rs"]
mod native;

#[cfg(windows)]
fn main() -> std::io::Result<()> {
    native::run()
}

#[cfg(not(windows))]
fn main() {}
