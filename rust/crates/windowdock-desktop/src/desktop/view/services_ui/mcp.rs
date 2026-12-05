use std::{
    env, io,
    path::Path,
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

use serde_json::{Value, json};
use windowdock_agent::{ContextQuery, ContextServer};
use windowdock_l10n::Locale;
use windowdock_services::{mcp::vscode_configuration, timestamp};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::{Controls::EM_SETSEL, WindowsAndMessaging::*},
};

use super::{Desktop, controls::*};
use crate::{agent_cli::install_dir, desktop::dialogs::DialogTemplate};

#[derive(Clone, Default)]
struct ContextData {
    workspace: Arc<[u8]>,
    attention: Arc<[u8]>,
}

pub(super) struct McpWorker {
    stop: Arc<AtomicBool>,
    data: Arc<RwLock<ContextData>>,
}

impl McpWorker {
    pub fn start(profile: &Path) -> io::Result<Self> {
        let mut server = ContextServer::bind(&install_dir()?, profile)?;
        let stop = Arc::new(AtomicBool::new(false));
        let data = Arc::new(RwLock::new(ContextData::default()));
        let worker_data = Arc::clone(&data);
        let worker_stop = Arc::clone(&stop);
        thread::Builder::new()
            .name("windowdock-mcp".into())
            .spawn(move || {
                while !worker_stop.load(Ordering::Acquire) {
                    if server
                        .serve_once(Duration::from_millis(100), |query| {
                            if worker_stop.load(Ordering::Acquire) {
                                return None;
                            }
                            let data = worker_data.read().ok()?;
                            Some(Arc::clone(match query {
                                ContextQuery::Workspaces => &data.workspace,
                                ContextQuery::AgentAttention => &data.attention,
                            }))
                        })
                        .is_err()
                    {
                        thread::sleep(Duration::from_millis(40));
                    }
                }
            })?;
        Ok(Self { stop, data })
    }

    fn update(&self, data: ContextData) {
        if let Ok(mut current) = self.data.write() {
            *current = data;
        }
    }
}

impl Drop for McpWorker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

impl Desktop {
    pub(super) fn configure_mcp(&mut self) -> io::Result<bool> {
        let was_enabled = self.session.profile.settings.workspace_mcp_enabled;
        let config = vscode_configuration(&env::current_exe()?, self.session.path())?;
        let Some(enabled) = configure(self.window, self.locale, was_enabled, config)? else {
            return Ok(false);
        };
        if enabled && self.services.mcp.is_none() {
            self.start_mcp().map_err(|error| {
                let message = self
                    .locale
                    .get("AgentServices.RequestFailed")
                    .replace("{0}", self.locale.get("AgentServices.Mcp"))
                    .replace("{1}", &error.to_string());
                io::Error::new(error.kind(), message)
            })?;
        }
        if enabled != was_enabled {
            self.session.profile.settings.workspace_mcp_enabled = enabled;
            self.session.changed();
        }
        self.update_mcp();
        Ok(false)
    }

    pub(super) fn update_mcp(&mut self) {
        if !self.session.profile.settings.workspace_mcp_enabled {
            self.services.mcp.take();
            self.services.mcp_start_attempted = false;
            return;
        }
        if self.services.mcp.is_none() && !self.services.mcp_start_attempted {
            let _ = self.start_mcp();
        }
        if let Some(worker) = &self.services.mcp {
            worker.update(mcp_data(self));
        }
    }

    fn start_mcp(&mut self) -> io::Result<()> {
        self.services.mcp_start_attempted = true;
        self.services.mcp = Some(McpWorker::start(self.session.path())?);
        Ok(())
    }
}

