use std::f64::consts::FRAC_PI_2;

use eframe::egui::{
    self, Align2, Color32, CursorIcon, FontId, Key, Mesh, Painter, PointerButton, Pos2, Rect,
    Response, Sense, Shape, Stroke, Ui, vec2,
};

use crate::{
    gcode::Motion,
    geometry::{
        EntryPoint, ORIGIN, Outline, Profile, ProfileContour, XY, bounds_of, corners, polygon,
        rectangle, rotate, union, xy,
    },
    study::Study,
    toolpath::{ARC_TOLERANCE, Toolpath, TravelMode},
};

mod rectangle_tool;
mod rotation_handle;

use rotation_handle::{Handle, Rotation};

pub const ACCENT: Color32 = Color32::from_rgb(89, 187, 241);
const PROGRAM_HIGHLIGHT: Color32 = Color32::from_rgb(255, 242, 120);
pub const MUTED: Color32 = Color32::from_rgb(153, 170, 190);
pub const CUT: Color32 = Color32::from_rgb(105, 235, 181);
pub const LEAD_IN: Color32 = Color32::from_rgb(255, 190, 96);
pub const LEAD_OUT: Color32 = Color32::from_rgb(190, 163, 255);
pub const TRAVEL: Color32 = Color32::from_rgb(147, 168, 206);
pub const HIGH_RETRACT: Color32 = Color32::from_rgb(239, 140, 199);
pub const SPACING_WARNING: Color32 = Color32::from_rgb(255, 155, 110);
const ENTRY_POINT: Color32 = Color32::from_rgb(246, 232, 127);
const DISABLED_CUT: Color32 = Color32::from_rgb(255, 102, 102);
const CANVAS: Color32 = Color32::from_rgb(30, 40, 54);
const GRID: Color32 = Color32::from_rgb(40, 53, 70);
const MAJOR: Color32 = Color32::from_rgb(53, 69, 89);
const STOCK: Color32 = Color32::from_rgb(113, 145, 178);
const PART: Color32 = Color32::from_rgb(186, 212, 232);
const NEAR_DEPTH: f64 = 0.05;
const MAX_TILT: f64 = FRAC_PI_2 - 0.14;

#[derive(Default)]
pub(crate) struct ViewMotion {
    pub pan: XY,
    pub log_zoom: f64,
    pub yaw: f64,
    pub pitch: f64,
    pub side_tilt: f64,
}

#[derive(Default, PartialEq, Eq, Clone, Copy)]
pub enum Tool {
    #[default]
    Select,
    CutContours,
    EntryPoints {
        remove: bool,
    },
    Rectangle,
    Polygon,
    Origin,
}

impl Tool {
    pub fn is_entry_points(self) -> bool {
        matches!(self, Self::EntryPoints { .. })
    }

    fn can_orbit(self) -> bool {
        matches!(
            self,
            Self::Select | Self::CutContours | Self::EntryPoints { .. }
        )
    }
}

#[derive(Default)]
enum Gesture {
    #[default]
    None,
    Move {
        start: XY,
        last: XY,
    },
    Resize(rectangle_tool::Resize),
    Rotate(Rotation),
}

pub struct View {
    pub tool: Tool,
    pub target: XY,
    pub orbit: bool,
    polygon: Vec<XY>,
    rectangle: Option<rectangle_tool::Draft>,
    gesture: Gesture,
    primary_orbit: bool,
    fit: bool,
    scale: f64,
    yaw: f64,
    pitch: f64,
    side_tilt: f64,
}

impl Default for View {
    fn default() -> Self {
        Self {
            tool: Tool::Select,
            target: ORIGIN,
            orbit: false,
            polygon: Vec::new(),
            rectangle: None,
            gesture: Gesture::None,
            primary_orbit: false,
            fit: true,
            scale: 1.0,
            yaw: 0.0,
            pitch: 0.0,
            side_tilt: 0.0,
        }
    }
}

impl View {
    pub(crate) fn shortcut_hints(
        &self,
        has_parts: bool,
        has_selection: bool,
        keyboard: bool,
    ) -> impl Iterator<Item = &'static str> {
        [
            match self.tool {
                Tool::Rectangle | Tool::Polygon => Some("Esc   Cancel sheet drawing"),
                Tool::Origin => Some("Esc   Cancel origin placement"),
                Tool::CutContours | Tool::EntryPoints { .. } => Some("Esc   Return to Select"),
                Tool::Select if matches!(self.gesture, Gesture::Resize(_)) => {
                    Some("Esc   Cancel sheet resize")
                }
                Tool::Select => None,
            },
            self.rectangle
                .is_some()
                .then_some("Tab   Switch width and height"),
            (keyboard && self.tool == Tool::Polygon && self.polygon.len() >= 3)
                .then_some("Enter   Finish polygon"),
            (keyboard && self.tool == Tool::Polygon && !self.polygon.is_empty())
                .then_some("Backspace   Remove last vertex"),
            (self.tool == Tool::Select && has_selection)
                .then_some("Ctrl+drag rotation grip   Free rotate"),
            (self.tool == Tool::Select && has_parts).then_some("Shift+click   Toggle selection"),
            self.tool.can_orbit().then_some("Ctrl+left-drag   Orbit"),
        ]
        .into_iter()
        .flatten()
    }

    pub fn moving_parts(&self) -> bool {
        matches!(self.gesture, Gesture::Move { .. } | Gesture::Rotate(_))
    }

    pub(crate) fn cancel_rotation(&mut self) {
        if matches!(self.gesture, Gesture::Rotate(_)) {
            self.gesture = Gesture::None;
        }
    }

    pub fn request_fit(&mut self) {
        self.fit = true;
    }

    pub fn set_tool(&mut self, tool: Tool) {
        self.tool = tool;
        self.polygon.clear();
        self.rectangle = None;
        self.gesture = Gesture::None;
        if !tool.can_orbit() {
            self.set_orbit(false);
        }
    }

    pub fn set_orbit(&mut self, orbit: bool) {
        self.orbit = orbit;
        self.yaw = if orbit { 34.0 } else { 0.0 };
        self.pitch = if orbit { 0.72 } else { 0.0 };
        self.side_tilt = 0.0;
        if orbit && !self.tool.can_orbit() {
            self.set_tool(Tool::Select);
        }
    }

    fn orbit_by(&mut self, yaw_degrees: f64, pitch_radians: f64, side_radians: f64) {
        if !self.tool.can_orbit()
            || (yaw_degrees == 0.0 && pitch_radians == 0.0 && side_radians == 0.0)
        {
            return;
        }
        self.orbit = true;
        self.yaw = (self.yaw + yaw_degrees).rem_euclid(360.0);
        self.pitch += pitch_radians;
        self.side_tilt += side_radians;
        // Keep the sheet far enough from edge-on for planar picking.
        let tilt_limit = (MAX_TILT / self.pitch.hypot(self.side_tilt)).min(1.0);
        self.pitch *= tilt_limit;
        self.side_tilt *= tilt_limit;
    }

    fn navigate(&mut self, rect: Rect, motion: ViewMotion) {
        if !self.tool.can_orbit() || self.moving_parts() {
            return;
        }
        self.orbit_by(motion.yaw, motion.pitch, motion.side_tilt);
        if motion.log_zoom != 0.0 {
            self.scale = (self.scale * motion.log_zoom.exp()).clamp(1e-8, 2000.0);
        }
        if motion.pan != ORIGIN {
            let camera = self.camera(rect);
            let pan = vec2(motion.pan.x as f32, motion.pan.y as f32);
            if let Some(point) = camera.world(camera.center + pan) {
                self.target = self.target - (point - camera.target);
            }
        }
    }

    // Apply yaw around the sheet normal, then the forward and sideways tilts.
    fn project_delta(&self, point: XY, z: f64) -> (XY, f64) {
        let rotated = rotate(point, self.yaw);
        let (sin_pitch, cos_pitch) = self.pitch.sin_cos();
        let (sin_side, cos_side) = self.side_tilt.sin_cos();
        let forward = rotated.y * sin_pitch - z * cos_pitch;
        let image = xy(
            rotated.x * cos_side - forward * sin_side,
            rotated.y * cos_pitch + z * sin_pitch,
        );
        (image, rotated.x * sin_side + forward * cos_side)
    }

    fn camera(&self, rect: Rect) -> Camera {
        let (image_x, depth_x) = self.project_delta(xy(1.0, 0.0), 0.0);
        let (image_y, depth_y) = self.project_delta(xy(0.0, 1.0), 0.0);
        let (height_image, height_depth) = self.project_delta(ORIGIN, 1.0);
        let width = f64::from(rect.width());
        let height = f64::from(rect.height());
        // Keep the plane's horizon beyond the viewport, including at a steep tilt.
        let focal = (0.9 * width.max(height))
            .max(
                0.85 * (width * height_image.x.abs() + height * height_image.y.abs())
                    / -height_depth,
            )
            .max(1.0);
        Camera {
            center: rect.center(),
            target: self.target,
            scale: self.scale,
            image_x,
            image_y,
            depth_slope: xy(depth_x, depth_y) / focal,
            height_image,
            height_slope: if self.orbit {
                height_depth / focal
            } else {
                0.0
            },
        }
    }

    fn fit_bounds(&mut self, study_bounds: geo::Rect, rect: Rect) {
        self.target = study_bounds.center();
        let mut camera = self.camera(rect);
        camera.scale = 1.0;
        let half_width = 0.5 * f64::from((rect.width() - 150.0).max(100.0));
        let half_height = 0.5 * f64::from((rect.height() - 136.0).max(100.0));
        let mut scale: f64 = 2000.0;
        for point in corners(study_bounds) {
            let projected = camera.project(point);
            let slope = projected.depth - 1.0;
            // Each screen coordinate must satisfy |scale * coordinate| <= limit * depth.
            for (coordinate, limit) in [
                (projected.image.x, half_width),
                (projected.image.y, half_height),
            ] {
                let bound = coordinate.abs() - limit * slope;
                if bound > 0.0 {
                    scale = scale.min(limit / bound);
                }
            }
            if slope < 0.0 {
                scale = scale.min((1.0 - NEAR_DEPTH) / -slope);
            }
        }
        self.scale = scale.max(1e-8);
        self.fit = false;
    }
}

