//! Native window arrangement through the public macOS Accessibility API.
//!
//! Window frames use desktop points measured from the top left of the main
//! screen. Window identifiers are valid only for the lifetime of the backend.
//! Regular applications must expose windows to Accessibility and may refuse a
//! geometry or focus request. Discovery and placement require Accessibility
//! permission and do not use screen capture APIs.
#![cfg(target_os = "macos")]

mod ax;

use std::{
    collections::{HashMap, HashSet},
    io,
};

use objc2::rc::{Retained, autoreleasepool};
use objc2_app_kit::{
    NSApplicationActivationOptions, NSApplicationActivationPolicy, NSRunningApplication,
    NSWorkspace,
};
use objc2_application_services::AXUIElement;
use objc2_core_foundation::CFRetained;
use objc2_foundation::NSLocale;
use windowdock_platform::{Backend, Capabilities, Permission, Rect, Window, WindowId};

use crate::ax::{Accessibility, Frame, Metadata};

type Element = CFRetained<AXUIElement>;

fn external_pid(application: &NSRunningApplication) -> Option<i32> {
    let pid = application.processIdentifier();
    (pid > 0 && pid as u32 != std::process::id() && !application.isTerminated()).then_some(pid)
}

fn running_application(
    pid: i32,
    expected: &NSRunningApplication,
) -> io::Result<Retained<NSRunningApplication>> {
    if external_pid(expected) != Some(pid) {
        return Err(gone());
    }
    // AppKit prescribes instance equality to distinguish reused PIDs. A launch date
    // is available only for applications started through Launch Services.
    NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
        .filter(|app| &**app == expected && external_pid(app) == Some(pid))
        .ok_or_else(gone)
}

#[derive(Clone, Copy)]
struct Placement {
    frame: Frame,
    minimized: bool,
}

struct NativeWindow {
    id: WindowId,
    element: Element,
    original: Option<Placement>,
}

struct NativeApplication {
    instance: Retained<NSRunningApplication>,
    windows: Vec<NativeWindow>,
}

struct MacBackend {
    ax: Accessibility,
    applications: HashMap<i32, NativeApplication>,
    next_id: u64,
}

/// Open the current macOS desktop connection. Accessibility permission is
/// requested only by calling `Backend::request_permission`.
pub fn connect() -> io::Result<Box<dyn Backend>> {
    Ok(Box::new(MacBackend {
        ax: Accessibility::new(),
        applications: HashMap::new(),
        next_id: 0,
    }))
}

/// Read the first preferred macOS display language without requesting Accessibility.
pub fn display_locale() -> Option<String> {
    autoreleasepool(|_| {
        NSLocale::preferredLanguages()
            .firstObject()
            .map(|language| language.to_string())
            .filter(|language| !language.is_empty())
    })
}

impl MacBackend {
    fn require_permission(&self) -> io::Result<()> {
        if self.permission() == Permission::Granted {
            Ok(())
        } else {
            Err(ax::permission_denied())
        }
    }

    fn remember(
        &mut self,
        pid: i32,
        application: &Retained<NSRunningApplication>,
        element: Element,
    ) -> io::Result<WindowId> {
        let native = self
            .applications
            .entry(pid)
            .or_insert_with(|| NativeApplication {
                instance: application.clone(),
                windows: Vec::new(),
            });
        if native.instance != *application {
            native.instance = application.clone();
            native.windows.clear();
        }
        if let Some(window) = native
            .windows
            .iter_mut()
            .find(|window| window.element == element)
        {
            window.element = element;
            return Ok(window.id);
        }
        self.next_id = self.next_id.checked_add(1).ok_or_else(|| {
            io::Error::other("The macOS window identifier space has been exhausted.")
        })?;
        let id = WindowId(self.next_id);
        native.windows.push(NativeWindow {
            id,
            element,
            original: None,
        });
        Ok(id)
    }

    fn entry_mut(&mut self, pid: i32, id: WindowId) -> io::Result<&mut NativeWindow> {
        self.applications
            .get_mut(&pid)
            .and_then(|app| app.windows.iter_mut().find(|window| window.id == id))
            .ok_or_else(gone)
    }