fn mcp_data(desktop: &Desktop) -> ContextData {
    let session = &desktop.session;
    let settings = &session.profile.settings;
    let panels: Vec<_> = session.live_panels().collect();
    let workspaces: Vec<_> = settings
        .workspaces
        .iter()
        .take(100)
        .map(|tab| {
            json!({
                "id": label(&tab.id),
                "name": label(&tab.name),
                "selected": tab.id == settings.selected_workspace,
                "layout": label(&tab.layout),
                "panels": panels.iter().filter(|panel| panel.workspace_id == tab.id).count(),
            })
        })
        .collect();
    let local: Vec<_> = desktop
        .agents
        .as_ref()
        .into_iter()
        .flat_map(|agents| agents.activity.activities())
        .filter(|item| item.needs_attention())
        .take(100)
        .map(|item| {
            let panel = item
                .panel_id
                .as_deref()
                .and_then(|id| panels.iter().find(|panel| panel.id == id));
            let workspace = panel
                .and_then(|panel| settings.workspace(&panel.workspace_id))
                .map(|tab| label(&tab.name));
            json!({
                "provider": item.signal.provider.map(|provider| provider.name()),
                "status": item.signal.status,
                "label": panel.map(|panel| panel_label(&panel.alias, &panel.process_name)),
                "workspace": workspace,
                "since": timestamp(item.state_since).map(|time| time.to_string()),
            })
        })
        .collect();
    let cloud: Vec<_> = desktop
        .services
        .cloud
        .result
        .agents
        .iter()
        .filter(|item| item.state.needs_attention())
        .take(30)
        .map(|item| {
            json!({
                "provider": item.provider.name(),
                "status": item.state.key(),
                "name": label(&item.title),
            })
        })
        .collect();
    ContextData {
        workspace: json_bytes(json!(workspaces)),
        attention: json_bytes(json!({ "local": local, "cloud": cloud })),
    }
}

fn json_bytes(value: Value) -> Arc<[u8]> {
    value.to_string().into_bytes().into()
}

fn panel_label(alias: &str, process: &str) -> String {
    let alias = label(alias);
    if alias.trim().is_empty() {
        label(process)
    } else {
        alias
    }
}

fn label(text: &str) -> String {
    text.chars()
        .filter(|ch| !ch.is_control())
        .take(96)
        .collect()
}

const ENABLE: u16 = 101;
const CONFIGURATION: u16 = 102;
const COPY: u16 = 103;

struct McpEditor {
    config: String,
    enabled: bool,
    result: Option<bool>,
}

fn configure(
    owner: HWND,
    locale: Locale,
    enabled: bool,
    config: String,
) -> io::Result<Option<bool>> {
    let mut dialog = DialogTemplate::new(locale.get("AgentServices.Mcp"), [342, 192]);
    label_item(
        &mut dialog,
        [10, 10, 322, 20],
        locale.get("AgentServices.McpHelp"),
    );
    checkbox_item(
        &mut dialog,
        ENABLE,
        [10, 35, 322, 16],
        locale.get("AgentServices.McpEnable"),
    );
    label_item(
        &mut dialog,
        [10, 56, 322, 12],
        locale.get("AgentServices.McpConfig"),
    );
    edit_item(&mut dialog, CONFIGURATION, [10, 70, 322, 86], true, true);
    button_item(
        &mut dialog,
        COPY,
        [10, 165, 80, 16],
        locale.get("AgentServices.Copy"),
    );
    standard_buttons(&mut dialog, locale, 342, 165);
    let mut editor = McpEditor {
        config,
        enabled,
        result: None,
    };
    // SAFETY: The dialog keeps its state pointer only during the synchronous call.
    unsafe { dialog.show(owner, Some(editor_proc), (&raw mut editor) as LPARAM)? };
    Ok(editor.result)
}

unsafe extern "system" fn editor_proc(
    window: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> isize {
    // SAFETY: The modal dialog owns all controls for this procedure. The stack state
    // pointer is valid until DialogBoxIndirectParamW returns.
    unsafe {
        if msg == WM_INITDIALOG {
            SetWindowLongPtrW(window, GWLP_USERDATA, lparam);
            let editor = &*(lparam as *const McpEditor);
            set_check(window, ENABLE, editor.enabled);
            set_text(window, CONFIGURATION, &editor.config.replace('\n', "\r\n"));
            return 1;
        }
        if msg == WM_COMMAND {
            match wparam as u16 {
                COPY => {
                    let text = GetDlgItem(window, i32::from(CONFIGURATION));
                    SendMessageW(text, EM_SETSEL, 0, -1);
                    SendMessageW(text, WM_COPY, 0, 0);
                    SendMessageW(text, EM_SETSEL, 0, 0);
                    return 1;
                }
                command if command == IDOK as u16 => {
                    let editor = GetWindowLongPtrW(window, GWLP_USERDATA) as *mut McpEditor;
                    (*editor).result = Some(checked(window, ENABLE));
                    EndDialog(window, 1);
                    return 1;
                }
                _ => {}
            }
        }
        cancel(window, msg, wparam)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_labels_use_the_process_if_no_alias_was_set() {
        assert_eq!(panel_label("", "WindowsTerminal"), "WindowsTerminal");
        assert_eq!(panel_label("\n ", "WindowsTerminal"), "WindowsTerminal");
        assert_eq!(
            panel_label("Build\n agent", "WindowsTerminal"),
            "Build agent"
        );
    }
}
