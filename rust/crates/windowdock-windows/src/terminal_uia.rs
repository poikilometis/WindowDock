use std::io::{self, ErrorKind};
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::*;

use crate::catalog::foreground_window;
use crate::terminal::{MAX_HISTORY, TerminalKind, TerminalWindow, unavailable};

pub(crate) enum Action<'a> {
    Tabs,
    Single,
    History,
    Focus { tab: &'a str, pane: u32 },
}

pub(crate) fn execute(terminal: TerminalWindow, action: Action<'_>) -> io::Result<String> {
    terminal.check()?;
    if terminal.kind != TerminalKind::WindowsTerminal {
        return Err(unavailable());
    }
    // SAFETY: this is an isolated worker with no windows. Initialize an MTA for UI Automation.
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
        .ok()
        .map_err(uia_error)?;
    let _apartment = Apartment;
    // SAFETY: CUIAutomation is the registered Microsoft UI Automation client. The returned
    // reference is scoped to the current COM apartment.
    let automation: IUIAutomation =
        unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }
            .map_err(uia_error)?;
    // SAFETY: HWND identity is checked before invoking the provider and verified by ID below.
    let root =
        unsafe { automation.ElementFromHandle(HWND(terminal.window.0 as _)) }.map_err(uia_error)?;
    // SAFETY: `root` is a live UI Automation interface on this COM worker thread.
    if unsafe { root.CurrentProcessId() }.map_err(uia_error)? as u32 != terminal.process_id {
        return Err(unavailable());
    }
    terminal.check()?;
    let target = TerminalProvider {
        automation,
        root,
        terminal,
    };
    match action {
        Action::Tabs => {
            let names: Vec<_> = target
                .tabs()?
                .into_iter()
                .map(|(name, _)| name)
                .take(128)
                .collect();
            serde_json::to_string(&names).map_err(io::Error::other)
        }
        Action::Single => {
            Ok((target.tabs()?.len() == 1 && target.visible_panes()?.len() == 1).to_string())
        }
        Action::History => target.history(),
        Action::Focus { tab, pane } => {
            target.focus(tab, pane)?;
            Ok(String::new())
        }
    }
}

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: this balances the worker's successful CoInitializeEx on the same thread.
        unsafe { CoUninitialize() };
    }
}

struct TerminalProvider {
    automation: IUIAutomation,
    root: IUIAutomationElement,
    terminal: TerminalWindow,
}

