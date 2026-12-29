use eframe::egui::{Painter, Pos2, Rect, Shape, Stroke, Vec2, vec2};

use super::{ACCENT, CANVAS, Camera, Profile, Study, Tool, XY, corners, rotate, xy};

const RING_RADIUS: f32 = 26.0;
const GRIP_RADIUS: f32 = 6.5;
const GRIP_HIT_RADIUS: f32 = 9.0;

pub(super) struct Handle {
    center: Pos2,
    radial: Vec2,
    center_radius: f32,
}

impl Handle {
    pub(super) fn project(part: &Profile, camera: &Camera) -> Option<Self> {
        // The local outline is centered on its bounding box.
        let pivot = camera.project(part.position);
        if !pivot.visible() {
            return None;
        }
        let center = pivot.screen(camera.center);
        let axis = camera.project(part.position + rotate(xy(1.0, 1.0), part.angle) / camera.scale);
        // Take the direction of the projected ray before dividing by perspective depth.
        let direction = axis.image * pivot.depth - pivot.image * axis.depth;
        let radial = vec2(direction.x as f32, -direction.y as f32).normalized();
        let mut bounds = Rect::NOTHING;
        for corner in corners(part.outline.bounds) {
            if let Some(point) = camera.screen(part.transform(corner)) {
                bounds.extend_with(point);
            }
        }
        let center_radius = (bounds.size().min_elem() * 0.1125).clamp(0.0, 4.5);
        Some(Self {
            center,
            radial,
            center_radius,
        })
    }

    fn grip(&self) -> Pos2 {
        self.center + self.radial * RING_RADIUS
    }

    fn hit_priority(&self, pos: Pos2) -> Option<f32> {
        let grip_distance = self.grip().distance(pos);
        if grip_distance <= GRIP_HIT_RADIUS {
            return Some(grip_distance / GRIP_HIT_RADIUS);
        }
        let from_center = self.center.distance(pos);
        if from_center <= self.center_radius {
            return Some(1.0 + from_center);
        }
        let from_ring = (from_center - RING_RADIUS).abs();
        (from_ring <= 3.0).then_some(1.0 + from_ring)
    }

    pub(super) fn pick(study: &Study, camera: &Camera, pos: Pos2) -> Option<(usize, Self)> {
        if study.view.tool != Tool::Select || study.nesting.is_some() {
            return None;
        }
        study
            .selected
            .iter()
            .rev()
            .filter_map(|&index| {
                let handle = Self::project(&study.parts[index], camera)?;
                let priority = handle.hit_priority(pos)?;
                Some((index, handle, priority))
            })
            .min_by(|(_, _, a), (_, _, b)| a.total_cmp(b))
            .map(|(index, handle, _)| (index, handle))
    }

    pub(super) fn paint(&self, painter: &Painter, active: bool) {
        painter.circle_stroke(self.center, RING_RADIUS, Stroke::new(3.0_f32, CANVAS));
        painter.circle_stroke(self.center, RING_RADIUS, Stroke::new(1.4_f32, ACCENT));
        painter.circle_filled(self.center, 1.8, ACCENT);

        let tangent = self.radial.rot90();
        let on_ring = |angle: f32| self.radial * angle.cos() + tangent * angle.sin();
        for side in [-1.0_f32, 1.0] {
            let points = (0..=8)
                .map(|step| self.center + RING_RADIUS * on_ring(side * step as f32 * 0.085))
                .collect();
            painter.add(Shape::line(points, Stroke::new(2.2_f32, ACCENT)));
            let outward = on_ring(side * 0.68);
            let tip = self.center + RING_RADIUS * outward;
            let base = tip - 6.0 * side * outward.rot90();
            let head = vec![base - outward * 3.5, tip, base + outward * 3.5];
            painter.add(Shape::line(head.clone(), Stroke::new(4.0_f32, CANVAS)));
            painter.add(Shape::line(head, Stroke::new(2.0_f32, ACCENT)));
        }

        let grip = self.grip();
        let fill = if active { ACCENT } else { CANVAS };
        let dot = if active { CANVAS } else { ACCENT };
        painter.circle_filled(grip, GRIP_RADIUS + 1.5, CANVAS);
        painter.circle_filled(grip, GRIP_RADIUS, fill);
        painter.circle_stroke(grip, GRIP_RADIUS, Stroke::new(1.6_f32, ACCENT));
        painter.circle_filled(grip, 2.0, dot);
    }
}

enum Drag {
    Center {
        start_x: f32,
    },
    Rim {
        last_direction: Option<f64>,
        swept: f64,
    },
}

pub(super) struct Rotation {
    pub(super) index: usize,
    pub(super) start_angle: f64,
    pivot: XY,
    dead_zone: f32,
    drag: Drag,
}

impl Rotation {
    pub(super) fn new(
        index: usize,
        part: &Profile,
        handle: Handle,
        start: Pos2,
        world: XY,
    ) -> Self {
        let pivot = part.position;
        let dead_zone = handle.center_radius;
        let drag = if start.distance(handle.center) <= dead_zone {
            Drag::Center { start_x: start.x }
        } else {
            Drag::Rim {
                last_direction: Some(direction(world - pivot)),
                swept: 0.0,
            }
        };
        Self {
            index,
            start_angle: part.angle,
            pivot,
            dead_zone,
            drag,
        }
    }

    pub(super) fn angle(&mut self, camera: &Camera, pos: Pos2, free: bool) -> f64 {
        let delta = match &mut self.drag {
            Drag::Center { start_x } => f64::from(pos.x - *start_x),
            Drag::Rim {
                last_direction,
                swept,
            } => {
                if let Some(center) = camera.screen(self.pivot) {
                    if pos.distance(center) <= self.dead_zone {
                        *last_direction = None;
                    } else if let Some(point) = camera.world(pos) {
                        let current = direction(point - self.pivot);
                        if let Some(last) = last_direction.replace(current) {
                            *swept += (current - last + 180.0).rem_euclid(360.0) - 180.0;
                        }
                    }
                }
                *swept
            }
        };
        let delta = if free {
            delta
        } else {
            (delta / 5.0).round() * 5.0
        };
        (self.start_angle + delta).rem_euclid(360.0)
    }
}

fn direction(offset: XY) -> f64 {
    offset.y.atan2(offset.x).to_degrees()
}
