use eframe::egui::{
    self, Align, Button, Color32, CornerRadius, Frame, Id, Layout, Margin, Pos2, Rect, RichText,
    ScrollArea, Sense, Stroke, Ui, vec2,
};

use crate::{
    app::Icon,
    viewport::{ACCENT, MUTED},
};

pub(crate) const DEFAULT_WIDTH: f32 = 306.0;
const HEADER_HEIGHT: f32 = 40.0;
const FOOTER_HEIGHT: f32 = 48.0;
const BODY_INSET: i8 = 12;
const CONTROL_HEIGHT: f32 = 28.0;
const FRAME_STROKE: f32 = 1.0;
const RADIUS: u8 = 8;

pub(crate) struct TaskAction {
    pub label: &'static str,
    pub enabled: bool,
    pub disabled_help: Option<String>,
    pub busy: Option<&'static str>,
}

#[derive(Default)]
pub(crate) struct TaskResponse {
    pub closed: bool,
    pub submitted: bool,
}

pub(crate) fn show(
    ctx: &egui::Context,
    canvas: Rect,
    id: &'static str,
    title: &str,
    icon: Icon,
    preferred_width: f32,
    contents: impl FnOnce(&mut Ui) -> TaskAction,
) -> TaskResponse {
    let bounds = canvas.shrink(10.0);
    let chrome_height = HEADER_HEIGHT + FOOTER_HEIGHT + 2.0 * FRAME_STROKE;
    if bounds.width() < 2.0 * FRAME_STROKE || bounds.height() < chrome_height {
        return TaskResponse::default();
    }
    let width = preferred_width.min(bounds.width() - 2.0 * FRAME_STROKE);
    let right = bounds.right() - width - 2.0 * FRAME_STROKE;
    let room_for_body = (bounds.height() - chrome_height).min(96.0);
    let lowest = (bounds.bottom() - chrome_height - room_for_body).max(bounds.top());
    let position_id = Id::new(id).with("position");
    let requested = ctx
        .data(|data| data.get_temp::<Pos2>(position_id))
        .unwrap_or_else(|| egui::pos2(right, bounds.top()));
    let position = egui::pos2(
        requested.x.clamp(bounds.left(), right.max(bounds.left())),
        requested.y.clamp(bounds.top(), lowest),
    );
    let height = bounds.bottom() - position.y;
    // Clip to the canvas without repositioning from the previous frame's card height.
    egui::Area::new(Id::new(id))
        .kind(egui::UiKind::Window)
        .fixed_pos(position)
        .constrain_to(bounds)
        .constrain(false)
        .default_size(vec2(width + 2.0 * FRAME_STROKE, height))
        .fade_in(false)
        .show(ctx, |ui| {
            ui.set_max_height(height);
            ui.spacing_mut().item_spacing.y = 0.0;
            let surface = ui.visuals().window_fill;
            let border = ui.visuals().widgets.noninteractive.bg_stroke.color;
            Frame::new()
                .fill(surface)
                .corner_radius(RADIUS)
                .stroke(Stroke::new(FRAME_STROKE, border))
                .shadow(ui.visuals().window_shadow)
                .show(ui, |ui| {
                    ui.set_width(width);
                    let (drag, header_close) = header(ui, title, icon);
                    let delta = drag.drag_delta();
                    if delta != egui::Vec2::ZERO {
                        ctx.data_mut(|data| data.insert_temp(position_id, position + delta));
                        ctx.request_repaint();
                    }

                    let action = ScrollArea::vertical()
                        .id_salt("fields")
                        .max_height((height - chrome_height).max(0.0))
                        .min_scrolled_height(0.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            Frame::new()
                                .inner_margin(Margin::same(BODY_INSET))
                                .show(ui, |ui| {
                                    ui.spacing_mut().item_spacing.y = 7.0;
                                    contents(ui)
                                })
                                .inner
                        })
                        .inner;

                    let mut response = footer(ui, action);
                    response.closed |= header_close;
                    response
                })
                .inner
        })
        .inner
}

