use crate::{process_start, unavailable};
use serde::Deserialize;
use std::{
    collections::HashMap,
    io::{self, Read, Write},
    os::unix::{
        fs::{FileTypeExt, MetadataExt},
        net::UnixStream,
    },
    path::Path,
    time::Duration,
};
use windowdock_platform::{Backend, Capabilities, Rect, Window, WindowId};

const RUN_COMMAND: u32 = 0;
const GET_TREE: u32 = 4;
const GET_VERSION: u32 = 7;
const MAGIC: &[u8; 6] = b"i3-ipc";
const MAX_REPLY: usize = 8 * 1024 * 1024;
const IPC_TIMEOUT: Duration = Duration::from_secs(2);

#[cfg(test)]
mod tests;

pub(crate) struct Sway {
    ipc: Ipc,
    seen: HashMap<WindowId, Identity>,
    original: HashMap<WindowId, Observed>,
}

impl Sway {
    pub(crate) fn connect(path: &Path) -> io::Result<Self> {
        let metadata = path.symlink_metadata()?;
        let user = rustix::process::geteuid();
        if !metadata.file_type().is_socket() || metadata.uid() != user.as_raw() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "SWAYSOCK must be a socket owned by the current user.",
            ));
        }
        let stream = UnixStream::connect(path)?;
        if rustix::net::sockopt::socket_peercred(&stream)?.uid != user {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "The Sway IPC peer belongs to a different user.",
            ));
        }
        stream.set_read_timeout(Some(IPC_TIMEOUT))?;
        stream.set_write_timeout(Some(IPC_TIMEOUT))?;
        let mut ipc = Ipc(stream);
        let version: Version = ipc.request(GET_VERSION, b"")?;
        if version.human_readable.is_empty()
            || version
                .variant
                .as_deref()
                .is_some_and(|variant| variant != "sway")
        {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "SWAYSOCK does not refer to a supported Sway server.",
            ));
        }
        Ok(Self {
            ipc,
            seen: HashMap::new(),
            original: HashMap::new(),
        })
    }

    fn discover(&mut self) -> io::Result<Vec<Observed>> {
        let tree: Node = self.ipc.request(GET_TREE, b"")?;
        let mut observed = Vec::new();
        tree.collect(None, false, &mut observed);
        Ok(observed)
    }

    fn current(&mut self, id: WindowId) -> io::Result<Observed> {
        let current = self
            .discover()?
            .into_iter()
            .find(|window| window.window.id == id)
            .ok_or_else(unavailable)?;
        if self
            .seen
            .get(&id)
            .is_some_and(|seen| *seen != current.identity)
            || self
                .original
                .get(&id)
                .is_some_and(|saved| saved.identity != current.identity)
        {
            return Err(unavailable());
        }
        Ok(current)
    }

    fn set_bounds(&mut self, id: WindowId, bounds: Rect) -> io::Result<()> {
        // Only numeric IDs and coordinates enter this command. Window titles,
        // app IDs and workspace names are never interpreted as Sway commands.
        let criteria = format!("[con_id={}]", id.0);
        let command = format!(
            "{criteria} resize set width {} px height {} px; {criteria} move absolute position {} px {} px",
            bounds.width, bounds.height, bounds.x, bounds.y
        );
        self.ipc.command(&command, 2)
    }

    fn recover_bounds(&mut self, saved: &Observed) -> io::Result<()> {
        let id = saved.window.id;
        let current = self.current(id)?;
        if current.workspace.id != saved.workspace.id {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Sway moved the window to another workspace. Move it back before restoring its bounds.",
            ));
        }
        current.validate_bounds(saved.window.bounds)?;
        self.set_bounds(id, saved.window.bounds)
    }
}

impl Backend for Sway {
    fn name(&self) -> &'static str {
        "sway"
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            discover: true,
            arrange: true,
            focus: true,
            restore: true,
            ..Capabilities::default()
        }
    }

    fn windows(&mut self) -> io::Result<Vec<Window>> {
        let observed = self.discover()?;
        let mut current = HashMap::with_capacity(observed.len());
        for row in &observed {
            let id = row.window.id;
            let identity = self
                .seen
                .remove(&id)
                .unwrap_or_else(|| row.identity.clone());
            current.insert(id, identity);
        }
        self.seen = current;
        Ok(observed.into_iter().map(|row| row.window).collect())
    }

    fn focused(&mut self) -> io::Result<Option<WindowId>> {
        Ok(self
            .discover()?
            .into_iter()
            .find(|row| row.focused)
            .map(|row| row.window.id))
    }

    fn arrange(&mut self, id: WindowId, bounds: Rect) -> io::Result<()> {
        let current = self.current(id)?;
        current.validate_bounds(bounds)?;
        if current.window.bounds == bounds {
            return Ok(());
        }
        let inserted = !self.original.contains_key(&id);
        self.original.entry(id).or_insert_with(|| current.clone());
        if let Err(error) = self.set_bounds(id, bounds) {
            // RUN_COMMAND can report a partial failure. Put back the pre-call
            // bounds before returning and keep the original snapshot if that fails.
            if self.recover_bounds(&current).is_ok() && inserted {
                self.original.remove(&id);
            }
            return Err(error);
        }
        Ok(())
    }

    fn focus(&mut self, id: WindowId) -> io::Result<()> {
        self.current(id)?;
        self.ipc.command(&format!("[con_id={}] focus", id.0), 1)
    }

    fn restore(&mut self, id: WindowId) -> io::Result<()> {
        let Some(saved) = self.original.get(&id).cloned() else {
            return Ok(());
        };
        match self.recover_bounds(&saved) {
            Ok(()) => {
                self.original.remove(&id);
                Ok(())
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                self.original.remove(&id);
                Err(error)
            }
            result => result,
        }
    }
}

