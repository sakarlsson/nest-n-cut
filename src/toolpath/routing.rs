use geo::{
    BooleanOps, BoundingRect, Buffer, Contains, Distance, Euclidean, Intersects, Line, LineString,
    MultiPolygon, Point, Polygon, Rect, Relate,
    bool_ops::unary_union,
    line_intersection::{LineIntersection, line_intersection},
};

use super::{TravelMode, Traverse, distance};
use crate::geometry::{XY, xy};

pub(super) const EPSILON: f64 = 1e-7;
const ROUTING_MARGIN: f64 = 0.02;

pub(super) struct LoosePiece {
    region: Polygon,
    clearance: f64,
    chord_error: f64,
    keepout: MultiPolygon,
    guide: MultiPolygon,
    guide_box: Polygon,
    bounds: Rect,
    edges: Vec<(Rect, Line)>,
}

impl LoosePiece {
    pub fn new(region: Polygon, clearance: f64, chord_error: f64) -> Self {
        // The extra radial allowance covers the chord error of geo's rounded buffer.
        let radius = (clearance + chord_error) * 1.01 + 0.001;
        let keepout = region.buffer(radius);
        let guide = region.buffer(radius + ROUTING_MARGIN);
        let guide_box = guide
            .bounding_rect()
            .expect("nonempty loose piece")
            .to_polygon();
        let margin = xy(
            clearance + chord_error + EPSILON,
            clearance + chord_error + EPSILON,
        );
        let expand = |bounds: Rect| Rect::new(bounds.min() - margin, bounds.max() + margin);
        let bounds = expand(region.bounding_rect().expect("nonempty loose piece"));
        let edges = region
            .exterior()
            .lines()
            .map(|edge| (expand(edge.bounding_rect()), edge))
            .collect();
        Self {
            region,
            clearance,
            chord_error,
            keepout,
            guide,
            guide_box,
            bounds,
            edges,
        }
    }

    pub fn blocks_cut(
        &self,
        path: &LineString,
        bounds: Rect,
        chord_error: f64,
        ignore_clearance: bool,
    ) -> bool {
        let margin = xy(chord_error + EPSILON, chord_error + EPSILON);
        let clearance = if ignore_clearance {
            0.0
        } else {
            self.clearance
        };
        Rect::new(bounds.min() - margin, bounds.max() + margin).intersects(&self.bounds)
            && Euclidean.distance(&self.region, path)
                <= clearance + self.chord_error + chord_error + EPSILON
    }

    pub fn clearance(&self) -> f64 {
        self.clearance
    }

    pub fn encloses(&self, contour: &LineString) -> bool {
        self.region.relate(contour).is_covers()
    }

    fn blocks(&self, line: Line, bounds: Rect) -> bool {
        bounds.intersects(&self.bounds) && self.bounds.intersects(&line)
            // A segment wholly inside the piece can miss every boundary edge.
            && (self.region.intersects(&Point::from(line.start))
                || self.edges.iter().any(|(edge_bounds, edge)| {
                    bounds.intersects(edge_bounds)
                        && edge_bounds.intersects(&line)
                        && Euclidean.distance(edge, &line) <= self.clearance + self.chord_error + EPSILON
                }))
    }

    fn allows_departure(&self, departure: Departure, to: XY) -> bool {
        let line = Line::new(departure.point, to);
        let start = Point::from(line.start);
        if !self.keepout.intersects(&start) {
            return !self.blocks(line, line.bounding_rect());
        }
        let delta = line.end - line.start;
        if delta.x * departure.outward.x + delta.y * departure.outward.y <= EPSILON
            || self.region.intersects(&Point::from(line.end))
            || self.keepout.intersects(&Point::from(line.end))
        {
            return false;
        }
        // A hole lead-out can finish inside the slug just released. Allow a single
        // outward crossing from there. Other departures may only touch at the start.
        let inside_slug = departure.from_hole_lead_out && self.region.contains(&start);
        let at_start = (!inside_slug).then_some(line.start);
        if unique_contact(line, self.region.exterior().lines(), at_start).is_none() {
            return false;
        }
        // Allow one connected prefix inside the new piece's buffer. An isolated
        // tangent later in the move counts as another contact and disqualifies it.
        let edges = self.keepout.iter().flat_map(|polygon| {
            polygon
                .interiors()
                .iter()
                .chain(std::iter::once(polygon.exterior()))
                .flat_map(LineString::lines)
        });
        unique_contact(line, edges, None).is_some_and(|exit| {
            let remainder = Line::new(exit, line.end);
            !self.blocks(remainder, remainder.bounding_rect())
        })
    }
}

