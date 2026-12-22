use std::cell::OnceCell;

use geo::{BoundingRect, Intersects, LineString, Point, Polygon, Rect, Relate};

use super::{
    ARC_TOLERANCE, CutProfile, PlasmaSettings, Segment, curves, distance,
    routing::{EPSILON, LoosePiece},
};
use crate::geometry::{CurveEdge, XY, left_of, rotate};

const CROSSOVER_OVERRUN: f64 = 0.25;

#[derive(Debug)]
pub(super) struct Lead {
    pub movement: Segment,
    pub path: LineString,
    pub bounds: Rect,
}

impl Lead {
    fn new(from: XY, movement: Segment) -> Self {
        let path = LineString::new(
            std::iter::once(from)
                .chain(movement.points(from, ARC_TOLERANCE))
                .collect(),
        );
        let bounds = path.bounding_rect().expect("nonempty lead");
        Self {
            movement,
            path,
            bounds,
        }
    }
}

pub(super) struct Start {
    pub edge: usize,
    pub entry_fraction: f64,
    pub pierce: XY,
    pub lead_in: Option<Lead>,
    pub contour_vertices: usize,
    pub contour_end: XY,
    pub end_fraction: f64,
    pub lead_out: Option<Lead>,
    crossover: Option<Crossover>,
    released_piece: OnceCell<Box<LoosePiece>>,
}

impl Start {
    pub fn contour_segments<'a>(
        &'a self,
        edges: &'a [CurveEdge],
    ) -> impl Iterator<Item = Segment> + 'a {
        (0..=self.contour_vertices).filter_map(move |step| {
            let edge = edges[(self.edge + step) % edges.len()];
            let from = if step == 0 { self.entry_fraction } else { 0.0 };
            let to = if step == self.contour_vertices {
                self.end_fraction
            } else {
                1.0
            };
            (to > from).then(|| edge.slice(from, to))
        })
    }

    pub fn exit(&self) -> XY {
        self.lead_out
            .as_ref()
            .map_or(self.contour_end, |lead| lead.movement.end())
    }

    pub fn released_piece(&self, edges: &[CurveEdge], clearance: f64) -> Option<&LoosePiece> {
        let cross = self.crossover?;
        Some(self.released_piece.get_or_init(|| {
            // The piece separates at the crossover. Build its boundary from
            // the cut contour and the two arc sections that close it.
            let Segment::Arc {
                to: entry,
                center: in_center,
                sweep: in_sweep,
            } = self.lead_in.as_ref().unwrap().movement
            else {
                unreachable!()
            };
            let Segment::Arc {
                center: out_center, ..
            } = self.lead_out.as_ref().unwrap().movement
            else {
                unreachable!()
            };
            let to_cross = Segment::Arc {
                to: cross.point,
                center: out_center,
                sweep: cross.out_angle,
            };
            let to_entry = Segment::Arc {
                to: entry,
                center: in_center,
                sweep: in_sweep - cross.in_angle,
            };
            let mut boundary = vec![entry];
            for segment in self.contour_segments(edges).chain([to_cross, to_entry]) {
                boundary.extend(segment.points(*boundary.last().unwrap(), curves::TOLERANCE));
            }
            Box::new(LoosePiece::new(
                Polygon::new(LineString::new(boundary), vec![]),
                clearance,
                curves::TOLERANCE,
            ))
        }))
    }
}

#[derive(Clone, Copy)]
struct Crossover {
    point: XY,
    in_angle: f64,
    out_angle: f64,
}