fn header(ui: &mut Ui, title: &str, icon: Icon) -> (egui::Response, bool) {
    let (band, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), HEADER_HEIGHT), Sense::hover());
    let close_rect = Rect::from_center_size(
        egui::pos2(band.right() - 21.0, band.center().y),
        vec2(26.0, 26.0),
    );
    let title_band = Rect::from_min_max(band.min, egui::pos2(close_rect.left(), band.bottom()));
    let drag = ui.interact(
        title_band,
        ui.make_persistent_id("title-drag"),
        Sense::drag(),
    );
    let cursor = if drag.dragged() {
        egui::CursorIcon::Grabbing
    } else {
        egui::CursorIcon::Grab
    };
    let drag = drag.on_hover_and_drag_cursor(cursor);

    let icon_center = egui::pos2(band.left() + f32::from(BODY_INSET) + 10.0, band.center().y);
    icon.paint(ui.painter(), icon_center, ACCENT);
    let title_rect = Rect::from_min_max(
        egui::pos2(icon_center.x + 18.0, band.top()),
        egui::pos2(close_rect.left().max(icon_center.x + 18.0), band.bottom()),
    );
    let close = ui
        .place(
            close_rect,
            Button::new(RichText::new("×").size(17.0)).frame(false),
        )
        .on_hover_text("Close task panel")
        .clicked();
    ui.new_child(
        egui::UiBuilder::new()
            .max_rect(title_rect)
            .layout(Layout::left_to_right(Align::Center)),
    )
    .add(
        egui::Label::new(RichText::new(title).size(14.0).strong())
            .truncate()
            .selectable(false),
    );
    rule(ui, band, band.bottom());
    (drag, close)
}

fn footer(ui: &mut Ui, action: TaskAction) -> TaskResponse {
    let (band, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), FOOTER_HEIGHT), Sense::hover());
    ui.painter().rect_filled(
        band,
        CornerRadius {
            nw: 0,
            ne: 0,
            sw: RADIUS - 1,
            se: RADIUS - 1,
        },
        Color32::from_rgb(39, 50, 65),
    );
    rule(ui, band, band.top());

    let inner = band.shrink2(vec2(f32::from(BODY_INSET), 0.0));
    let mut row = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::right_to_left(Align::Center)),
    );
    row.spacing_mut().button_padding = vec2(12.0, 4.0);
    row.spacing_mut().item_spacing.x = 6.0;
    let primary = row.add_enabled(
        action.enabled,
        Button::new(RichText::new(action.label).strong())
            .fill(Color32::from_rgb(39, 84, 121))
            .stroke(Stroke::new(1.0_f32, Color32::from_rgb(76, 136, 179)))
            .min_size(vec2(105.0, CONTROL_HEIGHT)),
    );
    let submitted = primary.clicked();
    if let Some(message) = action.disabled_help {
        primary.on_disabled_hover_text(message);
    }
    let closed = row
        .add_sized([64.0, CONTROL_HEIGHT], Button::new("Close"))
        .clicked();
    if let Some(message) = action.busy {
        let status_rect = Rect::from_min_max(
            inner.min,
            egui::pos2(row.available_rect_before_wrap().right(), inner.bottom()),
        );
        ui.new_child(
            egui::UiBuilder::new()
                .max_rect(status_rect)
                .layout(Layout::left_to_right(Align::Center)),
        )
        .spinner()
        .on_hover_text(message);
    }
    TaskResponse { closed, submitted }
}

pub(crate) fn task_study_name(ui: &mut Ui, name: &str) {
    ui.add(egui::Label::new(RichText::new(name).size(12.0).color(MUTED)).truncate())
        .on_hover_text(name);
}

pub(crate) fn task_inputs(ui: &mut Ui, contents: impl FnOnce(&mut Ui)) {
    ui.scope(|ui| {
        let visuals = ui.visuals_mut();
        visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(74, 91, 112));
        visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT);
        visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, ACCENT);
        visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT);
        ui.spacing_mut().interact_size.y = CONTROL_HEIGHT;
        contents(ui);
    });
}

pub(crate) fn task_section(ui: &mut Ui, label: &str) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(12.0).strong().color(MUTED));
        let (line, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
        rule(ui, line, line.center().y);
    });
}

pub(crate) fn task_field(
    ui: &mut Ui,
    label: &str,
    help: Option<&dyn Fn(&mut Ui)>,
    field: impl FnOnce(&mut Ui, f32) -> egui::Response,
) -> egui::Response {
    ui.horizontal(|ui| {
        let label_width = ui.available_width() * 0.39;
        let label_response = ui
            .allocate_ui_with_layout(
                vec2(label_width, CONTROL_HEIGHT),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.set_width(label_width);
                    ui.add(egui::Label::new(label).truncate())
                },
            )
            .inner;
        let field = field(ui, ui.available_width()).labelled_by(label_response.id);
        if let Some(help) = help {
            field.union(label_response).on_hover_ui(help)
        } else {
            label_response.on_hover_text(label);
            field
        }
    })
    .inner
}

fn rule(ui: &Ui, band: Rect, y: f32) {
    ui.painter().hline(
        band.x_range(),
        y,
        ui.visuals().widgets.noninteractive.bg_stroke,
    );
}