struct Camera {
    center: Pos2,
    target: XY,
    scale: f64,
    image_x: XY,
    image_y: XY,
    depth_slope: XY,
    height_image: XY,
    height_slope: f64,
}

#[derive(Clone, Copy)]
struct Projected {
    image: XY,
    depth: f64,
}

impl Projected {
    fn screen(self, center: Pos2) -> Pos2 {
        center
            + vec2(
                (self.image.x / self.depth) as f32,
                (-self.image.y / self.depth) as f32,
            )
    }

    fn visible(self) -> bool {
        self.depth >= NEAR_DEPTH
    }

    // Interpolate before the perspective divide, where the edge is still linear.
    fn cross_near(self, other: Self) -> Self {
        let t = (NEAR_DEPTH - self.depth) / (other.depth - self.depth);
        Self {
            image: self.image + (other.image - self.image) * t,
            depth: NEAR_DEPTH,
        }
    }
}

impl Camera {
    fn project(&self, point: XY) -> Projected {
        self.project_at(point, 0.0)
    }

    fn project_at(&self, point: XY, height: f64) -> Projected {
        let point = (point - self.target) * self.scale;
        let height = height * self.scale;
        Projected {
            image: self.image_x * point.x + self.image_y * point.y + self.height_image * height,
            depth: self.planar_depth(point) + height * self.height_slope,
        }
    }

    fn planar_depth(&self, point: XY) -> f64 {
        1.0 + point.x * self.depth_slope.x + point.y * self.depth_slope.y
    }

    fn screen(&self, point: XY) -> Option<Pos2> {
        let projected = self.project(point);
        projected.visible().then(|| projected.screen(self.center))
    }

    fn world(&self, point: Pos2) -> Option<XY> {
        let offset = point - self.center;
        let image = xy(f64::from(offset.x), -f64::from(offset.y));
        // Move the perspective divide to the left and solve for sheet X and Y.
        let x_axis = self.image_x - image * self.depth_slope.x;
        let y_axis = self.image_y - image * self.depth_slope.y;
        let determinant = x_axis.x * y_axis.y - x_axis.y * y_axis.x;
        if determinant <= 0.0 {
            return None;
        }
        let point = xy(
            image.x * y_axis.y - image.y * y_axis.x,
            x_axis.x * image.y - x_axis.y * image.x,
        ) / determinant;
        (self.planar_depth(point) >= NEAR_DEPTH).then(|| self.target + point / self.scale)
    }

    fn segment(&self, a: Projected, b: Projected) -> Option<[Pos2; 2]> {
        let (a, b) = match (a.visible(), b.visible()) {
            (true, true) => (a, b),
            (true, false) => (a, a.cross_near(b)),
            (false, true) => (a.cross_near(b), b),
            (false, false) => return None,
        };
        Some([a.screen(self.center), b.screen(self.center)])
    }
}

pub(crate) fn show(ui: &mut Ui, study: &mut Study, motion: ViewMotion) -> Option<XY> {
    let (response, painter) = ui.allocate_painter(ui.available_size(), Sense::click_and_drag());
    let rect = response.rect;
    if study.view.fit {
        let origin = study.sheet_origin();
        let bounds = union(study.bounds(), geo::Rect::new(origin, origin));
        study.view.fit_bounds(bounds, rect);
    }
    study.view.navigate(rect, motion);

    let hover = response.hover_pos();
    let pointer = ui.input(|input| input.pointer.interact_pos());
    let (delta, left_down, primary_press) = ui.input(|input| {
        let primary_press = input.events.iter().rev().find_map(|event| match event {
            egui::Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers,
            } => Some((*pos, modifiers.ctrl)),
            _ => None,
        });
        (
            input.pointer.delta(),
            input.pointer.primary_down(),
            primary_press,
        )
    });
    if let Some((pos, ctrl)) = primary_press {
        let view = &study.view;
        study.view.primary_orbit =
            ctrl && view.tool.can_orbit() && Handle::pick(study, &view.camera(rect), pos).is_none();
    }
    let view = &mut study.view;
    if let Some(mouse) = hover {
        let zoom = ui.input(|input| {
            let scroll = f64::from(input.smooth_scroll_delta.y);
            f64::from(input.zoom_delta()) * (scroll * 0.005).exp()
        });
        if zoom.is_finite() && zoom != 1.0 {
            let anchor = view.camera(rect).world(mouse);
            view.scale = (view.scale * zoom).clamp(1e-8, 2000.0);
            if let Some((before, after)) = anchor.zip(view.camera(rect).world(mouse)) {
                view.target = view.target + before - after;
            }
        }
    }

    if response.dragged_by(PointerButton::Middle)
        && let Some(mouse) = pointer
    {
        let camera = view.camera(rect);
        if let Some((before, after)) = camera.world(mouse - delta).zip(camera.world(mouse)) {
            view.target = view.target + before - after;
        }
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    }
    let orbiting = view.tool.can_orbit()
        && (response.dragged_by(PointerButton::Secondary)
            || (view.primary_orbit && response.dragged_by(PointerButton::Primary)));
    if orbiting {
        view.orbit_by(f64::from(delta.x) * 0.45, -f64::from(delta.y) * 0.008, 0.0);
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    }
    let suppress_edit = view.primary_orbit || orbiting;
    if !left_down {
        view.primary_orbit = false;
    }
    let camera = view.camera(rect);
    if study.nesting.is_none()
        && !suppress_edit
        && ui.ctx().memory(|memory| memory.top_modal_layer().is_none())
    {
        let start = ui.input(|input| input.pointer.press_origin()).or(pointer);
        edit(ui, &response, study, &camera, start, pointer);
    } else if matches!(study.view.gesture, Gesture::Resize(_) | Gesture::Rotate(_)) {
        study.view.gesture = Gesture::None;
    }
    study.refresh_spacing(ui.ctx());

    painter.rect_filled(rect, 0.0, CANVAS);
    paint_grid(&painter, &camera, rect, study.sheet_origin());
    let resize_preview = match &study.view.gesture {
        Gesture::Resize(resize) => Some(Outline::new(resize.preview.to_polygon())),
        _ => None,
    };
    paint_outline(
        &painter,
        resize_preview.as_ref().unwrap_or(&study.sheet),
        &camera,
        |p| p,
        Color32::from_rgba_unmultiplied(79, 125, 162, 34),
        |_| Stroke::new(1.5_f32, STOCK),
    );
    for (index, part) in study.parts.iter().enumerate() {
        let selected = study.selected.contains(&index);
        let stroke = if study.has_spacing_conflict(index) {
            Stroke::new(2.4_f32, SPACING_WARNING)
        } else if selected {
            Stroke::new(2.0_f32, ACCENT)
        } else {
            Stroke::new(1.35_f32, PART)
        };
        let fill = if selected {
            Color32::from_rgb(53, 111, 150)
        } else {
            Color32::from_rgb(76, 105, 131)
        };
        paint_outline(
            &painter,
            &part.outline,
            &camera,
            |p| part.transform(p),
            fill,
            |contour| {
                if part.cut_enabled(contour) {
                    stroke
                } else {
                    Stroke::new(2.4_f32, DISABLED_CUT)
                }
            },
        );
    }
    if let Some(path) = &study.toolpath {
        paint_toolpath(&painter, &camera, path);
    }
    for part in &study.parts {
        for (contour, entry) in part.entries() {
            if let Some(point) =
                camera.screen(part.transform(entry.point(part.outline.contour(contour))))
            {
                let color = if part.cut_enabled(contour) {
                    ENTRY_POINT
                } else {
                    MUTED
                };
                painter.circle_filled(point, 5.0, CANVAS);
                painter.circle_stroke(point, 4.5, Stroke::new(1.5_f32, color));
                painter.circle_filled(point, 1.5, color);
            }
        }
    }

    if study.parts.is_empty()
        && study.view.tool == Tool::Select
        && let Some(center) = camera.screen(study.sheet.bounds.center())
    {
        painter.text(
            center,
            Align2::CENTER_CENTER,
            "Drop DXF files here",
            FontId::proportional(15.0),
            MUTED,
        );
    }

    let world = hover.and_then(|point| camera.world(point));
    paint_draft(&painter, &study.view, &camera, world.map(snapped));
    paint_sheet_origin(&painter, &camera, study.sheet_origin());
    if study.view.tool == Tool::Origin
        && let Some(point) = world.map(snapped)
        && let Some(point) = camera.screen(point)
    {
        painter.circle_stroke(point, 8.0, Stroke::new(1.0_f32, ACCENT));
    }
    paint_axes(&painter, &study.view, rect);
    if study.view.tool == Tool::Select && study.nesting.is_none() {
        for &index in &study.selected {
            if let Some(handle) = Handle::project(&study.parts[index], &camera) {
                let active =
                    matches!(&study.view.gesture, Gesture::Rotate(drag) if drag.index == index);
                handle.paint(&painter, active);
            }
        }
    }
    if let Some(draft) = &mut study.view.rectangle {
        rectangle_tool::dimensions(ui, &response, draft);
    }
    world
}

