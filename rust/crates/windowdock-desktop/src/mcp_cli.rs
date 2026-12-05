use std::{ffi::OsString, io};

use windowdock_l10n::Locale;

pub(super) fn run(args: &[OsString]) -> io::Result<u8> {
    let options = crate::launch_options(args)?;
    if options.update_restart {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    #[cfg(windows)]
    let (install, store, locale) = (
        crate::agent_cli::install_dir()?,
        crate::agent_cli::profile_store(options.profile)?,
        crate::desktop::launch_locale(options.language),
    );
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let (install, store, locale) = (
        crate::unix_cli::install_dir(&std::env::current_exe()?)?.to_owned(),
        crate::unix_cli::profile_store(options.profile)?,
        options
            .language
            .as_deref()
            .map_or_else(crate::portable_desktop::os_locale, Locale::from_name),
    );
    serve_with_locale(&install, store.path(), locale)?;
    Ok(0)
}

fn serve_with_locale(
    install: &std::path::Path,
    profile: &std::path::Path,
    locale: Locale,
) -> io::Result<()> {
    windowdock_services::mcp::serve(
        io::stdin().lock(),
        io::stdout().lock(),
        install,
        profile,
        locale.get("AgentServices.McpUnavailable"),
    )
}