pub(super) fn contour_starts(
    ring: &LineString,
    edges: &[CurveEdge],
    sheet: &Polygon,
    footprints: &[CutProfile],
    owner: usize,
    settings: PlasmaSettings,
    manual_entry: Option<XY>,
) -> Vec<Start> {
    let material = &footprints[owner].footprint.material;
    let other_rings: Vec<_> = footprints[owner]
        .rings()
        .map(|(_, ring)| ring)
        .filter(|candidate| !std::ptr::eq(*candidate, ring))
        .collect();
    let lengths: Vec<_> = edges.iter().map(|edge| edge.length()).collect();
    let mut candidates: Vec<_> = (0..edges.len()).filter(|&i| lengths[i] > 1e-8).collect();
    candidates.sort_by(|&a, &b| lengths[b].total_cmp(&lengths[a]));
    let fixed = if let Some(point) = manual_entry {
        let closest = curves::nearest(edges, point);
        let Some((index, fraction, _)) = closest.filter(|&(_, _, error)| error <= ARC_TOLERANCE)
        else {
            return Vec::new();
        };
        candidates.retain(|&candidate| candidate == index);
        Some(fraction)
    } else {
        None
    };

    let sampled: Vec<_> = edges
        .iter()
        .map(|edge| {
            LineString::new(
                std::iter::once(edge.start)
                    .chain(edge.movement.points(edge.start, curves::TOLERANCE))
                    .collect(),
            )
        })
        .collect();
    let clear = |lead: &Lead, tangent_edge: usize| {
        // The lead touches its own edge tangentially. Every other edge must stay clear.
        let coincident = match (lead.movement, edges[tangent_edge].movement) {
            (
                Segment::Arc { center, .. },
                Segment::Arc {
                    center: edge_center,
                    ..
                },
            ) => distance(center, edge_center) <= EPSILON,
            _ => false,
        };
        !coincident
            && !sampled
                .iter()
                .enumerate()
                .any(|(i, edge)| i != tangent_edge && lead.path.intersects(edge))
            && !other_rings.iter().any(|ring| lead.path.intersects(*ring))
            && !footprints.iter().enumerate().any(|(i, other)| {
                i != owner
                    && lead.bounds.intersects(&other.footprint.bounds)
                    && if other.outside {
                        lead.path.intersects(&other.footprint.material)
                    } else {
                        other.rings().any(|(_, ring)| lead.path.intersects(ring))
                    }
            })
            && sheet.relate(&lead.path).is_covers()
    };

    let early = if settings.lead_in_enabled && settings.lead_out_enabled {
        settings.lead_out_early
    } else {
        0.0
    };
    let perimeter = lengths.iter().sum::<f64>();
    if early > 0.0 && early >= perimeter / 2.0 {
        return Vec::new();
    }

    let mut starts = Vec::new();
    for index in candidates {
        let edge = edges[index];
        let length = lengths[index];
        let arc_intervals = match edge.movement {
            Segment::Arc { sweep, .. } => (sweep.abs() / 60.0).ceil() as usize,
            Segment::Line { .. } => 1,
        };
        let intervals = ((length / 40.0).ceil() as usize).max(arc_intervals) * 4;
        let automatic = [0.5, 0.25, 0.75].into_iter().chain(
            (1..intervals)
                .filter(|i| i % (intervals / 4) != 0)
                .map(|i| i as f64 / intervals as f64),
        );
        for fraction in fixed
            .into_iter()
            .chain(automatic.filter(|_| fixed.is_none()))
        {
            let from_vertex = length * fraction;
            let entry = edge.point(fraction);
            let mut pierce = entry;
            let mut lead_in = None;
            if settings.lead_in_enabled {
                let center = entry + left_of(edge.tangent(fraction)) * settings.lead_in_radius;
                pierce = center + rotate(entry - center, -settings.lead_in_angle);
                let lead = Lead::new(
                    pierce,
                    Segment::Arc {
                        to: entry,
                        center,
                        sweep: settings.lead_in_angle,
                    },
                );
                if material.intersects(&Point::from(pierce)) || !clear(&lead, index) {
                    continue;
                }
                lead_in = Some(lead);
            }

            let mut contour_vertices = edges.len();
            let mut contour_end = entry;
            let mut end_fraction = fraction;
            let mut lead_out = None;
            let mut crossover = None;
            if settings.lead_out_enabled {
                let (end_edge, vertices, from_end) = if early > 0.0 {
                    finish_edge(&lengths, index, from_vertex, early)
                } else {
                    (index, edges.len(), length - from_vertex)
                };
                if lengths[end_edge] <= EPSILON {
                    continue;
                }
                let edge = edges[end_edge];
                if early > 0.0 {
                    end_fraction = 1.0 - from_end / lengths[end_edge];
                    contour_end = edge.point(end_fraction);
                }
                contour_vertices = vertices;
                let center =
                    contour_end + left_of(edge.tangent(end_fraction)) * settings.lead_out_radius;
                let mut sweep = settings.lead_out_angle;
                if early > 0.0 {
                    let Some(cross) = first_crossover(
                        pierce,
                        lead_in.as_ref().unwrap().movement,
                        contour_end,
                        center,
                        sweep,
                    ) else {
                        continue;
                    };
                    sweep = sweep.min(
                        cross.out_angle
                            + (CROSSOVER_OVERRUN / settings.lead_out_radius).to_degrees(),
                    );
                    crossover = Some(cross);
                }
                let end = center + rotate(contour_end - center, sweep);
                let movement = Segment::Arc {
                    to: end,
                    center,
                    sweep,
                };
                let lead = Lead::new(contour_end, movement);
                if !clear(&lead, end_edge) {
                    continue;
                }
                lead_out = Some(lead);
            }

            starts.push(Start {
                edge: index,
                entry_fraction: fraction,
                pierce,
                lead_in,
                contour_vertices,
                contour_end,
                end_fraction,
                lead_out,
                crossover,
                released_piece: OnceCell::new(),
            });
        }
    }
    starts
}

