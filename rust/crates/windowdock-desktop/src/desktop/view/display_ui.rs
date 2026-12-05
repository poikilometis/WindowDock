mod presentation;
mod profiles;
mod topology;
mod workspace_host;

use std::io;

use windowdock_l10n::Locale;
use windowdock_layout::{
    LayoutMetrics, LayoutMode, LayoutSettings, Rect, Size, plan_custom, plan_grid,
    project_to_work_area,
};
use windowdock_profile::{SavedPanel, Settings, Workspace};
use windowdock_windows::{
    ExternalMove, ExternalPlacement, Monitor, Rect as ScreenRect, monitors, place_external,
};
use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    UI::WindowsAndMessaging::*,
};

use super::{Desktop, terminal_ui::show_readonly_text};
use crate::desktop::ui::popup;
pub(in crate::desktop) use presentation::PRESENTATION_EVENT;
use presentation::Presentations;
pub(super) use presentation::{NOTICE_OPEN, NOTICE_RETURN};
use topology::{Topology, monitor_scale};

pub(in crate::desktop) const DISPLAY_TIMER: usize = 6;
const TIMER_MS: u32 = 40;
const ARRANGE: &str = "ExternalLayout.Arrange";
const MOVE_HOST: &str = "Workflow.MoveToDisplay";

#[derive(Default)]
pub(super) struct DisplayUi {
    arrangement: Option<Arrangement>,
    presentations: Presentations,
    topology: Topology,
}

struct Arrangement {
    monitor: Monitor,
    rows: Vec<PlacementRow>,
}

struct PlacementRow {
    panel: String,
    caption: String,
    progress: Progress,
}

enum Progress {
    Queued(ExternalMove),
    Complete(ExternalPlacement),
}

impl Desktop {
    pub(super) fn display_actions(&self) -> impl Iterator<Item = (String, bool)> {
        let current = &self.session.profile.settings.selected_workspace;
        let arrange = self.displays.arrangement.is_none()
            && self.session.profile.groups.panels.iter().any(|panel| {
                panel.workspace_id == *current
                    && self
                        .session
                        .live
                        .get(&panel.id)
                        .is_some_and(|handle| self.session.linked.contains_key(handle))
            });
        [
            (self.locale.get(ARRANGE).to_owned(), arrange),
            (self.locale.get(MOVE_HOST).to_owned(), true),
            (
                self.locale.get("Presentation.OpenOnDisplay").to_owned(),
                true,
            ),
            (
                self.locale.get("DisplayProfiles.Title").to_owned(),
                self.displays.topology.ready(),
            ),
        ]
        .into_iter()
    }

    pub(super) fn run_display_action(&mut self, index: usize, anchor: HWND) -> io::Result<bool> {
        match index {
            0 => self.arrange_linked(anchor),
            1 => self.move_to_display(anchor),
            2 => {
                let id = self.session.profile.settings.selected_workspace.clone();
                self.presentation_menu(anchor, &id)
            }
            3 => self.edit_display_profiles(),
            _ => Ok(false),
        }
    }

    fn select_monitor(&mut self, anchor: HWND) -> io::Result<Option<Monitor>> {
        let listed = monitors()?;
        if listed.is_empty() {
            self.display_gone();
            return Ok(None);
        }
        let items = listed
            .iter()
            .enumerate()
            .map(|(index, monitor)| (display_label(self.locale, index, monitor), true));
        let Some(chosen) = popup(self.window, anchor, items).and_then(|index| listed.get(index))
        else {
            return Ok(None);
        };
        let still_there = monitors()?.into_iter().find(|monitor| monitor == chosen);
        if still_there.is_none() {
            self.display_gone();
        }
        Ok(still_there)
    }

    fn arrange_linked(&mut self, anchor: HWND) -> io::Result<bool> {
        if self.displays.arrangement.is_some() {
            return Ok(false);
        }
        let Some(monitor) = self.select_monitor(anchor)? else {
            return Ok(false);
        };
        self.arrange_linked_on(monitor)?;
        Ok(false)
    }

