use std::{
    io,
    path::Path,
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

use serde_json::json;
use windowdock_agent::{ActivityTracker, ContextQuery, ContextServer};

use super::workspace::Session;

pub(super) struct ContextWorker {
    stop: Arc<AtomicBool>,
    data: Arc<RwLock<[Arc<[u8]>; 2]>>,
    last_generation: Option<(u64, u64)>,
}

impl ContextWorker {
    pub fn start(install: &Path, profile: &Path) -> io::Result<Self> {
        let mut server = ContextServer::bind(install, profile)?;
        let stop = Arc::new(AtomicBool::new(false));
        let data = Arc::new(RwLock::new([
            Arc::<[u8]>::from(&b"[]"[..]),
            Arc::<[u8]>::from(&b"{\"local\":[],\"cloud\":[]}"[..]),
        ]));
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
                            let index = match query {
                                ContextQuery::Workspaces => 0,
                                ContextQuery::AgentAttention => 1,
                            };
                            Some(Arc::clone(&worker_data.read().ok()?[index]))
                        })
                        .is_err()
                    {
                        thread::sleep(Duration::from_millis(100));
                    }
                }
            })?;
        Ok(Self {
            stop,
            data,
            last_generation: None,
        })
    }

    pub fn update(&mut self, session: &Session, activity: &ActivityTracker, activity_version: u64) {
        let generation = (session.generation, activity_version);
        if self.last_generation == Some(generation) {
            return;
        }
        let settings = &session.profile.settings;
        let workspaces: Vec<_> = settings.workspaces.iter().take(100).map(|tab| json!({
            "id": label(&tab.id),
            "name": label(&tab.name),
            "selected": tab.id == settings.selected_workspace,
            "layout": label(&tab.layout),
            "panels": session.members(&tab.id).filter(|panel| session.linked.contains_key(&panel.id)).count(),
        })).collect();
        let attention: Vec<_> = activity.activities().into_iter()
            .filter(|activity| activity.needs_attention())
            .take(100)
            .map(|activity| {
                let panel = activity.panel_id.as_deref().and_then(|id| {
                    session.profile.groups.panels.iter().find(|panel| panel.id == id)
                });
                json!({
                    "provider": activity.signal.provider.map(|provider| provider.name()),
                    "status": activity.signal.status,
                    "label": panel.map(|panel| label(if panel.alias.is_empty() { &panel.process_name } else { &panel.alias })),
                    "workspace": panel.and_then(|panel| settings.workspace(&panel.workspace_id)).map(|tab| label(&tab.name)),
                    "since": windowdock_services::timestamp(activity.state_since).map(|value| value.to_string()),
                })
            }).collect();
        if let Ok(mut data) = self.data.write() {
            *data = [
                json!(workspaces).to_string().into_bytes().into(),
                json!({"local": attention, "cloud": []})
                    .to_string()
                    .into_bytes()
                    .into(),
            ];
            self.last_generation = Some(generation);
        }
    }
}

impl Drop for ContextWorker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

fn label(value: &str) -> String {
    value
        .chars()
        .filter(|ch| !ch.is_control())
        .take(96)
        .collect()
}