fn unique_contact(
    line: Line,
    edges: impl Iterator<Item = Line>,
    mut contact: Option<XY>,
) -> Option<XY> {
    for edge in edges {
        match line_intersection(line, edge) {
            Some(LineIntersection::SinglePoint { intersection, .. }) => {
                if contact.is_some_and(|first| distance(first, intersection) > EPSILON) {
                    return None;
                }
                contact.get_or_insert(intersection);
            }
            Some(LineIntersection::Collinear { .. }) => return None,
            None => {}
        }
    }
    contact
}

#[derive(Clone, Copy)]
pub(super) struct Departure {
    pub point: XY,
    pub outward: XY,
    pub from_hole_lead_out: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Waypoints {
    Bounds,
    Detailed,
}

pub(super) struct Router<'a> {
    stock: Rect,
    earlier: Vec<&'a LoosePiece>,
    latest: &'a LoosePiece,
    departure: Departure,
    waypoints: Waypoints,
    graph: Option<Graph>,
}

impl<'a> Router<'a> {
    pub fn new(
        stock: Rect,
        earlier: Vec<&'a LoosePiece>,
        latest: &'a LoosePiece,
        departure: Departure,
        waypoints: Waypoints,
    ) -> Self {
        Self {
            stock,
            earlier,
            latest,
            departure,
            waypoints,
            graph: None,
        }
    }

    pub fn route(&mut self, pierce: XY, high_retract: f64) -> Traverse {
        if self.departure_clear(pierce) {
            return Traverse {
                points: vec![self.departure.point, pierce],
                mode: TravelMode::Normal,
            };
        }
        if self.graph.is_none() {
            self.graph = Some(self.build_graph());
        }
        let graph = self.graph.as_ref().unwrap();
        let mut best = f64::INFINITY;
        let mut end = None;
        for (index, node) in graph.nodes.iter().enumerate() {
            let cost = graph.distances[index] + distance(*node, pierce);
            if cost < best && self.segment_clear(*node, pierce) {
                best = cost;
                end = Some(index);
            }
        }
        let Some(mut index) = end else {
            return Traverse {
                points: vec![self.departure.point, pierce],
                mode: TravelMode::HighRetract {
                    height: high_retract,
                },
            };
        };
        let mut points = vec![pierce];
        loop {
            points.push(graph.nodes[index]);
            let Some(previous) = graph.parents[index] else {
                break;
            };
            index = previous;
        }
        points.push(self.departure.point);
        points.reverse();
        Traverse {
            points,
            mode: TravelMode::Normal,
        }
    }

    fn departure_clear(&self, to: XY) -> bool {
        let line = Line::new(self.departure.point, to);
        let bounds = line.bounding_rect();
        !self.earlier.iter().any(|piece| piece.blocks(line, bounds))
            && self.latest.allows_departure(self.departure, to)
    }

    fn segment_clear(&self, from: XY, to: XY) -> bool {
        let line = Line::new(from, to);
        let bounds = line.bounding_rect();
        !self
            .earlier
            .iter()
            .chain(std::iter::once(&self.latest))
            .any(|piece| piece.blocks(line, bounds))
    }

