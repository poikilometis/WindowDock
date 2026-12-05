use std::fmt::Display;

use eframe::egui;

/// Supplies a persistent accessible name for a compact or icon-only control.
pub(super) fn name(response: &egui::Response, label: &str) {
    response
        .ctx
        .accesskit_node_builder(response.id, |node| node.set_label(label));
}

pub(super) fn action_name(response: &egui::Response, action: &str, target: impl Display) {
    response.ctx.accesskit_node_builder(response.id, |node| {
        node.set_label(format!("{action}, {target}"))
    });
}

pub(super) fn action(ui: &mut egui::Ui, action: &str, target: &str) -> egui::Response {
    let response = ui.button(action);
    action_name(&response, action, target);
    response
}

pub(super) fn prompt(ui: &mut egui::Ui, value: &mut String, label: &str, width: f32) {
    let response = ui
        .scope(|ui| {
            ui.visuals_mut().weak_text_color = Some(ui.visuals().text_color());
            ui.add(
                egui::TextEdit::singleline(value)
                    .hint_text(label)
                    .desired_width(width),
            )
        })
        .inner;
    name(&response, label);
}

/// Scroll just enough to expose a newly focused control in the page.
pub(super) fn reveal_focus(ui: &egui::Ui) {
    let response = ui
        .memory(egui::Memory::focused)
        .and_then(|id| ui.ctx().read_response(id));
    if let Some(response) = response
        && response.layer_id == ui.layer_id()
        && response.gained_focus()
        && !ui.clip_rect().contains_rect(response.rect)
    {
        response.scroll_to_me_animation(None, egui::style::ScrollAnimation::none());
    }
}