// Walk back from the entry along the ring. Return the final edge, the number
// of vertices cut on the way there, and the distance back from that edge's end.
fn finish_edge(lengths: &[f64], entry: usize, from_vertex: f64, early: f64) -> (usize, usize, f64) {
    if early < from_vertex {
        return (entry, lengths.len(), lengths[entry] - from_vertex + early);
    }
    let mut remaining = early - from_vertex;
    for skipped in 1..lengths.len() {
        let edge = (entry + lengths.len() - skipped) % lengths.len();
        if remaining < lengths[edge] {
            return (edge, lengths.len() - skipped, remaining);
        }
        remaining -= lengths[edge];
    }
    (entry, 0, remaining)
}

// Test the actual circular arcs. A tangent contact or a hit at either endpoint
// does not cross the lead-in and therefore cannot be used to finish an early cut.
fn first_crossover(
    in_start: XY,
    lead_in: Segment,
    out_start: XY,
    b: XY,
    out_sweep: f64,
) -> Option<Crossover> {
    let Segment::Arc {
        center: a,
        sweep: in_sweep,
        ..
    } = lead_in
    else {
        return None;
    };
    let (r, s) = (distance(a, in_start), distance(b, out_start));
    let separation = distance(a, b);
    if separation <= (r - s).abs() + EPSILON || separation >= r + s - EPSILON {
        return None;
    }
    let axis = (b - a) / separation;
    let along = (r * r - s * s + separation * separation) / (2.0 * separation);
    let offset = left_of(axis) * (r * r - along * along).max(0.0).sqrt();
    let middle = a + axis * along;
    let interior = |start: XY, center: XY, point: XY, sweep: f64| {
        let from = start - center;
        let to = point - center;
        let angle = (from.x * to.y - from.y * to.x)
            .atan2(from.x * to.x + from.y * to.y)
            .to_degrees()
            .rem_euclid(360.0);
        (angle > EPSILON && angle < sweep - EPSILON).then_some(angle)
    };
    [middle + offset, middle - offset]
        .into_iter()
        .filter_map(|point| {
            Some(Crossover {
                point,
                in_angle: interior(in_start, a, point, in_sweep)?,
                out_angle: interior(out_start, b, point, out_sweep)?,
            })
        })
        .min_by(|a, b| a.out_angle.total_cmp(&b.out_angle))
}