impl Drop for Sway {
    fn drop(&mut self) {
        let ids: Vec<_> = self.original.keys().copied().collect();
        for id in ids {
            let _ = self.restore(id);
        }
    }
}

struct Ipc(UnixStream);

impl Ipc {
    fn request<T: serde::de::DeserializeOwned>(
        &mut self,
        kind: u32,
        payload: &[u8],
    ) -> io::Result<T> {
        let size = u32::try_from(payload.len()).map_err(io::Error::other)?;
        let mut header = [0; 14];
        header[..6].copy_from_slice(MAGIC);
        header[6..10].copy_from_slice(&size.to_ne_bytes());
        header[10..].copy_from_slice(&kind.to_ne_bytes());
        self.0.write_all(&header)?;
        self.0.write_all(payload)?;

        self.0.read_exact(&mut header)?;
        let length = u32::from_ne_bytes(header[6..10].try_into().unwrap()) as usize;
        let reply_kind = u32::from_ne_bytes(header[10..].try_into().unwrap());
        if &header[..6] != MAGIC || reply_kind != kind || length > MAX_REPLY {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid Sway IPC reply.",
            ));
        }
        let mut reply = vec![0; length];
        self.0.read_exact(&mut reply)?;
        serde_json::from_slice(&reply)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }

    fn command(&mut self, command: &str, expected_replies: usize) -> io::Result<()> {
        let replies: Vec<CommandReply> = self.request(RUN_COMMAND, command.as_bytes())?;
        if let Some(failure) = replies.iter().find(|reply| !reply.success) {
            return Err(io::Error::other(
                failure
                    .error
                    .as_deref()
                    .unwrap_or("Sway could not apply the window operation."),
            ));
        }
        if replies.len() != expected_replies {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Sway did not report every window operation separately.",
            ));
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct CommandReply {
    success: bool,
    error: Option<String>,
}

#[derive(Deserialize)]
struct Version {
    human_readable: String,
    variant: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Identity {
    pid: u32,
    start: Option<u64>,
    app_id: Option<String>,
    xwayland_window: Option<u32>,
}

#[derive(Clone)]
struct Observed {
    window: Window,
    identity: Identity,
    workspace: Workspace,
    floating: bool,
    focused: bool,
    fullscreen: bool,
}

impl Observed {
    fn validate_bounds(&self, desired: Rect) -> io::Result<()> {
        if !self.floating || self.fullscreen {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Sway arrangement requires an existing floating window outside fullscreen.",
            ));
        }
        if !contains(self.workspace.bounds, desired) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "The target bounds must fit the current Sway workspace.",
            ));
        }
        Ok(())
    }
}

fn contains(outer: Rect, inner: Rect) -> bool {
    inner.width > 0
        && inner.height > 0
        && inner.x >= outer.x
        && inner.y >= outer.y
        && i64::from(inner.x) + i64::from(inner.width)
            <= i64::from(outer.x) + i64::from(outer.width)
        && i64::from(inner.y) + i64::from(inner.height)
            <= i64::from(outer.y) + i64::from(outer.height)
}

#[derive(Clone, Copy)]
struct Workspace {
    id: u64,
    bounds: Rect,
}

#[derive(Deserialize)]
struct Node {
    id: u64,
    #[serde(rename = "type")]
    kind: String,
    name: Option<String>,
    pid: Option<u32>,
    app_id: Option<String>,
    window: Option<u32>,
    rect: Option<SwayRect>,
    #[serde(default)]
    visible: bool,
    #[serde(default)]
    focused: bool,
    #[serde(default)]
    fullscreen_mode: u32,
    #[serde(default)]
    nodes: Vec<Node>,
    #[serde(default)]
    floating_nodes: Vec<Node>,
}

#[derive(Clone, Copy, Deserialize)]
struct SwayRect {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

impl From<SwayRect> for Rect {
    fn from(rect: SwayRect) -> Self {
        Self {
            x: rect.x,
            y: rect.y,
            width: rect.width,
            height: rect.height,
        }
    }
}

impl Node {
    fn collect(&self, workspace: Option<Workspace>, floating: bool, windows: &mut Vec<Observed>) {
        if self.kind == "output" && self.name.as_deref() == Some("__i3") {
            return;
        }
        let workspace = if self.kind == "workspace" {
            self.rect.map(|bounds| Workspace {
                id: self.id,
                bounds: bounds.into(),
            })
        } else {
            workspace
        };
        if let (Some(workspace), Some(pid), Some(bounds)) = (workspace, self.pid, self.rect)
            && (self.app_id.is_some() || self.window.is_some())
            && pid != 0
            && pid != std::process::id()
            && matches!(self.kind.as_str(), "con" | "floating_con")
        {
            windows.push(Observed {
                window: Window {
                    id: WindowId(self.id),
                    title: self.name.clone().unwrap_or_default(),
                    process_id: Some(pid),
                    bounds: bounds.into(),
                    visible: self.visible,
                },
                identity: Identity {
                    pid,
                    start: process_start(pid),
                    app_id: self.app_id.clone(),
                    xwayland_window: self.window,
                },
                workspace,
                floating: floating || self.kind == "floating_con",
                focused: self.focused,
                fullscreen: self.fullscreen_mode != 0,
            });
        }
        for node in &self.nodes {
            node.collect(workspace, floating, windows);
        }
        for node in &self.floating_nodes {
            node.collect(workspace, true, windows);
        }
    }
}