    fn arrange_linked_on(&mut self, monitor: Monitor) -> io::Result<()> {
        let session = &self.session;
        let panels = session.panels();
        let settings = &session.profile.settings;
        let planned = planned_tiles(settings, settings.current(), &panels, &monitor);
        let linked: Vec<_> = planned
            .into_iter()
            .filter_map(|(panel, bounds)| {
                let candidate = session.linked.get(session.live.get(&panel.id)?)?;
                Some((panel, bounds, candidate))
            })
            .collect();
        if linked.is_empty() {
            return Ok(());
        }
        // SAFETY: Asynchronous confirmation uses a timer on our own live UI window.
        if unsafe { SetTimer(self.window, DISPLAY_TIMER, TIMER_MS, None) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let rows = linked
            .into_iter()
            .map(|(panel, bounds, window)| {
                let caption = if panel.alias.is_empty() {
                    &panel.title
                } else {
                    &panel.alias
                }
                .clone();
                let progress = bounds
                    .ok_or(ExternalPlacement::OutsideTile)
                    .and_then(|bounds| place_external(window, bounds))
                    .map_or_else(Progress::Complete, Progress::Queued);
                PlacementRow {
                    panel: panel.id.clone(),
                    caption,
                    progress,
                }
            })
            .collect();
        self.displays.arrangement = Some(Arrangement { monitor, rows });
        Ok(())
    }

    pub(in crate::desktop) fn tick_external_layout(&mut self) {
        let Some(arrangement) = &mut self.displays.arrangement else {
            return;
        };
        for row in &mut arrangement.rows {
            let Progress::Queued(request) = &mut row.progress else {
                continue;
            };
            let candidate = self
                .session
                .live
                .get(&row.panel)
                .and_then(|handle| self.session.linked.get(handle));
            let outcome = if candidate.is_some_and(|candidate| request.matches(candidate)) {
                request.poll()
            } else {
                Some(ExternalPlacement::Gone)
            };
            if let Some(outcome) = outcome {
                row.progress = Progress::Complete(outcome);
            }
        }
        if arrangement
            .rows
            .iter()
            .any(|row| matches!(row.progress, Progress::Queued(_)))
        {
            return;
        }
        // SAFETY: This cancels only the timer we registered on this window.
        unsafe { KillTimer(self.window, DISPLAY_TIMER) };
        let Some(arrangement) = self.displays.arrangement.take() else {
            return;
        };
        if !monitors().is_ok_and(|list| list.contains(&arrangement.monitor)) {
            self.display_gone();
            return;
        }
        let count = arrangement.rows.len();
        let placed = arrangement
            .rows
            .iter()
            .filter(|row| matches!(row.progress, Progress::Complete(ExternalPlacement::Placed)))
            .count();
        let summary = self
            .locale
            .get("ExternalLayout.Summary")
            .replace("{0}", &placed.to_string())
            .replace("{1}", &count.to_string());
        self.set_status(summary.clone());
        if placed == count {
            return;
        }
        let mut report = summary + "\n\n";
        for row in arrangement.rows {
            if let Progress::Complete(outcome) = row.progress {
                report.push_str(&row.caption);
                report.push_str(" · ");
                report.push_str(self.locale.get(outcome_key(outcome)));
                report.push('\n');
            }
        }
        if let Err(error) =
            show_readonly_text(self.window, self.locale, self.locale.get(ARRANGE), &report)
        {
            self.set_status(error.to_string());
        }
    }

    pub(in crate::desktop) fn cancel_external_layout(&mut self) {
        if self.displays.arrangement.take().is_some() {
            // SAFETY: Display changes cancel only our linked placement timer.
            unsafe { KillTimer(self.window, DISPLAY_TIMER) };
            self.display_gone();
        }
    }

    fn display_gone(&mut self) {
        self.set_status(
            self.locale
                .get("ExternalLayout.DisplayUnavailable")
                .to_owned(),
        );
    }

    fn move_to_display(&mut self, anchor: HWND) -> io::Result<bool> {
        let Some(monitor) = self.select_monitor(anchor)? else {
            return Ok(false);
        };
        let area = monitor.work_area;
        if area.width <= 0 || area.height <= 0 {
            self.display_gone();
            return Ok(false);
        }
        let mut bounds = RECT::default();
        // SAFETY: Reads the size of our live window into initialized output storage.
        if unsafe { GetWindowRect(self.window, &mut bounds) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let bounds = self.normal_bounds.unwrap_or(bounds);
        let factor = monitor_scale(&monitor);
        let old_to_new = factor * 96.0 / f64::from(self.dpi.max(96));
        let inset = scale(24, factor);
        let width = scale(bounds.right - bounds.left, old_to_new).min(area.width);
        let height = scale(bounds.bottom - bounds.top, old_to_new).min(area.height);
        let x = area.x + inset.min(area.width - width);
        let y = area.y + inset.min(area.height - height);
        self.position_main_for_display(
            Rect::new(x, y, width, height),
            self.last_visible_maximized(),
        )?;
        self.record_display_geometry();
        Ok(true)
    }
}

fn display_label(locale: Locale, index: usize, monitor: &Monitor) -> String {
    let name = if monitor.name.is_empty() {
        locale
            .get("Workflow.DisplayNumber")
            .replace("{0}", &(index + 1).to_string())
    } else {
        monitor.name.clone()
    };
    format!(
        "{name} · {} × {}",
        monitor.bounds.width, monitor.bounds.height
    )
}

fn scale(value: i32, factor: f64) -> i32 {
    (f64::from(value) * factor).round_ties_even().max(1.0) as i32
}

fn planned_tiles<'a>(
    settings: &Settings,
    tab: &Workspace,
    panels: &[&'a SavedPanel],
    monitor: &Monitor,
) -> Vec<(&'a SavedPanel, Option<ScreenRect>)> {
    let screen = monitor.work_area;
    let area = Rect::new(screen.x, screen.y, screen.width, screen.height);
    let factor = monitor_scale(monitor);
    let metrics = LayoutMetrics::new(
        Size::new(area.width, area.height),
        Size::new(
            scale(settings.min_width, factor),
            scale(settings.min_height, factor),
        ),
        scale(6, factor).max(2),
    );
    let project = |tile, extent| {
        let projected = project_to_work_area(tile, extent, area)?;
        Some(ScreenRect {
            x: projected.x,
            y: projected.y,
            width: projected.width,
            height: projected.height,
        })
    };
    if tab.layout == "custom"
        && let Some(splits) = tab.split_area()
        && let Some(plan) = plan_custom(&splits, metrics)
    {
        return panels
            .iter()
            .map(|&panel| {
                let bounds = plan
                    .tiles
                    .iter()
                    .find(|tile| tile.panel_id == Some(panel.id.as_str()))
                    .and_then(|tile| project(tile.bounds, plan.extent));
                (panel, bounds)
            })
            .collect();
    }
    let layout = LayoutSettings {
        mode: match tab.layout.as_str() {
            "master" => LayoutMode::Master,
            "dual" => LayoutMode::Dual,
            _ => LayoutMode::Grid,
        },
        columns: tab.columns,
        master_ratio: tab.master_ratio,
        primary_ratio: tab.primary_ratio,
        dual_ratio: tab.dual_ratio,
        column_weights: tab.column_weights.clone(),
        row_weights: tab.row_weights.clone(),
    };
    let count = panels
        .iter()
        .map(|panel| panel.order.saturating_add(1))
        .max()
        .unwrap_or(0)
        .max(tab.layout_slot_count);
    let plan = plan_grid(count, metrics, &layout);
    panels
        .iter()
        .map(|&panel| {
            let bounds = plan
                .tiles
                .get(panel.order)
                .and_then(|tile| project(*tile, plan.extent));
            (panel, bounds)
        })
        .collect()
}

fn outcome_key(outcome: ExternalPlacement) -> &'static str {
    match outcome {
        ExternalPlacement::Placed => "ExternalLayout.Placed",
        ExternalPlacement::Gone => "ExternalLayout.Gone",
        ExternalPlacement::Unresponsive => "ExternalLayout.Unresponsive",
        ExternalPlacement::OtherDesktop => "ExternalLayout.OtherDesktop",
        ExternalPlacement::FullScreen => "ExternalLayout.FullScreen",
        ExternalPlacement::WindowsRefused => "ExternalLayout.WindowsRefused",
        ExternalPlacement::OutsideTile => "ExternalLayout.OutsideTile",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windowdock_layout::SplitArea;

    #[test]
    fn external_tiles_preserve_slots_and_project_custom_layout_to_scaled_work_area() {
        let settings = Settings {
            min_width: 360,
            min_height: 260,
            ..Settings::default()
        };
        let mut tab = settings.current().clone();
        tab.columns = 2;
        tab.layout = "stack".into();
        tab.layout_slot_count = 6;
        let work_area = ScreenRect {
            x: -1600,
            y: 200,
            width: 1600,
            height: 500,
        };
        let monitor = Monitor {
            device: String::from("fixture"),
            name: String::new(),
            bounds: work_area,
            work_area,
            primary: false,
            dpi: 144,
        };
        let right = SavedPanel {
            id: "right".into(),
            order: 1,
            ..SavedPanel::default()
        };
        let last = SavedPanel {
            id: "last".into(),
            order: 4,
            ..SavedPanel::default()
        };
        let panels = [&right, &last];
        let preset = planned_tiles(&settings, &tab, &panels, &monitor);
        assert_eq!(preset.len(), 2);
        let right_bounds = preset[0].1.unwrap();
        let last_bounds = preset[1].1.unwrap();
        assert!(right_bounds.x > last_bounds.x + last_bounds.width);
        assert!(right_bounds.y < last_bounds.y);
        for (_, bounds) in preset {
            let bounds = bounds.unwrap();
            assert!(bounds.x >= work_area.x && bounds.x + bounds.width <= 0);
            assert!(bounds.y >= work_area.y && bounds.y + bounds.height <= 700);
        }

        tab.layout = "custom".into();
        let split = SplitArea::from_panels(&[last.id.clone(), right.id.clone()]).unwrap();
        tab.set_split_area(Some(&split)).unwrap();
        let custom = planned_tiles(&settings, &tab, &panels, &monitor);
        let right_bounds = custom[0].1.unwrap();
        let last_bounds = custom[1].1.unwrap();
        assert!(right_bounds.x > last_bounds.x + last_bounds.width);
        assert_eq!(right_bounds.y, last_bounds.y);
        assert_eq!(right_bounds.height, last_bounds.height);
    }
}
