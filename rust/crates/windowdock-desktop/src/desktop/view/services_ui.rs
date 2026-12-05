mod cloud;
mod controls;
mod mcp;
mod summary;

use std::io;

use windowdock_l10n::Locale;
use windowdock_services::cloud::Failure;
use windows_sys::Win32::Foundation::HWND;

use super::Desktop;
use crate::desktop::ui::popup;

#[derive(Default)]
pub(super) struct ServicesUi {
    cloud: cloud::CloudUi,
    mcp: Option<mcp::McpWorker>,
    mcp_start_attempted: bool,
}

impl Desktop {
    pub(super) fn services_menu(&mut self, anchor: HWND) -> io::Result<bool> {
        let choices = [
            "CloudAgents.Title",
            "AgentServices.Summary",
            "AgentServices.Mcp",
        ]
        .map(|key| (self.locale.get(key).to_owned(), true));
        match popup(self.window, anchor, choices) {
            Some(0) => self.open_cloud_agents(None),
            Some(1) => self.project_summary(),
            Some(2) => self.configure_mcp(),
            _ => Ok(false),
        }
    }

    pub(super) fn poll_services(&mut self) {
        self.poll_cloud_agents();
        self.update_mcp();
    }
}

fn localized_state(locale: Locale, status: &str) -> String {
    locale
        .get(&format!("AgentServices.State.{status}"))
        .to_owned()
}

fn failure_text(locale: Locale, source: &str, failure: Failure) -> String {
    match failure {
        Failure::MissingToken(variable) => locale
            .get("AgentServices.MissingToken")
            .replace("{0}", source)
            .replace("{1}", variable),
        _ => {
            let detail = match failure {
                Failure::Http(status) => format!("HTTP {status}"),
                _ => locale.get("AgentServices.Unavailable").to_owned(),
            };
            locale
                .get("AgentServices.RequestFailed")
                .replace("{0}", source)
                .replace("{1}", &detail)
        }
    }
}