pub(crate) fn paint_program_motion(painter: &Painter, view: &View, rect: Rect, motion: Motion) {
    let camera = view.camera(rect);
    let stroke = Stroke::new(4.0_f32, PROGRAM_HIGHLIGHT);
    let mut previous = camera.project_at(motion.from, motion.start_height);
    let tolerance = (0.25 / camera.scale).min(ARC_TOLERANCE);
    for point in motion.segment.points(motion.from, tolerance) {
        let next = camera.project_at(point, motion.end_height);
        if let Some(points) = camera.segment(previous, next) {
            painter.line_segment(points, stroke);
        }
        previous = next;
    }
    if previous.visible() {
        painter.circle_filled(previous.screen(camera.center), 4.0, PROGRAM_HIGHLIGHT);
    }
}

fn paint_toolpath(painter: &Painter, camera: &Camera, path: &Toolpath) {
    let cut_stroke = Stroke::new(1.8_f32, CUT);
    let entry_stroke = Stroke::new(2.0_f32, LEAD_IN);
    let exit_stroke = Stroke::new(2.0_f32, LEAD_OUT);
    for (cut, traverse) in path.cuts.iter().zip(&path.traverses) {
        let height = traverse.mode.height(path.settings);
        let stroke = match traverse.mode {
            TravelMode::Normal => Stroke::new(1.0_f32, TRAVEL),
            TravelMode::HighRetract { .. } => Stroke::new(1.5_f32, HIGH_RETRACT),
        };
        let dashed = |from, from_height, to, to_height| {
            if let Some(points) = camera
                .segment(
                    camera.project_at(from, from_height),
                    camera.project_at(to, to_height),
                )
                .and_then(|points| clip_segment(points, painter.clip_rect()))
            {
                painter.extend(Shape::dashed_line(&points, stroke, 5.0, 4.0));
            }
        };
        for pair in traverse.points.windows(2) {
            dashed(pair[0], height, pair[1], height);
        }
        let exit = cut.exit();
        let pierce = *traverse.points.last().unwrap();
        dashed(exit, path.settings.cutting_height, exit, height);
        dashed(pierce, height, pierce, path.settings.pierce_height);
    }
    for (index, cut) in path.cuts.iter().enumerate() {
        let cutting = path.settings.cutting_height;
        let ignition = camera.project_at(cut.pierce, path.settings.pierce_height);
        let start = camera.project_at(cut.pierce, cutting);
        if let Some(points) = camera.segment(ignition, start) {
            painter.line_segment(points, entry_stroke);
        }

        let mut from = cut.pierce;
        let tolerance = (0.25 / camera.scale).min(ARC_TOLERANCE);
        for (movement, stroke) in cut
            .lead_in
            .iter()
            .map(|movement| (movement, entry_stroke))
            .chain(cut.contour.iter().map(|movement| (movement, cut_stroke)))
            .chain(cut.lead_out.iter().map(|movement| (movement, exit_stroke)))
        {
            for to in movement.points(from, tolerance) {
                if let Some(points) = camera.segment(
                    camera.project_at(from, cutting),
                    camera.project_at(to, cutting),
                ) {
                    painter.line_segment(points, stroke);
                }
                from = to;
            }
        }
        if ignition.visible() {
            let position = ignition.screen(camera.center);
            painter.circle_filled(position, 3.0, LEAD_IN);
            painter.text(
                position + vec2(5.0, -5.0),
                Align2::LEFT_BOTTOM,
                (index + 1).to_string(),
                FontId::monospace(11.0),
                LEAD_IN,
            );
        }
    }
}

fn clip_segment([from, to]: [Pos2; 2], rect: Rect) -> Option<[Pos2; 2]> {
    let delta = to - from;
    let (mut begin, mut end) = (0.0_f32, 1.0_f32);
    for (origin, step, range) in [
        (from.x, delta.x, rect.x_range()),
        (from.y, delta.y, rect.y_range()),
    ] {
        if step == 0.0 {
            if !range.contains(origin) {
                return None;
            }
        } else {
            let a = (range.min - origin) / step;
            let b = (range.max - origin) / step;
            begin = begin.max(a.min(b));
            end = end.min(a.max(b));
        }
    }
    (begin < end).then(|| [from + delta * begin, from + delta * end])
}

fn snapped(point: XY) -> XY {
    xy(point.x.round(), point.y.round())
}

fn segment_pick([a, b]: [Pos2; 2], pointer: Pos2) -> (Pos2, f32) {
    let delta = b - a;
    let fraction = (pointer - a).dot(delta) / delta.length_sq().max(f32::EPSILON);
    let on_screen = a + delta * fraction.clamp(0.0, 1.0);
    (on_screen, pointer.distance_sq(on_screen))
}

fn pick_edge(
    parts: &[Profile],
    camera: &Camera,
    pointer: Pos2,
) -> Option<(usize, ProfileContour, EntryPoint)> {
    let mut closest = None;
    let mut best_distance = 6.0_f32.powi(2);
    for (index, part) in parts.iter().enumerate().rev() {
        let project = |point| camera.project(part.transform(point));
        for (contour, ring) in part.outline.contours() {
            for (edge_index, edge) in ring.lines().enumerate() {
                if let Some(segment) = camera.segment(project(edge.start), project(edge.end)) {
                    let (on_screen, distance) = segment_pick(segment, pointer);
                    if distance < best_distance {
                        best_distance = distance;
                        closest = Some((index, contour, edge_index, edge, on_screen));
                    }
                }
            }
        }
    }
    let (index, contour, edge_index, edge, on_screen) = closest?;
    let local = parts[index].local_point(camera.world(on_screen)?);
    let delta = edge.end - edge.start;
    let from_start = local - edge.start;
    let fraction =
        (from_start.x * delta.x + from_start.y * delta.y) / (delta.x * delta.x + delta.y * delta.y);
    fraction.is_finite().then_some((
        index,
        contour,
        EntryPoint {
            edge: edge_index,
            fraction: fraction.clamp(0.0, 1.0),
        },
    ))
}