    fn verified(&self, id: WindowId) -> io::Result<(i32, Retained<NSRunningApplication>, Element)> {
        self.require_permission()?;
        let (pid, instance, expected) = self
            .applications
            .iter()
            .find_map(|(&pid, app)| {
                app.windows
                    .iter()
                    .find(|window| window.id == id)
                    .map(|window| (pid, &app.instance, &window.element))
            })
            .ok_or_else(gone)?;
        let running = running_application(pid, instance)?;
        let application = ax::application_element(pid)?;
        let window = self
            .ax
            .windows(&application)?
            .into_iter()
            .find(|element| element == expected)
            .ok_or_else(gone)?;
        if ax::pid(&window)? != pid {
            return Err(gone());
        }
        ax::set_timeout(&window)?;
        running_application(pid, &running)?;
        Ok((pid, running, window))
    }

    fn discover(&mut self) -> io::Result<Vec<Window>> {
        self.require_permission()?;
        let applications = NSWorkspace::sharedWorkspace().runningApplications();
        let mut live = HashSet::new();
        let mut windows = Vec::new();

        for app in applications.to_vec() {
            let Some(pid) = external_pid(&app) else {
                continue;
            };
            live.insert(pid);
            if self
                .applications
                .get(&pid)
                .is_some_and(|known| known.instance != app)
            {
                self.applications.remove(&pid);
            }
            if app.activationPolicy() != NSApplicationActivationPolicy::Regular {
                continue;
            }
            let application = match ax::application_element(pid) {
                Ok(application) => application,
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => return Err(error),
                Err(_) => continue,
            };
            let elements = match self.ax.windows(&application) {
                Ok(elements) => elements,
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => return Err(error),
                Err(_) => continue,
            };
            if running_application(pid, &app).is_err() {
                continue;
            }
            if let Some(known) = self.applications.get_mut(&pid) {
                // Prune closed windows only after a successful listing. A timed-out application
                // can still respond to a later focus/restore request using its original identity.
                known
                    .windows
                    .retain(|window| elements.contains(&window.element));
            }
            let name = app
                .localizedName()
                .map_or_else(|| String::from("Application"), |name| name.to_string());
            let hidden = app.isHidden();
            for element in elements {
                if ax::pid(&element).ok() != Some(pid) || ax::set_timeout(&element).is_err() {
                    continue;
                }
                let metadata = match self.ax.metadata(&element) {
                    Ok(Some(metadata)) => metadata,
                    Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                        return Err(error);
                    }
                    _ => continue,
                };
                windows.push(self.window(pid, &app, element, metadata, &name, hidden)?);
            }
        }
        self.applications.retain(|pid, _| live.contains(pid));
        windows.sort_unstable_by_key(|window| window.id);
        Ok(windows)
    }

    fn window(
        &mut self,
        pid: i32,
        application: &Retained<NSRunningApplication>,
        element: Element,
        metadata: Metadata,
        app_name: &str,
        hidden: bool,
    ) -> io::Result<Window> {
        let id = self.remember(pid, application, element)?;
        Ok(Window {
            id,
            title: if metadata.title.trim().is_empty() {
                app_name.to_owned()
            } else {
                metadata.title
            },
            process_id: Some(pid as u32),
            bounds: metadata.frame.rect()?,
            visible: !hidden && !metadata.minimized,
        })
    }

    fn focused_window(&mut self) -> io::Result<Option<WindowId>> {
        self.require_permission()?;
        self.applications
            .retain(|&pid, app| external_pid(&app.instance) == Some(pid));
        let Some(app) = NSWorkspace::sharedWorkspace().frontmostApplication() else {
            return Ok(None);
        };
        let Some(pid) = external_pid(&app) else {
            return Ok(None);
        };
        if app.activationPolicy() != NSApplicationActivationPolicy::Regular {
            return Ok(None);
        }
        let application = ax::application_element(pid)?;
        let Some(element) = self.ax.focused(&application)? else {
            return Ok(None);
        };
        if ax::pid(&element)? != pid {
            return Ok(None);
        }
        ax::set_timeout(&element)?;
        if self.ax.metadata(&element)?.is_none() {
            return Ok(None);
        }
        running_application(pid, &app)?;
        self.remember(pid, &app, element).map(Some)
    }

    fn place_window(&mut self, id: WindowId, rect: Rect) -> io::Result<()> {
        let target = Frame::from_rect(rect)?;
        let (pid, _, window) = self.verified(id)?;
        if self.ax.is_fullscreen(&window)? || self.ax.is_minimized(&window)? {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Exit fullscreen or unminimize this window before arranging it.",
            ));
        }
        let frame = self.ax.frame(&window)?;
        if frame == target {
            return Ok(());
        }
        let entry = self.entry_mut(pid, id)?;
        let was_unmodified = entry.original.is_none();
        entry.original.get_or_insert(Placement {
            frame,
            minimized: false,
        });
        if let Err(error) = self.ax.place(&window, frame, target) {
            return match self.restore_frame(&window, frame) {
                Ok(()) => {
                    if was_unmodified {
                        self.entry_mut(pid, id)?.original = None;
                    }
                    Err(error)
                }
                Err(recovery) => Err(io::Error::new(
                    error.kind(),
                    format!("{error} Could not roll back the window: {recovery}"),
                )),
            };
        }
        Ok(())
    }

    fn restore_frame(&self, window: &AXUIElement, frame: Frame) -> io::Result<()> {
        let current = self.ax.frame(window)?;
        self.ax.place(window, current, frame)
    }

    fn focus_window(&mut self, id: WindowId) -> io::Result<()> {
        let (pid, app, window) = self.verified(id)?;
        let minimized = self.ax.is_minimized(&window)?;
        let mut was_unmodified = false;
        if minimized {
            let frame = self.ax.frame(&window)?;
            let entry = self.entry_mut(pid, id)?;
            was_unmodified = entry.original.is_none();
            entry.original.get_or_insert(Placement {
                frame,
                minimized: true,
            });
            self.ax.set_minimized(&window, false)?;
        }
        let result = self.activate_window(&app, &window);
        if result.is_err()
            && minimized
            && self.ax.set_minimized(&window, true).is_ok()
            && was_unmodified
        {
            self.entry_mut(pid, id)?.original = None;
        }
        result
    }

    fn activate_window(&self, app: &NSRunningApplication, window: &AXUIElement) -> io::Result<()> {
        let made_main = self.ax.set_main(window).is_ok();
        if !app.isActive()
            && !app.activateWithOptions(NSApplicationActivationOptions::empty())
            && !app.isActive()
        {
            return Err(io::Error::other("macOS did not activate this application."));
        }
        match self.ax.raise(window) {
            Err(error) if made_main && error.kind() == io::ErrorKind::Unsupported => Ok(()),
            result => result,
        }
    }

    fn restore_window(&mut self, id: WindowId) -> io::Result<()> {
        let (pid, _, window) = self.verified(id)?;
        let Some(original) = self.entry_mut(pid, id)?.original else {
            return Ok(());
        };
        if self.ax.is_fullscreen(&window)? {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Exit fullscreen before restoring this window.",
            ));
        }
        let current = self.ax.frame(&window)?;
        let minimized = self.ax.is_minimized(&window)?;
        if current != original.frame && minimized {
            self.ax.set_minimized(&window, false)?;
        }
        if let Err(error) = self.ax.place(&window, current, original.frame) {
            let _ = self.restore_frame(&window, current);
            if minimized {
                let _ = self.ax.set_minimized(&window, true);
            }
            return Err(error);
        }
        if self.ax.is_minimized(&window)? != original.minimized {
            self.ax.set_minimized(&window, original.minimized)?;
        }
        self.entry_mut(pid, id)?.original = None;
        Ok(())
    }
}

impl Backend for MacBackend {
    fn name(&self) -> &'static str {
        "macOS Accessibility"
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

    fn permission(&self) -> Permission {
        if ax::trusted() {
            Permission::Granted
        } else {
            Permission::Required
        }
    }

    fn request_permission(&mut self) -> io::Result<()> {
        if self.permission() != Permission::Granted {
            ax::prompt_for_permission()?;
        }
        Ok(())
    }

    fn windows(&mut self) -> io::Result<Vec<Window>> {
        autoreleasepool(|_| self.discover())
    }

    fn focused(&mut self) -> io::Result<Option<WindowId>> {
        autoreleasepool(|_| self.focused_window())
    }

    fn arrange(&mut self, id: WindowId, rect: Rect) -> io::Result<()> {
        autoreleasepool(|_| self.place_window(id, rect))
    }

    fn focus(&mut self, id: WindowId) -> io::Result<()> {
        autoreleasepool(|_| self.focus_window(id))
    }

    fn restore(&mut self, id: WindowId) -> io::Result<()> {
        autoreleasepool(|_| self.restore_window(id))
    }
}

fn gone() -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        "The original macOS window is no longer available.",
    )
}
