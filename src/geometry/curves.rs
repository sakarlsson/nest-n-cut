use super::{XY, rotate, xy};

/// Motion in sheet coordinates. Arc sweeps are signed degrees, positive counterclockwise.
#[derive(Clone, Copy, Debug)]
pub enum Segment {
    Line { to: XY },
    Arc { to: XY, center: XY, sweep: f64 },
}

impl Segment {
    pub fn end(self) -> XY {
        match self {
            Self::Line { to } | Self::Arc { to, .. } => to,
        }
    }

    /// Sample endpoints after the start using a maximum chord error in millimetres.
    pub fn points(self, from: XY, tolerance: f64) -> impl Iterator<Item = XY> {
        let (center, sweep, steps) = match self {
            Self::Line { .. } => (from, 0.0, 1),
            Self::Arc { center, sweep, .. } => {
                let delta = from - center;
                let radius = delta.x.hypot(delta.y);
                let max_angle = (4.0 * (tolerance / (2.0 * radius)).sqrt().min(1.0).asin())
                    .to_degrees()
                    .min(12.0);
                (center, sweep, (sweep.abs() / max_angle).ceil() as usize)
            }
        };
        (1..=steps).map(move |step| {
            if step == steps {
                self.end()
            } else {
                center + rotate(from - center, sweep * step as f64 / steps as f64)
            }
        })
    }
}

/// A directed line or circular arc with both endpoints.
#[derive(Clone, Copy, Debug)]
pub struct CurveEdge {
    pub start: XY,
    pub movement: Segment,
}

impl CurveEdge {
    pub fn line(start: XY, to: XY) -> Self {
        Self {
            start,
            movement: Segment::Line { to },
        }
    }

    pub fn end(self) -> XY {
        self.movement.end()
    }

    pub fn map(self, transform: impl Fn(XY) -> XY) -> Self {
        let movement = match self.movement {
            Segment::Line { to } => Segment::Line { to: transform(to) },
            Segment::Arc { to, center, sweep } => Segment::Arc {
                to: transform(to),
                center: transform(center),
                sweep,
            },
        };
        Self {
            start: transform(self.start),
            movement,
        }
    }

    pub fn flip_x(self) -> Self {
        let mut edge = self.map(|point| xy(-point.x, point.y));
        if let Segment::Arc { sweep, .. } = &mut edge.movement {
            *sweep = -*sweep;
        }
        edge
    }

    pub fn reversed(self) -> Self {
        let movement = match self.movement {
            Segment::Line { .. } => Segment::Line { to: self.start },
            Segment::Arc { center, sweep, .. } => Segment::Arc {
                to: self.start,
                center,
                sweep: -sweep,
            },
        };
        Self {
            start: self.end(),
            movement,
        }
    }

    pub fn length(self) -> f64 {
        match self.movement {
            Segment::Line { to } => norm(to - self.start),
            Segment::Arc { center, sweep, .. } => {
                norm(self.start - center) * sweep.to_radians().abs()
            }
        }
    }

    pub fn point(self, fraction: f64) -> XY {
        if fraction == 0.0 {
            return self.start;
        }
        if fraction == 1.0 {
            return self.end();
        }
        match self.movement {
            Segment::Line { to } => self.start + (to - self.start) * fraction,
            Segment::Arc { center, sweep, .. } => {
                center + rotate(self.start - center, sweep * fraction)
            }
        }
    }

    pub fn tangent(self, fraction: f64) -> XY {
        let tangent = match self.movement {
            Segment::Line { to } => to - self.start,
            Segment::Arc { center, sweep, .. } => {
                left_of(self.point(fraction) - center) * sweep.signum()
            }
        };
        tangent / norm(tangent)
    }

    pub fn closest_fraction(self, point: XY) -> f64 {
        match self.movement {
            Segment::Line { to } => {
                let edge = to - self.start;
                dot(point - self.start, edge) / dot(edge, edge)
            }
            Segment::Arc { center, sweep, .. } => {
                let start = self.start - center;
                let arm = point - center;
                let angle = (cross(start, arm).atan2(dot(start, arm)).to_degrees()
                    * sweep.signum())
                .rem_euclid(360.0);
                if angle <= sweep.abs() {
                    angle / sweep.abs()
                } else if norm(point - self.start) <= norm(point - self.end()) {
                    0.0
                } else {
                    1.0
                }
            }
        }
        .clamp(0.0, 1.0)
    }

    pub fn slice(self, from: f64, to: f64) -> Segment {
        let end = self.point(to);
        match self.movement {
            Segment::Line { .. } => Segment::Line { to: end },
            Segment::Arc { center, sweep, .. } => Segment::Arc {
                to: end,
                center,
                sweep: sweep * (to - from),
            },
        }
    }
}

pub fn left_of(point: XY) -> XY {
    xy(-point.y, point.x)
}

pub fn dot(a: XY, b: XY) -> f64 {
    a.x * b.x + a.y * b.y
}

pub fn cross(a: XY, b: XY) -> f64 {
    a.x * b.y - a.y * b.x
}

pub fn norm(point: XY) -> f64 {
    point.x.hypot(point.y)
}
