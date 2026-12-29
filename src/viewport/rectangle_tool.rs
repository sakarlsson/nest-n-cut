use eframe::egui::{
    self, Color32, CursorIcon, Frame, Id, Key, Layout, Pos2, Response, Stroke, TextEdit, Ui,
    UiBuilder,
};

use super::{
    ACCENT, CANVAS, Camera, Outline, Study, XY, apply_sheet, corners, rectangle, segment_pick,
    snapped, xy,
};

#[derive(Clone, Copy)]
pub(super) enum Edge {
    Bottom,
    Right,
    Top,
    Left,
}

impl Edge {
    pub(super) fn pick(sheet: &Outline, camera: &Camera, pointer: Pos2) -> Option<Self> {
        let bounds = sheet.bounds;
        let min = bounds.min();
        let max = bounds.max();
        if bounds.width() <= 0.0
            || bounds.height() <= 0.0
            || !sheet.shape.interiors().is_empty()
            || !sheet.shape.exterior().lines().all(|line| {
                (line.start.x == line.end.x && (line.start.x == min.x || line.start.x == max.x))
                    || (line.start.y == line.end.y
                        && (line.start.y == min.y || line.start.y == max.y))
            })
        {
            return None;
        }

        let [bottom_left, bottom_right, top_right, top_left] = corners(bounds);
        [
            (Self::Bottom, bottom_left, bottom_right),
            (Self::Right, bottom_right, top_right),
            (Self::Top, top_right, top_left),
            (Self::Left, top_left, bottom_left),
        ]
        .into_iter()
        .filter_map(|(edge, start, end)| {
            let segment = camera.segment(camera.project(start), camera.project(end))?;
            let (_, distance) = segment_pick(segment, pointer);
            (distance < 6.0_f32.powi(2)).then_some((edge, distance))
        })
        .min_by(|(_, a), (_, b)| a.total_cmp(b))
        .map(|(edge, _)| edge)
    }

    pub(super) fn cursor(self) -> CursorIcon {
        match self {
            Self::Left | Self::Right => CursorIcon::ResizeHorizontal,
            Self::Bottom | Self::Top => CursorIcon::ResizeVertical,
        }
    }
}

pub(super) struct Resize {
    pub(super) edge: Edge,
    pub(super) preview: geo::Rect,
    original: geo::Rect,
    start: XY,
}

impl Resize {
    pub(super) fn new(edge: Edge, bounds: geo::Rect, start: XY) -> Self {
        Self {
            edge,
            preview: bounds,
            original: bounds,
            start,
        }
    }

    pub(super) fn follow(&mut self, point: XY) {
        let delta = snapped(point - self.start);
        let mut min = self.original.min();
        let mut max = self.original.max();
        let width = self.original.width().min(1.0);
        let height = self.original.height().min(1.0);
        match self.edge {
            Edge::Bottom => min.y = (min.y + delta.y).min(max.y - height),
            Edge::Right => max.x = (max.x + delta.x).max(min.x + width),
            Edge::Top => max.y = (max.y + delta.y).max(min.y + height),
            Edge::Left => min.x = (min.x + delta.x).min(max.x - width),
        }
        self.preview = geo::Rect::new(min, max);
    }
}

pub(super) struct Draft {
    start: XY,
    offset: XY,
    direction: XY,
    dimensions: [String; 2],
    initial_drag: bool,
    focus: Option<usize>,
}

impl Draft {
    fn new(start: XY, initial_drag: bool) -> Self {
        Self {
            start,
            offset: xy(0.0, 0.0),
            direction: xy(1.0, 1.0),
            dimensions: Default::default(),
            initial_drag,
            focus: Some(0),
        }
    }

    fn follow(&mut self, point: XY) {
        self.offset = point - self.start;
        if self.offset.x != 0.0 {
            self.direction.x = self.offset.x.signum();
        }
        if self.offset.y != 0.0 {
            self.direction.y = self.offset.y.signum();
        }
    }

    pub(super) fn corners(&self) -> (XY, XY) {
        let [width, height] = self.dimensions.each_ref().map(|text| dimension(text));
        let end = self.start
            + xy(
                width.map_or(self.offset.x, |value| self.direction.x * value),
                height.map_or(self.offset.y, |value| self.direction.y * value),
            );
        (self.start, end)
    }