impl TerminalProvider {
    fn find(
        &self,
        property: UIA_PROPERTY_ID,
        value: VARIANT,
    ) -> io::Result<Vec<IUIAutomationElement>> {
        // SAFETY: both interfaces are live on this apartment. Limit search to the identified
        // terminal HWND's descendants, and pass an owned, correctly typed property value.
        unsafe {
            let condition = self
                .automation
                .CreatePropertyCondition(property, &value)
                .map_err(uia_error)?;
            let found = self
                .root
                .FindAll(TreeScope_Descendants, &condition)
                .map_err(uia_error)?;
            let length = found.Length().map_err(uia_error)?;
            if !(0..=1024).contains(&length) {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "The terminal exposed too many controls.",
                ));
            }
            (0..length)
                .map(|index| found.GetElement(index).map_err(uia_error))
                .collect()
        }
    }

    fn tabs(&self) -> io::Result<Vec<(String, IUIAutomationElement)>> {
        let controls = self.find(UIA_ControlTypePropertyId, UIA_TabItemControlTypeId.0.into())?;
        controls
            .into_iter()
            .filter_map(|tab| {
                // SAFETY: the tab is supplied by the already verified UI Automation window.
                match unsafe { tab.CurrentName() } {
                    Ok(name) if !name.is_empty() => Some(Ok((name.to_string(), tab))),
                    Ok(_) => None,
                    Err(error) => Some(Err(uia_error(error))),
                }
            })
            .collect()
    }

    fn visible_panes(&self) -> io::Result<Vec<IUIAutomationElement>> {
        let controls = self.find(UIA_IsTextPatternAvailablePropertyId, true.into())?;
        let mut panes = Vec::new();
        for control in controls {
            // SAFETY: the control belongs to the verified terminal's automation tree.
            unsafe {
                if control.CurrentClassName().map_err(uia_error)? != "TermControl"
                    || control.CurrentIsOffscreen().map_err(uia_error)?.as_bool()
                {
                    continue;
                }
                let bounds = control.CurrentBoundingRectangle().map_err(uia_error)?;
                panes.push((bounds.top, bounds.left, control));
            }
        }
        panes.sort_by_key(|(top, left, _)| (*top, *left));
        Ok(panes.into_iter().map(|(_, _, pane)| pane).collect())
    }

    fn focus(&self, name: &str, index: u32) -> io::Result<()> {
        self.require_foreground()?;
        let tabs = self.tabs()?;
        let mut matching = tabs.into_iter().filter(|(candidate, _)| candidate == name);
        let (_, tab) = matching.next().ok_or_else(unavailable)?;
        if matching.next().is_some() {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "More than one terminal tab has that name.",
            ));
        }
        self.require_foreground()?;
        // SAFETY: select the one verified tab through its documented UI Automation pattern.
        let selection: IUIAutomationSelectionItemPattern = unsafe {
            let selection: IUIAutomationSelectionItemPattern = tab
                .GetCurrentPatternAs(UIA_SelectionItemPatternId)
                .map_err(uia_error)?;
            selection.Select().map_err(uia_error)?;
            selection
        };
        wait_control(|| {
            self.require_foreground()?;
            // SAFETY: query this tab selection on its owning COM apartment.
            Ok(unsafe { selection.CurrentIsSelected() }
                .map_err(uia_error)?
                .as_bool())
        })?;

        // Selection updates before the XAML tree has replaced the old tab's panes.
        thread::sleep(Duration::from_millis(100));
        let panes = self.visible_panes()?;
        let pane = match (index, panes.len()) {
            (0, 1) => panes.first(),
            (0, _) => None,
            (index, _) => panes.get(index as usize - 1),
        }
        .ok_or_else(unavailable)?;
        self.require_foreground()?;
        // SAFETY: the live pane is part of the verified selected tab in the foreground HWND.
        unsafe {
            if !selection.CurrentIsSelected().map_err(uia_error)?.as_bool() {
                return Err(unavailable());
            }
            pane.SetFocus().map_err(uia_error)?;
        }
        wait_control(|| {
            self.require_foreground()?;
            // SAFETY: query focus on the same verified pane and COM apartment.
            unsafe {
                Ok(selection.CurrentIsSelected().map_err(uia_error)?.as_bool()
                    && pane.CurrentHasKeyboardFocus().map_err(uia_error)?.as_bool())
            }
        })
    }

    fn history(&self) -> io::Result<String> {
        let panes = self.visible_panes()?;
        let mut focused = None;
        for pane in &panes {
            // SAFETY: each pane belongs to the already verified window provider.
            if unsafe { pane.CurrentHasKeyboardFocus() }
                .map_err(uia_error)?
                .as_bool()
            {
                focused = Some(pane);
                break;
            }
        }
        self.terminal.check()?;
        // SAFETY: the window and pane are confined to the identified provider. TextPattern
        // provides read-only text, with an explicit length limit and no input or clipboard use.
        unsafe {
            let pattern: IUIAutomationTextPattern =
                match self.root.GetCurrentPatternAs(UIA_TextPatternId) {
                    Ok(pattern) => pattern,
                    Err(_) => {
                        let pane = focused
                            .or_else(|| (panes.len() == 1).then(|| &panes[0]))
                            .ok_or_else(unavailable)?;
                        pane.GetCurrentPatternAs(UIA_TextPatternId)
                            .map_err(uia_error)?
                    }
                };
            pattern
                .DocumentRange()
                .and_then(|range| range.GetText(MAX_HISTORY as i32))
                .map(|text| text.to_string())
                .map_err(uia_error)
        }
    }

    fn require_foreground(&self) -> io::Result<()> {
        self.terminal.check()?;
        if foreground_window() != Some(self.terminal.window) {
            return Err(io::Error::new(
                ErrorKind::WouldBlock,
                "The target terminal is no longer in the foreground.",
            ));
        }
        Ok(())
    }
}

fn wait_control(mut ready: impl FnMut() -> io::Result<bool>) -> io::Result<()> {
    let deadline = Instant::now() + Duration::from_millis(450);
    loop {
        if ready()? {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                ErrorKind::TimedOut,
                "Windows Terminal did not confirm the tab or pane.",
            ));
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn uia_error(error: windows::core::Error) -> io::Error {
    io::Error::other(format!(
        "Windows Terminal accessibility operation failed ({error})."
    ))
}