    fn build_graph(&self) -> Graph {
        let pieces = self
            .earlier
            .iter()
            .copied()
            .chain(std::iter::once(self.latest));
        // The guide only supplies candidate waypoints. Edge visibility still
        // uses each piece's actual shape and clearance.
        let blocked = match self.waypoints {
            Waypoints::Bounds => unary_union(pieces.map(|piece| &piece.guide_box)),
            Waypoints::Detailed => unary_union(pieces.map(|piece| &piece.guide)),
        };
        let free = self.stock.to_polygon().difference(&blocked);
        let mut nodes: Vec<_> = free
            .iter()
            .flat_map(|polygon| {
                polygon
                    .interiors()
                    .iter()
                    .chain(std::iter::once(polygon.exterior()))
                    .flat_map(|ring| ring.0.iter().take(ring.0.len().saturating_sub(1)).copied())
            })
            .filter(|point| self.stock.intersects(&Point::from(*point)))
            .collect();
        nodes.sort_by(|a, b| a.x.total_cmp(&b.x).then_with(|| a.y.total_cmp(&b.y)));
        nodes.dedup();
        let mut distances: Vec<_> = nodes
            .iter()
            .map(|node| {
                if self.departure_clear(*node) {
                    distance(self.departure.point, *node)
                } else {
                    f64::INFINITY
                }
            })
            .collect();
        let mut parents = vec![None; nodes.len()];
        let mut settled = vec![false; nodes.len()];
        // Run Dijkstra once per exit. Test visibility on demand and share the
        // shortest paths to graph vertices across all eligible pierces.
        while let Some(next) = (0..nodes.len())
            .filter(|&i| !settled[i] && distances[i].is_finite())
            .min_by(|&a, &b| distances[a].total_cmp(&distances[b]))
        {
            settled[next] = true;
            for (index, node) in nodes.iter().enumerate() {
                let cost = distances[next] + distance(nodes[next], *node);
                if !settled[index]
                    && cost < distances[index]
                    && self.segment_clear(nodes[next], *node)
                {
                    distances[index] = cost;
                    parents[index] = Some(next);
                }
            }
        }
        Graph {
            nodes,
            distances,
            parents,
        }
    }
}

struct Graph {
    nodes: Vec<XY>,
    distances: Vec<f64>,
    parents: Vec<Option<usize>>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::{polygon, rectangle};

    fn piece(min: XY, max: XY) -> LoosePiece {
        LoosePiece::new(rectangle(min, max), 1.0, 0.0)
    }

    fn departure(point: XY, outward: XY) -> Departure {
        Departure {
            point,
            outward,
            from_hole_lead_out: false,
        }
    }

    #[test]
    fn uses_direct_travel_and_detours_around_loose_pieces() {
        let stock = Rect::new(xy(0.0, 0.0), xy(40.0, 30.0));
        let latest = piece(xy(2.0, 10.0), xy(8.0, 20.0));
        let blocker = piece(xy(15.0, 9.0), xy(25.0, 21.0));
        let exit = xy(8.0, 15.0);
        let mut router = Router::new(
            stock,
            vec![&blocker],
            &latest,
            departure(exit, xy(1.0, 0.0)),
            Waypoints::Bounds,
        );
        let direct = router.route(xy(12.0, 15.0), 25.0);
        assert_eq!(direct.mode, TravelMode::Normal);
        assert_eq!(direct.points, [exit, xy(12.0, 15.0)]);
        let detour = router.route(xy(30.0, 15.0), 25.0);
        assert_eq!(detour.mode, TravelMode::Normal);
        assert!(detour.points.len() > 2);
        assert!(router.departure_clear(detour.points[1]));
        assert!(
            detour.points[1..]
                .windows(2)
                .all(|p| router.segment_clear(p[0], p[1]))
        );
    }

    #[test]
    fn uses_configured_high_retract_when_a_loose_piece_spans_the_travel_area() {
        let stock = Rect::new(xy(0.0, 0.0), xy(40.0, 30.0));
        let latest = piece(xy(2.0, 10.0), xy(8.0, 20.0));
        let blocker = piece(xy(15.0, 0.5), xy(25.0, 29.5));
        let exit = xy(8.0, 15.0);
        let pierce = xy(30.0, 15.0);
        for waypoints in [Waypoints::Bounds, Waypoints::Detailed] {
            let mut router = Router::new(
                stock,
                vec![&blocker],
                &latest,
                departure(exit, xy(1.0, 0.0)),
                waypoints,
            );
            assert_eq!(
                router.route(pierce, 32.0),
                Traverse {
                    points: vec![exit, pierce],
                    mode: TravelMode::HighRetract { height: 32.0 },
                }
            );
        }
    }