fn pick_contour(
    parts: &[Profile],
    camera: &Camera,
    pointer: Pos2,
) -> Option<(usize, ProfileContour)> {
    if let Some((index, contour, _)) = pick_edge(parts, camera, pointer) {
        return Some((index, contour));
    }
    let point = camera.world(pointer)?;
    for (index, part) in parts.iter().enumerate().rev() {
        if part.hit(point) {
            break;
        }
        if let Some(hole) = part.hole_at(point) {
            return Some((index, ProfileContour::Hole(hole)));
        }
    }
    None
}

fn edit(
    ui: &mut Ui,
    response: &Response,
    study: &mut Study,
    camera: &Camera,
    press: Option<Pos2>,
    pointer: Option<Pos2>,
) {
    let world = pointer.and_then(|point| camera.world(point));
    let tool = study.view.tool;
    if tool != Tool::Select {
        if matches!(tool, Tool::Rectangle | Tool::Polygon | Tool::Origin) && response.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
        }
        let cancel = ui.input(|input| input.key_pressed(Key::Escape));
        if cancel {
            study.view.set_tool(Tool::Select);
            if matches!(tool, Tool::Rectangle | Tool::Polygon) {
                study.status = "Sheet drawing cancelled".into();
            } else if tool == Tool::Origin {
                study.status = "Origin placement cancelled".into();
            } else if tool == Tool::CutContours || tool.is_entry_points() {
                study.status = "Select profiles".into();
            }
            return;
        }
    }

    let clicked = response.clicked_by(PointerButton::Primary);
    let stopped = response.drag_stopped_by(PointerButton::Primary);
    if !stopped && !response.dragged_by(PointerButton::Primary) {
        study.view.gesture = Gesture::None;
    }
    match tool {
        Tool::Origin => {
            if response.clicked_by(PointerButton::Secondary) {
                study.set_sheet_origin(None);
                study.view.set_tool(Tool::Select);
                study.status = "Sheet origin reset to the lower-left corner of the bounds".into();
            } else if clicked && let Some(point) = world.map(snapped) {
                study.set_sheet_origin(Some(point));
                study.view.set_tool(Tool::Select);
                study.status = "Sheet origin set".into();
            }
        }
        Tool::EntryPoints { remove } => {
            if (response.hovered() || clicked)
                && let Some((index, contour, entry)) =
                    pointer.and_then(|point| pick_edge(&study.parts, camera, point))
            {
                ui.ctx().set_cursor_icon(CursorIcon::Crosshair);
                if clicked {
                    study.select(Some(index), false, false);
                    let part = &mut study.parts[index];
                    let changed = if remove {
                        part.clear_entry(contour)
                    } else {
                        part.set_entry(contour, entry)
                    };
                    if changed {
                        study.invalidate_toolpath();
                    }
                    study.status = match (remove, changed) {
                        (true, true) => "Entry point removed",
                        (true, false) => "This contour has no entry point",
                        (false, _) => "Entry point set",
                    }
                    .into();
                }
            }
        }
        Tool::CutContours => {
            if (response.hovered() || clicked)
                && let Some((index, contour)) =
                    pointer.and_then(|point| pick_contour(&study.parts, camera, point))
            {
                if clicked {
                    let enabled = study.parts[index].toggle_cut(contour);
                    study.invalidate_toolpath();
                    let label = match contour {
                        ProfileContour::Outside => "Outside cut",
                        ProfileContour::Hole(_) => "Hole cut",
                    };
                    let state = if enabled { "enabled" } else { "disabled" };
                    study.status = format!("{label} {state}");
                }
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
        }
        Tool::Select => {
            let extend = ui.input(|input| input.modifiers.shift);
            let started = response.drag_started_by(PointerButton::Primary);
            if started
                && let Some(press) = press
                && let Some((index, handle)) = Handle::pick(study, camera, press)
                && let Some(start) = camera.world(press)
            {
                study.view.gesture = Gesture::Rotate(Rotation::new(
                    index,
                    &study.parts[index],
                    handle,
                    press,
                    start,
                ));
            }
            if let Gesture::Rotate(rotation) = &mut study.view.gesture {
                let part = &mut study.parts[rotation.index];
                let changed = pointer.is_some_and(|point| {
                    let free = ui.input(|input| input.modifiers.ctrl);
                    let angle = rotation.angle(camera, point, free);
                    let changed = angle != part.angle;
                    part.angle = angle;
                    changed
                });
                let rotated = part.angle != rotation.start_angle;
                if stopped {
                    study.view.gesture = Gesture::None;
                } else {
                    ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                }
                if changed {
                    study.invalidate_toolpath();
                }
                if stopped && rotated {
                    study.status = "Rotated part".into();
                }
                return;
            }
            if started
                && let Some(press) = press
                && let Some(edge) = rectangle_tool::Edge::pick(&study.sheet, camera, press)
                && let Some(start) = camera.world(press)
            {
                study.view.gesture =
                    Gesture::Resize(rectangle_tool::Resize::new(edge, study.sheet.bounds, start));
            }
            if let Gesture::Resize(resize) = &mut study.view.gesture {
                if ui.input(|input| input.key_pressed(Key::Escape)) {
                    study.view.gesture = Gesture::None;
                    study.status = "Sheet resize cancelled".into();
                    return;
                }
                if let Some(point) = world {
                    resize.follow(point);
                }
                if stopped {
                    let bounds = resize.preview;
                    study.view.gesture = Gesture::None;
                    if study.sheet.bounds != bounds {
                        study.resize_sheet(bounds);
                        study.status = "Sheet resized".into();
                    }
                } else {
                    ui.ctx().set_cursor_icon(resize.edge.cursor());
                }
                return;
            }
            if let Some(point) = response.hover_pos() {
                if Handle::pick(study, camera, point).is_some() {
                    ui.ctx().set_cursor_icon(CursorIcon::Grab);
                    response
                        .clone()
                        .on_hover_text("Drag to rotate · Hold Ctrl for free rotation");
                } else if let Some(edge) = rectangle_tool::Edge::pick(&study.sheet, camera, point) {
                    ui.ctx().set_cursor_icon(edge.cursor());
                }
            }
            if clicked
                && !extend
                && pointer.is_some_and(|point| Handle::pick(study, camera, point).is_some())
            {
                return;
            }
            if clicked || started {
                let origin = if started {
                    press.and_then(|point| camera.world(point))
                } else {
                    world
                };
                let hit =
                    origin.and_then(|point| study.parts.iter().rposition(|part| part.hit(point)));
                study.select(hit, extend, started);
                if let (Some(_), Some(start)) = (hit, origin)
                    && started
                {
                    study.view.gesture = Gesture::Move { start, last: start };
                }
            }
            if let (Gesture::Move { start, last }, Some(point)) = (&mut study.view.gesture, world) {
                let delta = point - *last;
                for &index in &study.selected {
                    let part = &mut study.parts[index];
                    part.position = part.position + delta;
                }
                *last = point;
                if stopped || !ui.input(|input| input.pointer.primary_down()) {
                    if *start != point {
                        study.status = "Moved selection".into();
                    }
                    study.view.gesture = Gesture::None;
                } else {
                    ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
                }
                if delta != ORIGIN {
                    study.invalidate_toolpath();
                }
            }
        }
        Tool::Rectangle => rectangle_tool::edit(response, study, camera, press, world),
        Tool::Polygon => {
            let points = &study.view.polygon;
            let enter =
                !ui.ctx().wants_keyboard_input() && ui.input(|input| input.key_pressed(Key::Enter));
            let close = pointer.is_some_and(|mouse| {
                points.len() >= 3
                    && camera
                        .screen(points[0])
                        .is_some_and(|first| mouse.distance(first) < 9.0)
            });
            if enter || (clicked && close) {
                match polygon(study.view.polygon.clone()) {
                    Ok(shape) => apply_sheet(study, shape),
                    Err(message) => study.status = format!("Sheet boundary · {message}"),
                }
            } else if clicked
                && let Some(point) = world.map(snapped)
                && points.last() != Some(&point)
            {
                study.view.polygon.push(point);
            } else if response.clicked_by(PointerButton::Secondary)
                || (!ui.ctx().wants_keyboard_input()
                    && ui.input(|input| input.key_pressed(Key::Backspace)))
            {
                study.view.polygon.pop();
            }
        }
    }
}

fn apply_sheet(study: &mut Study, shape: geo::Polygon) {
    study.set_sheet(shape);
    study.view.set_tool(Tool::Select);
    study.status = "Sheet boundary updated".into();
}