    fn can_finish(&self, end: XY) -> bool {
        let area = (end.x - self.start.x) * (end.y - self.start.y);
        area.is_finite()
            && area != 0.0
            && self
                .dimensions
                .iter()
                .all(|text| text.is_empty() || dimension(text).is_some())
    }
}

fn dimension(text: &str) -> Option<f64> {
    let value: f64 = text.trim().replace(',', ".").parse().ok()?;
    (value.is_finite() && value > 0.0).then_some(value)
}

fn field_ids(canvas: Id) -> [Id; 2] {
    [
        canvas.with("rectangle-width"),
        canvas.with("rectangle-height"),
    ]
}

pub(super) fn edit(
    response: &Response,
    study: &mut Study,
    camera: &Camera,
    press: Option<Pos2>,
    world: Option<XY>,
) {
    let clicked = response.clicked_by(egui::PointerButton::Primary);
    let stopped = response.drag_stopped_by(egui::PointerButton::Primary);
    let draft = match &mut study.view.rectangle {
        Some(draft) => draft,
        slot @ None => {
            let dragging = response.drag_started_by(egui::PointerButton::Primary);
            let start = if dragging {
                press.and_then(|point| camera.world(point))
            } else if clicked {
                world
            } else {
                None
            };
            let Some(start) = start.map(snapped) else {
                return;
            };
            let draft = slot.insert(Draft::new(start, dragging));
            if let Some(point) = world.map(snapped) {
                draft.follow(point);
            }
            study.status = "Type dimensions in mm · Tab switches X and Y · Click to finish".into();
            return;
        }
    };
    if (response.hovered() || clicked || stopped || response.dragged())
        && let Some(point) = world.map(snapped)
    {
        draft.follow(point);
    }
    let finish_drag =
        stopped && draft.initial_drag && draft.dimensions.iter().all(String::is_empty);
    if stopped {
        draft.initial_drag = false;
    }
    if clicked || finish_drag {
        let (start, end) = draft.corners();
        if draft.can_finish(end) {
            apply_sheet(study, rectangle(start, end));
        } else {
            let invalid = draft
                .dimensions
                .iter()
                .position(|text| !text.is_empty() && dimension(text).is_none());
            draft.focus = Some(invalid.unwrap_or(0));
            study.status =
                "Enter positive dimensions or move the pointer to size the rectangle".into();
        }
    }
}

pub(super) fn dimensions(ui: &mut Ui, response: &Response, draft: &mut Draft) {
    let ids = field_ids(response.id);
    let active = ui.memory(|memory| ids.iter().position(|&id| memory.has_focus(id)));
    let tab = active.is_some() && ui.input(|input| input.key_pressed(Key::Tab));
    if tab {
        ui.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
    }

    let mut fields = ui.new_child(
        UiBuilder::new()
            .max_rect(response.rect.shrink(12.0))
            .layout(Layout::top_down(egui::Align::Min)),
    );
    Frame::new()
        .fill(CANVAS)
        .stroke(Stroke::new(1.0_f32, ACCENT.gamma_multiply(0.55)))
        .corner_radius(5)
        .inner_margin(8)
        .show(&mut fields, |ui| {
            ui.horizontal(|ui| {
                for (index, label, size) in [
                    (0, "X width", draft.offset.x.abs()),
                    (1, "Y height", draft.offset.y.abs()),
                ] {
                    let text = &mut draft.dimensions[index];
                    let color = if text.is_empty() || dimension(text).is_some() {
                        ui.visuals().text_color()
                    } else {
                        Color32::LIGHT_RED
                    };
                    let label = ui.label(label);
                    let field = ui
                        .add(
                            TextEdit::singleline(text)
                                .id(ids[index])
                                .desired_width(68.0)
                                .hint_text(format!("{size:.0}"))
                                .text_color(color)
                                .return_key(None)
                                .lock_focus(true),
                        )
                        .labelled_by(label.id);
                    if field.changed() {
                        ui.ctx().request_repaint();
                    }
                }
                ui.label("mm");
            });
        });

    let next_focus = draft
        .focus
        .take()
        .or_else(|| active.filter(|_| tab).map(|index| 1 - index));
    if let Some(index) = next_focus {
        ui.memory_mut(|memory| memory.request_focus(ids[index]));
        ui.ctx().request_repaint();
    }
}