    #[test]
    fn detailed_waypoints_recover_a_detour_through_a_concavity() {
        let obstacle = LoosePiece::new(
            polygon(vec![
                xy(2.0, 2.0),
                xy(22.0, 2.0),
                xy(22.0, 22.0),
                xy(18.0, 22.0),
                xy(18.0, 6.0),
                xy(6.0, 6.0),
                xy(6.0, 22.0),
                xy(2.0, 22.0),
            ])
            .unwrap(),
            1.0,
            0.0,
        );
        let latest = piece(xy(8.0, 10.0), xy(11.0, 14.0));
        let stock = Rect::new(xy(0.0, 0.0), xy(30.0, 30.0));
        let exit = xy(11.0, 12.0);
        let pierce = xy(3.0, 27.0);
        let router = |waypoints| {
            Router::new(
                stock,
                vec![&obstacle],
                &latest,
                departure(exit, xy(1.0, 0.0)),
                waypoints,
            )
        };
        assert_eq!(
            router(Waypoints::Bounds).route(pierce, 25.0).mode,
            TravelMode::HighRetract { height: 25.0 }
        );
        let mut detailed = router(Waypoints::Detailed);
        let route = detailed.route(pierce, 25.0);
        assert_eq!(route.mode, TravelMode::Normal);
        assert!(route.points.len() > 2);
        assert!(detailed.departure_clear(route.points[1]));
        assert!(
            route.points[1..]
                .windows(2)
                .all(|p| detailed.segment_clear(p[0], p[1]))
        );
    }

    #[test]
    fn segment_filter_matches_exact_clearance() {
        let region = polygon(vec![
            xy(0.0, 0.0),
            xy(10.0, 0.0),
            xy(10.0, 10.0),
            xy(6.0, 10.0),
            xy(6.0, 4.0),
            xy(0.0, 4.0),
        ])
        .unwrap();
        let points = [-2.0, -1.0, 0.0, 2.0, 4.0, 5.0, 7.0, 11.0, 12.0];
        let points: Vec<_> = points
            .into_iter()
            .flat_map(|x| points.map(|y| xy(x, y)))
            .collect();
        for clearance in [0.0, 1.0] {
            let obstacle = LoosePiece::new(region.clone(), clearance, 0.0);
            for &start in &points {
                for &end in &points {
                    let line = Line::new(start, end);
                    let expected = Euclidean.distance(&region, &line) <= clearance + EPSILON;
                    assert_eq!(
                        obstacle.blocks(line, line.bounding_rect()),
                        expected,
                        "{line:?} at {clearance} mm"
                    );
                }
            }
        }
    }

    #[test]
    fn rejects_grazing_and_reentry_even_for_the_piece_just_released() {
        let region = polygon(vec![
            xy(0.0, 0.0),
            xy(10.0, 0.0),
            xy(10.0, 10.0),
            xy(7.0, 10.0),
            xy(7.0, 3.0),
            xy(3.0, 3.0),
            xy(3.0, 10.0),
            xy(0.0, 10.0),
        ])
        .unwrap();
        let loose = LoosePiece::new(region, 1.0, 0.0);
        let edge = departure(xy(3.0, 6.0), xy(1.0, 0.0));
        assert!(loose.allows_departure(edge, xy(5.0, 12.0)));
        assert!(!loose.allows_departure(edge, xy(12.0, 6.0)));
        assert!(!loose.allows_departure(edge, xy(3.0, 12.0)));

        let inside = departure(xy(2.5, 6.0), xy(1.0, 0.0));
        assert!(!loose.allows_departure(inside, xy(5.0, 12.0)));
        let lead_out = Departure {
            from_hole_lead_out: true,
            ..inside
        };
        assert!(loose.allows_departure(lead_out, xy(5.0, 12.0)));
        assert!(!loose.allows_departure(lead_out, xy(12.0, 6.0)));
        assert!(!loose.allows_departure(lead_out, xy(-2.0, 6.0)));
    }
}
