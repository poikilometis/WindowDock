use std::{ffi::OsString, io};

use windowdock_l10n::Locale;

pub(super) fn run(args: &[OsString]) -> io::Result<u8> {
    let options = crate::launch_options(args)?;
    if options.update_restart {
        return Err(io::Error::from(io::ErrorKind::InvalidInput));
    }
    let install = crate::agent_cli::install_dir()?;
    let store = crate::agent_cli::profile_store(options.profile)?;
    let locale = crate::desktop::launch_locale(options.language);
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