fn paint_outline(
    painter: &Painter,
    outline: &Outline,
    camera: &Camera,
    transform: impl Fn(XY) -> XY,
    fill: Color32,
    stroke: impl Fn(ProfileContour) -> Stroke,
) {
    let project = |point| camera.project(transform(point));
    let mut mesh = Mesh::default();
    for triangle in &outline.triangles {
        let points = triangle.to_array().map(project);
        let mut polygon = [points[0]; 4];
        let mut count = 0;
        let mut previous = points[2];
        for point in points {
            if previous.visible() != point.visible() {
                polygon[count] = previous.cross_near(point);
                count += 1;
            }
            if point.visible() {
                polygon[count] = point;
                count += 1;
            }
            previous = point;
        }
        if count < 3 {
            continue;
        }
        let base = mesh.vertices.len() as u32;
        for point in &polygon[..count] {
            mesh.colored_vertex(point.screen(camera.center), fill);
        }
        mesh.add_triangle(base, base + 1, base + 2);
        if count == 4 {
            mesh.add_triangle(base, base + 2, base + 3);
        }
    }
    painter.add(Shape::mesh(mesh));

    for (contour, ring) in outline.contours() {
        let stroke = stroke(contour);
        let points: Vec<_> = ring.0.iter().copied().map(project).collect();
        if points.iter().all(|point| point.visible()) {
            let screen = points[..points.len() - 1]
                .iter()
                .map(|point| point.screen(camera.center))
                .collect();
            painter.add(Shape::closed_line(screen, stroke));
        } else {
            for pair in points.windows(2) {
                if let Some(segment) = camera.segment(pair[0], pair[1]) {
                    painter.line_segment(segment, stroke);
                }
            }
        }
    }
}

fn paint_grid(painter: &Painter, camera: &Camera, rect: Rect, origin: XY) {
    let points = [
        rect.left_top(),
        rect.right_top(),
        rect.left_bottom(),
        rect.right_bottom(),
    ];
    let corners: Vec<_> = points
        .into_iter()
        .filter_map(|point| camera.world(point))
        .collect();
    if corners.is_empty() {
        return;
    }
    let bounds = bounds_of(&corners);
    let range = (bounds.width() / f64::from(rect.width().max(1.0)))
        .max(bounds.height() / f64::from(rect.height().max(1.0)));
    let mut step = 10_f64.powf((range * 18.0).log10().ceil());
    if step / range > 85.0 {
        step /= 2.0;
    }
    let min = bounds.min();
    let max = bounds.max();
    let local_min = min - origin;
    let local_max = max - origin;
    let line = |a, b, color| {
        if let Some(segment) = camera.segment(camera.project(a), camera.project(b)) {
            painter.line_segment(segment, Stroke::new(1.0_f32, color));
        }
    };
    for column in (local_min.x / step).ceil() as i64..=(local_max.x / step).floor() as i64 {
        let x = origin.x + column as f64 * step;
        let color = if column == 0 {
            Color32::from_rgb(59, 104, 100)
        } else if column % 5 == 0 {
            MAJOR
        } else {
            GRID
        };
        line(xy(x, min.y), xy(x, max.y), color);
    }
    for row in (local_min.y / step).ceil() as i64..=(local_max.y / step).floor() as i64 {
        let y = origin.y + row as f64 * step;
        let color = if row == 0 {
            Color32::from_rgb(106, 68, 77)
        } else if row % 5 == 0 {
            MAJOR
        } else {
            GRID
        };
        line(xy(min.x, y), xy(max.x, y), color);
    }
}

fn paint_sheet_origin(painter: &Painter, camera: &Camera, origin: XY) {
    let Some(point) = camera.screen(origin) else {
        return;
    };
    painter.circle_filled(point, 5.0, CANVAS);
    let stroke = Stroke::new(1.6_f32, ACCENT);
    painter.circle_stroke(point, 4.5, stroke);
    painter.line_segment([point - vec2(7.0, 0.0), point + vec2(7.0, 0.0)], stroke);
    painter.line_segment([point - vec2(0.0, 7.0), point + vec2(0.0, 7.0)], stroke);
    painter.text(
        point + vec2(10.0, 8.0),
        Align2::LEFT_CENTER,
        "XY 0,0",
        FontId::monospace(11.0),
        ACCENT,
    );
}

fn paint_draft(painter: &Painter, view: &View, camera: &Camera, pointer: Option<XY>) {
    let stroke = Stroke::new(1.7_f32, ACCENT);
    if let Some((start, end)) = view.rectangle.as_ref().map(rectangle_tool::Draft::corners)
        && let Some((a, b)) = camera.screen(start).zip(camera.screen(end))
    {
        let draft = Rect::from_two_pos(a, b);
        painter.rect_filled(
            draft,
            0.0,
            Color32::from_rgba_unmultiplied(89, 187, 241, 26),
        );
        painter.rect_stroke(draft, 0.0, stroke, egui::StrokeKind::Inside);
    }
    if !view.polygon.is_empty() {
        let mut points: Vec<_> = view
            .polygon
            .iter()
            .filter_map(|&point| camera.screen(point))
            .collect();
        if let Some(end) = pointer.and_then(|point| camera.screen(point))
            && let Some(&first) = points.first()
        {
            points.push(if points.len() >= 3 && end.distance(first) < 9.0 {
                first
            } else {
                end
            });
        }
        painter.add(Shape::line(points, stroke));
        for (index, point) in view
            .polygon
            .iter()
            .filter_map(|&point| camera.screen(point))
            .enumerate()
        {
            painter.circle_filled(point, if index == 0 { 4.5 } else { 3.0 }, ACCENT);
        }
    }
}

fn paint_axes(painter: &Painter, view: &View, rect: Rect) {
    let origin = rect.right_top() + vec2(-59.0, 62.0);
    painter.circle_filled(
        origin,
        41.0,
        Color32::from_rgba_unmultiplied(25, 34, 46, 218),
    );
    painter.circle_stroke(origin, 41.0, Stroke::new(1.0_f32, MAJOR));
    for (axis, z, label, color) in [
        (xy(1.0, 0.0), 0.0, "X", Color32::from_rgb(244, 139, 143)),
        (xy(0.0, 1.0), 0.0, "Y", Color32::from_rgb(115, 214, 166)),
        (ORIGIN, 1.0, "Z", Color32::from_rgb(120, 171, 248)),
    ] {
        let (projected, _) = view.project_delta(axis, z);
        let delta = 27.0 * vec2(projected.x as f32, -projected.y as f32);
        if label == "Z" && delta.length() < 1.0 {
            painter.circle_filled(origin, 3.0, color);
        } else {
            painter.line_segment([origin, origin + delta], Stroke::new(1.8_f32, color));
            painter.text(
                origin + delta + 6.0 * delta.normalized(),
                Align2::CENTER_CENTER,
                label,
                FontId::monospace(11.0),
                color,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        geometry::Profile,
        toolpath::{PlasmaSettings, plan},
    };

    fn viewport_frame(
        ctx: &egui::Context,
        study: &mut Study,
        canvas: Rect,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(canvas),
            events,
            ..Default::default()
        };
        ctx.run(input, |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(ctx, |ui| {
                    show(ui, study, ViewMotion::default());
                });
        })
    }

    #[test]
    fn entry_clicks_replace_only_the_picked_contour_and_markers_stay_visible() {
        let ctx = egui::Context::default();
        let mut study = Study::new(1, "Study".into());
        let outer = rectangle(xy(100.0, 60.0), xy(200.0, 140.0));
        let hole = rectangle(xy(130.0, 80.0), xy(170.0, 120.0));
        study.append(vec![Profile::new(
            "Frame",
            geo::Polygon::new(outer.exterior().clone(), vec![hole.exterior().clone()]),
        )]);
        study.view.set_tool(Tool::EntryPoints { remove: false });
        let canvas = Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0));
        viewport_frame(&ctx, &mut study, canvas, vec![]);
        let click = |study: &mut Study, point| {
            let pos = study.view.camera(canvas).screen(point).unwrap();
            let press = |pressed| egui::Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            viewport_frame(
                &ctx,
                study,
                canvas,
                vec![egui::Event::PointerMoved(pos), press(true)],
            );
            viewport_frame(&ctx, study, canvas, vec![press(false)]);
        };
        click(&mut study, xy(115.0, 60.0));
        click(&mut study, xy(130.0, 96.0));
        click(&mut study, xy(187.0, 60.0));
        let part = &study.parts[0];
        assert_eq!(part.entry_count(), 2);
        for (contour, entry) in part.entries() {
            let point = part.transform(entry.point(part.outline.contour(contour)));
            let target = match contour {
                ProfileContour::Outside => xy(187.0, 60.0),
                ProfileContour::Hole(0) => xy(130.0, 96.0),
                _ => panic!("Unexpected contour"),
            };
            assert!((point.x - target.x).abs() < 0.001 && (point.y - target.y).abs() < 0.001);
        }
        study.view.set_tool(Tool::Select);
        let output = viewport_frame(&ctx, &mut study, canvas, vec![]);
        assert_eq!(
            output
                .shapes
                .iter()
                .filter(|shape| matches!(
                    &shape.shape, Shape::Circle(circle) if circle.fill == ENTRY_POINT
                ))
                .count(),
            2
        );

        study.view.set_tool(Tool::EntryPoints { remove: true });
        click(&mut study, xy(130.0, 102.0));
        let keys: Vec<_> = study.parts[0]
            .entries()
            .map(|(contour, _)| contour)
            .collect();
        assert_eq!(keys, [ProfileContour::Outside]);
    }

    #[test]
    fn clicking_a_hole_and_an_outside_edge_toggles_and_paints_the_whole_contour() {
        let ctx = egui::Context::default();
        let mut study = Study::new(1, "Study".into());
        let outer = rectangle(xy(100.0, 60.0), xy(200.0, 140.0));
        let hole = rectangle(xy(130.0, 80.0), xy(170.0, 120.0));
        study.append(vec![Profile::new(
            "Frame",
            geo::Polygon::new(outer.exterior().clone(), vec![hole.exterior().clone()]),
        )]);
        study.toolpath = Some(plan(&study.sheet, &study.parts, study.plasma).unwrap());
        study.view.set_tool(Tool::CutContours);
        let canvas = Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0));
        viewport_frame(&ctx, &mut study, canvas, vec![]);
        let click = |study: &mut Study, point| {
            let pos = study.view.camera(canvas).screen(point).unwrap();
            let press = |pressed| egui::Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            viewport_frame(
                &ctx,
                study,
                canvas,
                vec![egui::Event::PointerMoved(pos), press(true)],
            );
            viewport_frame(&ctx, study, canvas, vec![press(false)])
        };
        let red_loops = |output: &egui::FullOutput| {
            output
                .shapes
                .iter()
                .filter(|item| {
                    matches!(
                        &item.shape,
                        Shape::Path(path) if path.closed && matches!(path.stroke.color,
                            egui::epaint::ColorMode::Solid(color) if color == DISABLED_CUT)
                    )
                })
                .count()
        };

        let output = click(&mut study, xy(150.0, 100.0));
        assert_eq!(red_loops(&output), 1);
        assert!(!study.parts[0].cut_enabled(ProfileContour::Hole(0)));
        assert!(study.parts[0].cut_enabled(ProfileContour::Outside));
        assert!(study.toolpath.is_none());

        let output = click(&mut study, xy(100.0, 100.0));
        assert_eq!(red_loops(&output), 2);
        assert!(!study.parts[0].has_enabled_cuts());
        let output = click(&mut study, xy(200.0, 100.0));
        assert_eq!(red_loops(&output), 1);
        assert!(study.parts[0].cut_enabled(ProfileContour::Outside));
        assert_eq!(study.selected, [0].into());
    }

    #[test]
    fn normal_travel_renders_the_lift_and_descent_at_the_configured_height() {
        let rect = Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0));
        let mut view = View {
            target: xy(50.0, 50.0),
            scale: 4.0,
            ..Default::default()
        };
        view.set_orbit(true);
        let camera = view.camera(rect);
        let sheet = Outline::new(rectangle(ORIGIN, xy(100.0, 100.0)));
        let parts = [
            Profile::new("Left", rectangle(xy(20.0, 30.0), xy(40.0, 50.0))),
            Profile::new("Right", rectangle(xy(60.0, 30.0), xy(80.0, 50.0))),
        ];
        let settings = PlasmaSettings {
            travel_retract_height: Some(12.0),
            lead_out_enabled: true,
            ..Default::default()
        };
        let path = plan(&sheet, &parts, settings).unwrap();
        let [travel] = path.traverses.as_slice() else {
            panic!("Expected one traverse between two cuts");
        };
        assert_eq!(travel.mode, TravelMode::Normal);

        let ctx = egui::Context::default();
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(rect),
                ..Default::default()
            },
            |ctx| {
                paint_toolpath(
                    &ctx.layer_painter(egui::LayerId::background()),
                    &camera,
                    &path,
                );
            },
        );
        let exit = travel.points[0];
        assert_eq!(exit, path.cuts[0].lead_out.unwrap().end());
        assert!(output.shapes.iter().any(|shape| matches!(
            &shape.shape, Shape::LineSegment { stroke, .. } if stroke.color == LEAD_OUT
        )));
        let pierce = *travel.points.last().unwrap();
        let painted_starts = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::LineSegment { points, stroke } if stroke.color == TRAVEL => Some(points[0]),
                _ => None,
            })
            .collect::<Vec<_>>();
        for (point, height) in [
            (exit, settings.cutting_height),
            (exit, 12.0),
            (pierce, 12.0),
        ] {
            let expected = camera.project_at(point, height).screen(camera.center);
            assert!(
                painted_starts
                    .iter()
                    .any(|point| point.distance(expected) < 0.1)
            );
        }
    }

    #[test]
    fn orbit_shrinks_distant_profiles_and_keeps_planar_picking_aligned() {
        let rect = Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0));
        let mut view = View {
            pitch: 0.8,
            ..Default::default()
        };
        let camera = view.camera(rect);
        let width_at = |y| {
            camera
                .screen(xy(-20.0, y))
                .unwrap()
                .distance(camera.screen(xy(20.0, y)).unwrap())
        };
        assert!(width_at(120.0) < width_at(-120.0));

        let point = xy(50.0, 100.0);
        let picked = camera.world(camera.screen(point).unwrap()).unwrap();
        assert!((picked.x - point.x).abs() < 1e-4);
        assert!((picked.y - point.y).abs() < 1e-4);

        view.pitch = FRAC_PI_2 - 0.14;
        view.yaw = 38.0;
        let sheet = geo::Rect::new(ORIGIN, xy(300.0, 200.0));
        view.fit_bounds(sheet, rect);
        let camera = view.camera(rect);
        for corner in corners(sheet) {
            assert!(rect.contains(camera.screen(corner).unwrap()));
        }
    }

    #[test]
    fn six_axis_navigation_preserves_picking_and_fit() {
        let rect = Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0));
        let mut view = View::default();
        view.navigate(
            rect,
            ViewMotion {
                pan: xy(48.0, -31.0),
                log_zoom: 1.5_f64.ln(),
                yaw: 25.0,
                pitch: 0.6,
                side_tilt: 0.7,
            },
        );
        let camera = view.camera(rect);
        assert!(view.orbit);
        assert!((view.scale - 1.5).abs() < 1e-10);
        assert!(
            camera
                .screen(ORIGIN)
                .unwrap()
                .distance(rect.center() + vec2(48.0, -31.0))
                < 1e-4
        );
        let torch_height = camera.project_at(view.target, 20.0).image;
        assert!(torch_height.x > 0.0 && torch_height.y > 0.0);

        view.orbit_by(12.0, 0.4, 0.5);
        let sheet = geo::Rect::new(ORIGIN, xy(300.0, 200.0));
        view.fit_bounds(sheet, rect);
        let camera = view.camera(rect);
        for corner in corners(sheet) {
            let screen = camera.screen(corner).unwrap();
            assert!(rect.contains(screen));
            let picked = camera.world(screen).unwrap();
            assert!((picked.x - corner.x).abs() < 1e-4);
            assert!((picked.y - corner.y).abs() < 1e-4);
        }

        view.set_orbit(false);
        assert_eq!(
            view.camera(rect).project_at(view.target, 20.0).image,
            ORIGIN
        );
    }

    #[test]
    fn orbit_keeps_visible_edges_when_geometry_crosses_the_near_plane() {
        let rect = Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0));
        let view = View {
            scale: 30.0,
            pitch: 0.8,
            ..Default::default()
        };
        let camera = view.camera(rect);
        let front = camera.project(xy(0.0, 120.0));
        let behind = camera.project(xy(20.0, -120.0));
        assert!(front.visible());
        assert!(!behind.visible());
        let points = camera.segment(behind, front).unwrap();
        assert!(points[0].x.is_finite() && points[0].y.is_finite());
        assert_eq!(points[1], front.screen(camera.center));
        assert!(camera.segment(behind, behind).is_none());
    }

    #[test]
    fn dragging_up_orbits_instead_of_moving_or_selecting_profiles() {
        let ctx = egui::Context::default();
        let mut study = Study::new(1, "Study".into());
        study.append(vec![Profile::new(
            "Square",
            rectangle(xy(130.0, 80.0), xy(170.0, 120.0)),
        )]);
        study.selected.clear();
        let canvas = Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0));
        let start = canvas.center();
        let end = start - vec2(0.0, 80.0);

        for (button, modifiers) in [
            (PointerButton::Primary, egui::Modifiers::CTRL),
            (PointerButton::Secondary, egui::Modifiers::NONE),
        ] {
            study.view.set_orbit(false);
            viewport_frame(
                &ctx,
                &mut study,
                canvas,
                vec![egui::Event::PointerMoved(start)],
            );
            viewport_frame(
                &ctx,
                &mut study,
                canvas,
                vec![egui::Event::PointerButton {
                    pos: start,
                    button,
                    pressed: true,
                    modifiers,
                }],
            );
            // Releasing Ctrl during a drag must leave the gesture assigned to orbit.
            viewport_frame(
                &ctx,
                &mut study,
                canvas,
                vec![egui::Event::PointerMoved(end)],
            );
            viewport_frame(
                &ctx,
                &mut study,
                canvas,
                vec![egui::Event::PointerButton {
                    pos: end,
                    button,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
            assert!(study.view.orbit);
            assert!(study.view.project_delta(ORIGIN, 1.0).0.y > 0.0);
            assert_eq!(study.parts[0].position, xy(150.0, 100.0));
            assert!(study.selected.is_empty());
        }
    }

    #[test]
    fn dragging_a_profile_and_drawing_a_sheet_use_world_coordinates() {
        let ctx = egui::Context::default();
        let mut study = Study::new(1, "Study".into());
        study.append(vec![Profile::new(
            "Square",
            rectangle(xy(130.0, 80.0), xy(170.0, 120.0)),
        )]);
        let canvas = Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0));

        let frame = |study: &mut Study, events| viewport_frame(&ctx, study, canvas, events);
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };

        frame(&mut study, vec![]);
        let start = study.view.camera(canvas).screen(xy(165.0, 100.0)).unwrap();
        let end = study.view.camera(canvas).screen(xy(195.0, 110.0)).unwrap();
        frame(
            &mut study,
            vec![egui::Event::PointerMoved(start), press(start, true)],
        );
        frame(&mut study, vec![egui::Event::PointerMoved(end)]);
        frame(&mut study, vec![press(end, false)]);
        let center = study.parts[0].position;
        assert!((center.x - 180.0).abs() < 0.001 && (center.y - 110.0).abs() < 0.001);

        study.view.set_tool(Tool::Rectangle);
        let start = study.view.camera(canvas).screen(xy(20.0, 20.0)).unwrap();
        let end = study.view.camera(canvas).screen(xy(260.0, 140.0)).unwrap();
        frame(
            &mut study,
            vec![egui::Event::PointerMoved(start), press(start, true)],
        );
        frame(&mut study, vec![egui::Event::PointerMoved(end)]);
        frame(&mut study, vec![press(end, false)]);
        assert_eq!(study.sheet.bounds.min(), xy(20.0, 20.0));
        assert_eq!(study.sheet.bounds.max(), xy(260.0, 140.0));
        assert_eq!(study.sheet_origin(), xy(20.0, 20.0));
    }

    #[test]
    fn rotation_handle_snaps_unless_control_is_held() {
        let ctx = egui::Context::default();
        let mut study = Study::new(1, "Study".into());
        let pivot = xy(150.0, 100.0);
        study.append(vec![
            Profile::new("Part", rectangle(xy(130.0, 85.0), xy(170.0, 115.0))),
            Profile::new("Neighbor", rectangle(xy(210.0, 85.0), xy(240.0, 115.0))),
        ]);
        study.selected.clear();
        let canvas = Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0));
        let frame = |study: &mut Study, modifiers, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(canvas),
                    modifiers,
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::NONE)
                        .show(ctx, |ui| {
                            show(ui, study, ViewMotion::default());
                        });
                },
            )
        };
        let plain = egui::Modifiers::NONE;
        let ctrl = egui::Modifiers::CTRL;
        frame(&mut study, plain, vec![]);
        let camera = study.view.camera(canvas);
        let center = camera.screen(pivot).unwrap();
        let button = |pos, pressed, modifiers| egui::Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers,
        };
        let begin = |study: &mut Study, pos, modifiers| {
            frame(
                study,
                modifiers,
                vec![egui::Event::PointerMoved(pos), button(pos, true, modifiers)],
            );
        };
        begin(&mut study, center, plain);
        let selected = frame(&mut study, plain, vec![button(center, false, plain)]);
        assert_eq!(study.selected, [0].into());
        let radius = selected
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Circle(circle)
                    if circle.center == center && circle.stroke.color == ACCENT =>
                {
                    Some(circle.radius)
                }
                _ => None,
            })
            .unwrap();
        assert!(radius >= 24.0);
        let grip_position = |output: &egui::FullOutput| {
            output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    Shape::Circle(circle)
                        if circle.stroke.color == ACCENT
                            && (circle.center.distance(center) - radius).abs() < 0.01 =>
                    {
                        Some(circle.center)
                    }
                    _ => None,
                })
                .unwrap()
        };
        assert_eq!(
            frame(
                &mut study,
                plain,
                vec![egui::Event::PointerMoved(grip_position(&selected))]
            )
            .platform_output
            .cursor_icon,
            CursorIcon::Grab
        );

        // A center grab uses horizontal motion and can change snapping mid-drag.
        let end = center + vec2(13.0, 0.0);
        begin(&mut study, center, plain);
        frame(&mut study, plain, vec![egui::Event::PointerMoved(end)]);
        assert_eq!(study.parts[0].angle, 15.0);
        frame(&mut study, ctrl, vec![]);
        assert_eq!(study.parts[0].angle, 13.0);
        let released = frame(&mut study, ctrl, vec![button(end, false, ctrl)]);
        assert_eq!(study.parts[0].angle, 13.0);

        // The visible grip follows the part's angle around the pivot.
        let start = grip_position(&released);
        let rim = camera.world(start).unwrap() - pivot;
        let end = camera.screen(pivot + rotate(rim, 37.0)).unwrap();
        begin(&mut study, start, ctrl);
        let dragging = frame(&mut study, ctrl, vec![egui::Event::PointerMoved(end)]);
        assert_eq!(dragging.platform_output.cursor_icon, CursorIcon::Grabbing);
        assert!(grip_position(&dragging).distance(end) < 0.01);
        frame(&mut study, ctrl, vec![button(end, false, ctrl)]);
        assert!((study.parts[0].angle - 50.0).abs() < 0.001);
        assert_eq!(study.parts[0].position, pivot);
        assert_eq!(study.parts[1].angle, 0.0);
        assert!(!study.view.orbit);
        assert!(!study.view.moving_parts());
    }

    #[test]
    fn dragging_a_sheet_edge_resizes_only_that_edge() {
        let ctx = egui::Context::default();
        let mut study = Study::new(1, "Study".into());
        let origin = xy(50.0, 60.0);
        study.set_sheet_origin(Some(origin));
        let canvas = Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0));
        let frame = |study: &mut Study, events| viewport_frame(&ctx, study, canvas, events);
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&mut study, vec![]);
        let camera = study.view.camera(canvas);
        for (start, end, cursor, min, max) in [
            (
                xy(299.0, 100.0),
                xy(279.0, 115.0),
                CursorIcon::ResizeHorizontal,
                ORIGIN,
                xy(280.0, 200.0),
            ),
            (
                xy(120.0, 200.0),
                xy(115.0, 175.0),
                CursorIcon::ResizeVertical,
                ORIGIN,
                xy(280.0, 175.0),
            ),
            (
                xy(0.0, 80.0),
                xy(25.0, 60.0),
                CursorIcon::ResizeHorizontal,
                xy(25.0, 0.0),
                xy(280.0, 175.0),
            ),
            (
                xy(120.0, 0.0),
                xy(135.0, 180.0),
                CursorIcon::ResizeVertical,
                xy(25.0, 174.0),
                xy(280.0, 175.0),
            ),
        ] {
            let start = camera.screen(start).unwrap();
            let end = camera.screen(end).unwrap();
            let before = study.sheet.bounds;
            let hovered = frame(&mut study, vec![egui::Event::PointerMoved(start)]);
            assert_eq!(hovered.platform_output.cursor_icon, cursor);
            frame(&mut study, vec![press(start, true)]);
            frame(&mut study, vec![egui::Event::PointerMoved(end)]);
            assert!(matches!(&study.view.gesture, Gesture::Resize(resize)
                if resize.preview == geo::Rect::new(min, max)));
            assert_eq!(study.sheet.bounds, before);
            frame(&mut study, vec![press(end, false)]);
            assert_eq!(study.sheet.bounds, geo::Rect::new(min, max));
            assert_eq!(study.sheet_origin(), origin);
        }

        study.set_sheet(polygon(vec![ORIGIN, xy(300.0, 0.0), xy(0.0, 200.0)]).unwrap());
        let before = study.sheet.shape.clone();
        let start = camera.screen(xy(150.0, 0.0)).unwrap();
        let end = camera.screen(xy(150.0, 40.0)).unwrap();
        let hovered = frame(&mut study, vec![egui::Event::PointerMoved(start)]);
        assert_eq!(hovered.platform_output.cursor_icon, CursorIcon::Default);
        frame(&mut study, vec![press(start, true)]);
        frame(&mut study, vec![egui::Event::PointerMoved(end)]);
        frame(&mut study, vec![press(end, false)]);
        assert_eq!(study.sheet.shape, before);
    }

    #[test]
    fn rectangle_dimensions_lock_independently_and_click_finishes() {
        let ctx = egui::Context::default();
        let mut study = Study::new(1, "Study".into());
        study.view.set_tool(Tool::Rectangle);
        let canvas = Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0));
        let frame = |study: &mut Study, events| viewport_frame(&ctx, study, canvas, events);
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let key = |key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let click = |study: &mut Study, pos| {
            frame(
                study,
                vec![egui::Event::PointerMoved(pos), press(pos, true)],
            );
            frame(study, vec![press(pos, false)]);
        };

        frame(&mut study, vec![]);
        let camera = study.view.camera(canvas);
        let start = xy(100.0, 100.0);
        let initial_end = camera.screen(xy(50.0, 120.0)).unwrap();
        let final_pointer = camera.screen(xy(35.0, 140.0)).unwrap();
        click(&mut study, camera.screen(start).unwrap());
        frame(&mut study, vec![egui::Event::PointerMoved(initial_end)]);
        let width_field = ctx.memory(|memory| memory.focused()).unwrap();
        frame(&mut study, vec![egui::Event::Text("30.5".into())]);
        assert_eq!(
            study.view.rectangle.as_ref().unwrap().corners(),
            (start, xy(69.5, 120.0))
        );

        frame(&mut study, vec![egui::Event::PointerMoved(final_pointer)]);
        assert_eq!(
            study.view.rectangle.as_ref().unwrap().corners(),
            (start, xy(69.5, 140.0))
        );
        frame(&mut study, vec![key(Key::Tab)]);
        frame(&mut study, vec![egui::Event::Text("0".into())]);
        click(&mut study, final_pointer);
        assert!(study.view.tool == Tool::Rectangle);
        frame(&mut study, vec![key(Key::Backspace)]);
        frame(&mut study, vec![egui::Event::Text("12,25".into())]);

        frame(&mut study, vec![key(Key::Tab)]);
        assert!(ctx.memory(|memory| memory.has_focus(width_field)));
        assert_eq!(
            study.view.rectangle.as_ref().unwrap().corners(),
            (start, xy(69.5, 112.25))
        );
        click(&mut study, final_pointer);
        assert_eq!(study.sheet.bounds.min(), xy(69.5, 100.0));
        assert_eq!(study.sheet.bounds.max(), xy(100.0, 112.25));
        assert!(study.view.tool == Tool::Select);
    }

    #[test]
    fn typing_during_rectangle_drag_waits_for_a_final_click() {
        let ctx = egui::Context::default();
        let mut study = Study::new(1, "Study".into());
        study.view.set_tool(Tool::Rectangle);
        let canvas = Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0));
        let frame = |study: &mut Study, events| viewport_frame(&ctx, study, canvas, events);
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };

        frame(&mut study, vec![]);
        let camera = study.view.camera(canvas);
        let start = camera.screen(xy(30.0, 40.0)).unwrap();
        let end = camera.screen(xy(80.0, 70.0)).unwrap();
        frame(
            &mut study,
            vec![egui::Event::PointerMoved(start), press(start, true)],
        );
        frame(&mut study, vec![egui::Event::PointerMoved(end)]);
        frame(&mut study, vec![egui::Event::Text("25".into())]);
        frame(&mut study, vec![press(end, false)]);
        assert!(study.view.tool == Tool::Rectangle);
        assert!(study.view.rectangle.is_some());

        frame(&mut study, vec![press(end, true)]);
        frame(&mut study, vec![press(end, false)]);
        assert_eq!(study.sheet.bounds.min(), xy(30.0, 40.0));
        assert_eq!(study.sheet.bounds.max(), xy(55.0, 70.0));
        assert!(study.view.tool == Tool::Select);
    }

    #[test]
    fn polygon_origin_is_visible_and_can_be_placed_or_reset() {
        let ctx = egui::Context::default();
        let mut study = Study::new(1, "Study".into());
        assert_eq!(study.sheet_origin(), ORIGIN);
        study.set_sheet_origin(Some(xy(150.0, 100.0)));
        let triangle = polygon(vec![xy(20.0, 100.0), xy(100.0, 30.0), xy(180.0, 100.0)]).unwrap();
        apply_sheet(&mut study, triangle);
        let default = xy(20.0, 30.0);
        assert_eq!(study.sheet_origin(), default);

        let canvas = Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0));
        let frame = |study: &mut Study, events| viewport_frame(&ctx, study, canvas, events);
        let output = frame(&mut study, vec![]);
        assert!(output.shapes.iter().any(|shape| matches!(
            &shape.shape,
            Shape::Text(text) if text.galley.text() == "XY 0,0"
        )));

        let click = |study: &mut Study, point, button| {
            study.view.set_tool(Tool::Origin);
            let pos = study.view.camera(canvas).screen(point).unwrap();
            let press = |pressed| egui::Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(study, vec![egui::Event::PointerMoved(pos), press(true)]);
            frame(study, vec![press(false)]);
            assert!(study.view.tool == Tool::Select);
        };
        let point = xy(120.0, 80.0);
        click(&mut study, point, PointerButton::Primary);
        assert_eq!(study.sheet_origin(), point);
        click(&mut study, point, PointerButton::Secondary);
        assert_eq!(study.sheet_origin(), default);
    }

    #[test]
    fn dragging_a_profile_updates_the_clearance_warning_before_release() {
        let ctx = egui::Context::default();
        let mut study = Study::new(1, "Study".into());
        study.append(vec![
            Profile::new("Left", rectangle(xy(130.0, 95.0), xy(150.0, 115.0))),
            Profile::new("Right", rectangle(xy(180.0, 95.0), xy(200.0, 115.0))),
        ]);
        study.selected.clear();
        let canvas = Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0));
        let frame = |study: &mut Study, events| viewport_frame(&ctx, study, canvas, events);
        frame(&mut study, vec![]);
        let camera = study.view.camera(canvas);
        let start = camera.screen(xy(190.0, 105.0)).unwrap();
        let too_close = camera.screen(xy(164.0, 105.0)).unwrap();
        let press = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(
            &mut study,
            vec![egui::Event::PointerMoved(start), press(start, true)],
        );

        let assert_warning = |study: &Study, output: egui::FullOutput, expected| {
            assert_eq!(study.spacing_warning().is_some(), expected);
            assert_eq!(study.has_spacing_conflict(0), expected);
            assert_eq!(study.has_spacing_conflict(1), expected);
            let orange_outlines = output
                .shapes
                .iter()
                .filter(|shape| {
                    matches!(
                        &shape.shape,
                        Shape::Path(path) if path.closed && matches!(
                            path.stroke.color,
                            egui::epaint::ColorMode::Solid(color) if color == SPACING_WARNING
                        )
                    )
                })
                .count();
            assert_eq!(orange_outlines, if expected { 2 } else { 0 });
        };
        for (point, expected) in [(too_close, true), (start, false), (too_close, true)] {
            let output = frame(&mut study, vec![egui::Event::PointerMoved(point)]);
            assert!(study.view.moving_parts());
            assert_warning(&study, output, expected);
        }
        let output = frame(&mut study, vec![press(too_close, false)]);
        assert!(!study.view.moving_parts());
        assert_warning(&study, output, true);
    }
}
