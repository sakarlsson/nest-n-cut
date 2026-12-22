use std::{cmp::Ordering, rc::Rc};

use geo::{BoundingRect, Distance, Euclidean, Intersects, Line, LineString, Point, Polygon, Rect};

use super::{
    ARC_TOLERANCE, ContourCut, ContourKind, CutProfile, Footprint, PlasmaSettings, Start, Toolpath,
    TravelMode, Traverse, contour_starts, curves, distance,
    neighbors::Graph,
    routing::{Departure, LoosePiece, Router, Waypoints},
};
use crate::geometry::{CurveEdge, Outline, Profile, ProfileContour, XY, left_of, xy};

struct Contour {
    owner: usize,
    part_index: usize,
    kind: ContourKind,
    hole_index: Option<usize>,
    ring: LineString,
    edges: Vec<CurveEdge>,
    bounds: Rect,
    chord_error: f64,
    loose: LoosePiece,
    starts: Vec<Start>,
}

impl Contour {
    fn departure(&self, start: &Start) -> Departure {
        Departure {
            point: start.exit(),
            outward: self.outward(start),
            from_hole_lead_out: self.kind == ContourKind::Hole && start.lead_out.is_some(),
        }
    }

    fn outward(&self, start: &Start) -> XY {
        let edge_index = (start.edge + start.contour_vertices) % self.edges.len();
        let left = left_of(self.edges[edge_index].tangent(start.end_fraction));
        match self.kind {
            ContourKind::Outside => left,
            ContourKind::Hole => left * -1.0,
        }
    }

    fn cut(&self, start: &Start) -> ContourCut {
        let contour = curves::joined(start.contour_segments(&self.edges));
        ContourCut {
            part_index: self.part_index,
            kind: self.kind,
            pierce: start.pierce,
            lead_in: start.lead_in.as_ref().map(|lead| lead.movement),
            contour,
            lead_out: start.lead_out.as_ref().map(|lead| lead.movement),
        }
    }

    fn released_piece(&self, start: usize) -> &LoosePiece {
        self.starts[start]
            .released_piece(&self.edges, self.loose.clearance())
            .unwrap_or(&self.loose)
    }
}

#[derive(Default)]
struct Part {
    holes: Vec<usize>,
    inner: Option<InnerGraph>,
    outside: Option<usize>,
    inserts: Vec<usize>,
}

impl Part {
    fn complete(&self, done: &[bool]) -> bool {
        self.outside.map_or_else(
            || self.holes.iter().all(|&hole| done[hole]),
            |outside| done[outside],
        )
    }
}

struct InnerGraph {
    neighbors: Graph,
    outside_links: Vec<Vec<bool>>,
}

impl InnerGraph {
    fn new(holes: &[usize], outside: Option<&Contour>, contours: &[Contour]) -> Self {
        let footprints: Vec<_> = holes
            .iter()
            .map(|&index| {
                let contour = &contours[index];
                Footprint {
                    material: Polygon::new(contour.ring.clone(), vec![]),
                    bounds: contour.bounds,
                }
            })
            .collect();
        let outside_links = footprints
            .iter()
            .enumerate()
            .map(|(hole, footprint)| {
                outside
                    .map_or(&[][..], |cut| cut.starts.as_slice())
                    .iter()
                    .map(|start| {
                        let link = Line::new(footprint.bounds.center(), start.pierce);
                        let bounds = link.bounding_rect();
                        !footprints.iter().enumerate().any(|(other, obstacle)| {
                            other != hole
                                && bounds.intersects(&obstacle.bounds)
                                && link.intersects(&obstacle.material)
                        })
                    })
                    .collect()
            })
            .collect();
        Self {
            neighbors: Graph::new(&footprints),
            outside_links,
        }
    }

    fn linked(&self, from: usize, to: Option<usize>, outside_start: usize) -> bool {
        match to {
            Some(hole) => self.neighbors.linked(from, hole),
            None => self.outside_links[from][outside_start],
        }
    }
}

pub(super) fn plan(
    sheet: &Outline,
    profiles: &[Profile],
    footprints: &[CutProfile],
    settings: PlasmaSettings,
) -> Result<Toolpath, String> {
    let mut parts = Vec::with_capacity(footprints.len());
    let mut contours = Vec::new();
    for (owner, footprint) in footprints.iter().enumerate() {
        let mut part = Part::default();
        for (kind, ring) in footprint.rings() {
            let contour_key = match kind {
                ContourKind::Hole => ProfileContour::Hole(part.holes.len()),
                ContourKind::Outside => ProfileContour::Outside,
            };
            let manual_entry = footprint.entries.get(&contour_key).copied();
            let edges = footprint.cut_edges(contour_key, ring);
            let chord_error = footprint.chord_error(contour_key);
            let starts = contour_starts(
                ring,
                &edges,
                &sheet.shape,
                footprints,
                owner,
                settings,
                manual_entry,
            );
            if starts.is_empty() {
                let label = match kind {
                    ContourKind::Hole => "a hole",
                    ContourKind::Outside => "the outside contour",
                };
                let reason = match (settings.lead_in_enabled, settings.lead_out_enabled) {
                    (true, true) if settings.lead_out_early > 0.0 => {
                        "No clear lead-out crossing. Reduce Early end, adjust the lead arcs, or move the profile."
                    }
                    (true, true) => {
                        "No room for the leads. Adjust their radius or angle, or move the profile."
                    }
                    (true, false) => {
                        "No room for the lead-in. Adjust its radius or angle, or move the profile."
                    }
                    (false, true) => {
                        "No room for the lead-out. Adjust its radius or angle, or move the profile."
                    }
                    (false, false) => "No valid pierce point.",
                };
                if manual_entry.is_some() {
                    return Err(format!(
                        "{} · {label} · The selected entry does not fit the cut or leads. Move or remove it in Entry Points.",
                        profiles[footprint.index].name
                    ));
                }
                return Err(format!(
                    "{} · {label} · {reason}",
                    profiles[footprint.index].name
                ));
            }
            let region = Polygon::new(ring.clone(), vec![]);
            let bounds = region.bounding_rect().expect("nonempty cut contour");
            let index = contours.len();
            let hole_index = (kind == ContourKind::Hole).then_some(part.holes.len());
            match kind {
                ContourKind::Hole => part.holes.push(index),
                ContourKind::Outside => part.outside = Some(index),
            }
            contours.push(Contour {
                owner,
                part_index: footprint.index,
                kind,
                hole_index,
                ring: ring.clone(),
                edges,
                bounds,
                chord_error,
                loose: LoosePiece::new(region, settings.xy_clearance, chord_error),
                starts,
            });
        }
        if !part.holes.is_empty() {
            part.inner = Some(InnerGraph::new(
                &part.holes,
                part.outside.map(|index| &contours[index]),
                &contours,
            ));
        }
        parts.push(part);
    }

    // Any enabled closed cut can release material containing an insert,
    // including an outside contour whose hole was disabled.
    for (owner, part) in parts.iter_mut().enumerate() {
        let releases = part.holes.iter().copied().chain(part.outside);
        for index in releases {
            let contour = &contours[index];
            for other in &contours {
                if other.owner != owner
                    && !part.inserts.contains(&other.owner)
                    && contour.bounds.intersects(&other.bounds)
                    && contour.loose.encloses(&other.ring)
                {
                    part.inserts.push(other.owner);
                }
            }
        }
    }

    let prerequisites: Vec<_> = parts.iter().map(|part| part.inserts.as_slice()).collect();
    let graph = Graph::new(footprints.iter().map(|part| &part.footprint));
    let origin = Point::new(0.0, 0.0);
    let closest = prerequisites
        .iter()
        .enumerate()
        .filter(|(_, inserts)| inserts.is_empty())
        .map(|(index, _)| {
            (
                index,
                Euclidean.distance(&origin, &footprints[index].footprint.material),
            )
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(index, _)| index);
    let route = |first_part| {
        find_path(
            &parts,
            &contours,
            &graph,
            &prerequisites,
            sheet.bounds,
            settings,
            first_part,
        )
    };
    // Let another part start if that yields a complete route or fewer high retracts.
    let best = match route(closest) {
        Ok(path) if path.high_retract_count == 0 => Ok(path),
        preferred if closest.is_some() && parts.len() > 1 => match (preferred, route(None)) {
            (Ok(a), Ok(b)) if b.high_retract_count < a.high_retract_count => Ok(b),
            (Ok(a), _) => Ok(a),
            (Err(_), fallback) => fallback,
        },
        preferred => preferred,
    };
    best.map_err(|index| {
        let contour = &contours[index];
        let label = match contour.kind {
            ContourKind::Hole => "a hole",
            ContourKind::Outside => "the outside contour",
        };
        let advice = if footprints.iter().any(|part| !part.entries.is_empty()) {
            "Check the selected entry points, layout, leads, and XY clearance."
        } else {
            "Adjust the layout, leads, or XY clearance."
        };
        format!(
            "{} · No complete toolpath found with clearance for {label}. {advice}",
            profiles[contour.part_index].name
        )
    })
}

fn find_path(
    parts: &[Part],
    contours: &[Contour],
    graph: &Graph,
    prerequisites: &[&[usize]],
    stock: Rect,
    settings: PlasmaSettings,
    first_part: Option<usize>,
) -> Result<Toolpath, usize> {
    let attempt = |waypoints| {
        let run = |width| {
            search(
                parts,
                contours,
                stock,
                settings,
                width,
                waypoints,
                PartOrder::Any(first_part),
            )
            .map(|state| materialize(state, contours, stock, settings, waypoints))
        };
        let first = run(12);
        if first
            .as_ref()
            .is_ok_and(|path| path.high_retract_count == 0)
        {
            return first;
        }
        match (first, run(48)) {
            (Ok(a), Ok(b)) if Score::of(&b).compare(Score::of(&a)).is_lt() => Ok(b),
            (Ok(a), _) => Ok(a),
            (Err(_), second) => second,
        }
    };
    let guided = |order, width| {
        search(
            parts,
            contours,
            stock,
            settings,
            width,
            Waypoints::Bounds,
            order,
        )
        .ok()
        .map(|state| materialize(state, contours, stock, settings, Waypoints::Bounds))
    };
    if let Some(order) = graph.part_order(prerequisites, first_part) {
        // Prefer a complete neighbor route with ordinary travel. If the
        // center-distance winner cannot be routed, try other graph orders.
        if let Some(path) = guided(PartOrder::Fixed(&order), 4)
            .or_else(|| guided(PartOrder::Neighbors(graph, first_part), 12))
        {
            return Ok(path);
        }
    }
    attempt(Waypoints::Bounds).or_else(|_| attempt(Waypoints::Detailed))
}

fn materialize(
    state: State,
    contours: &[Contour],
    stock: Rect,
    settings: PlasmaSettings,
    waypoints: Waypoints,
) -> Toolpath {
    let mut steps = Vec::with_capacity(contours.len());
    let mut step = state.step;
    while let Some(current) = step {
        let mut current = Rc::try_unwrap(current).expect("only the chosen path remains");
        step = current.previous.take();
        steps.push(current);
    }
    steps.reverse();
    let mut cuts = Vec::with_capacity(steps.len());
    let mut traverses = Vec::with_capacity(steps.len().saturating_sub(1));
    let mut score = Score::default();
    for index in 0..steps.len() {
        let current = &mut steps[index];
        let contour = &contours[current.contour];
        let start = &contour.starts[current.start];
        cuts.push(contour.cut(start));
        let Some(mut travel) = current.travel.take() else {
            continue;
        };
        if waypoints == Waypoints::Bounds && matches!(travel.mode, TravelMode::HighRetract { .. }) {
            // Refine selected crossings with exactly the pieces released at
            // this point in the program, including the preceding cut.
            let previous = &steps[index - 1];
            let latest = &contours[previous.contour];
            let exit = &latest.starts[previous.start];
            let earlier = steps[..index - 1]
                .iter()
                .map(|step| contours[step.contour].released_piece(step.start))
                .collect();
            travel = Router::new(
                stock,
                earlier,
                latest.released_piece(previous.start),
                latest.departure(exit),
                Waypoints::Detailed,
            )
            .route(start.pierce, settings.resolved_high_retract());
        }
        score.add_traverse(&travel);
        traverses.push(travel);
    }
    Toolpath {
        settings,
        cuts,
        traverses,
        travel_distance: score.xy,
        high_retract_count: score.retracts,
    }
}

#[derive(Clone, Copy, Default)]
struct Score {
    retracts: usize,
    inner_jumps: usize,
    xy: f64,
}

impl Score {
    fn of(path: &Toolpath) -> Self {
        Self {
            retracts: path.high_retract_count,
            xy: path.travel_distance,
            ..Self::default()
        }
    }

    fn add_traverse(&mut self, travel: &Traverse) {
        self.retracts += usize::from(matches!(travel.mode, TravelMode::HighRetract { .. }));
        self.xy += travel
            .points
            .windows(2)
            .map(|p| distance(p[0], p[1]))
            .sum::<f64>();
    }

    fn compare(self, other: Self) -> Ordering {
        self.retracts
            .cmp(&other.retracts)
            .then_with(|| self.inner_jumps.cmp(&other.inner_jumps))
            .then_with(|| self.xy.total_cmp(&other.xy))
    }
}

#[derive(Debug)]
struct Step {
    contour: usize,
    start: usize,
    travel: Option<Traverse>,
    previous: Option<Rc<Step>>,
}

struct State {
    done: Vec<bool>,
    active: Option<usize>,
    step: Option<Rc<Step>>,
    score: Score,
    departure_estimate: f64,
}

#[derive(Clone, Copy)]
enum PartOrder<'a> {
    Any(Option<usize>),
    Fixed(&'a [usize]),
    Neighbors(&'a Graph, Option<usize>),
}

impl State {
    fn rank(&self) -> Score {
        Score {
            xy: self.score.xy + self.departure_estimate,
            ..self.score
        }
    }

    fn eligible(
        &self,
        parts: &[Part],
        order: PartOrder<'_>,
        previous: Option<usize>,
    ) -> Vec<usize> {
        let mut eligible = Vec::new();
        let next_part = self.active.or_else(|| match order {
            PartOrder::Fixed(order) => order
                .iter()
                .copied()
                .find(|&index| !parts[index].complete(&self.done)),
            _ => None,
        });
        for (index, part) in parts.iter().enumerate() {
            if part.complete(&self.done)
                || next_part.is_some_and(|next| next != index)
                || (self.active.is_none()
                    && matches!(order, PartOrder::Neighbors(graph, _)
                    if previous.is_some_and(|from| !graph.linked(from, index))))
                || part
                    .inserts
                    .iter()
                    .any(|&insert| !parts[insert].complete(&self.done))
            {
                continue;
            }
            let waiting = part.holes.iter().copied().filter(|&hole| !self.done[hole]);
            let before = eligible.len();
            eligible.extend(waiting);
            if eligible.len() == before {
                eligible.extend(part.outside);
            }
        }
        eligible
    }

    fn eligible_after(
        &self,
        index: usize,
        contours: &[Contour],
        parts: &[Part],
        order: PartOrder<'_>,
    ) -> Vec<usize> {
        let contour = &contours[index];
        let mut done = self.done.clone();
        done[index] = true;
        let active = (!parts[contour.owner].complete(&done)).then_some(contour.owner);
        Self {
            done,
            active,
            step: None,
            score: Score::default(),
            departure_estimate: 0.0,
        }
        .eligible(parts, order, Some(contour.owner))
    }
}

struct Choice {
    parent: usize,
    contour: usize,
    start: usize,
    lower_bound: Score,
    departure_estimate: f64,
    inner_jump: usize,
}

fn estimate_departure(contour: &Contour, start: &Start, destination: Rect) -> f64 {
    let exit = start.exit();
    let closest = xy(
        exit.x.clamp(destination.min().x, destination.max().x),
        exit.y.clamp(destination.min().y, destination.max().y),
    );
    estimate_to_point(exit, contour.outward(start), closest)
}

fn estimate_to_point(exit: XY, outward: XY, target: XY) -> f64 {
    let delta = target - exit;
    let outward_distance = delta.x * outward.x + delta.y * outward.y;
    distance(exit, target) + 2.0 * (-outward_distance).max(0.0)
}

fn search(
    parts: &[Part],
    contours: &[Contour],
    stock: Rect,
    settings: PlasmaSettings,
    width: usize,
    waypoints: Waypoints,
    order: PartOrder<'_>,
) -> Result<State, usize> {
    let guided = !matches!(order, PartOrder::Any(_));
    let first_part = match order {
        PartOrder::Any(first) | PartOrder::Neighbors(_, first) => first,
        PartOrder::Fixed(_) => None,
    };
    let mut beam = vec![State {
        done: vec![false; contours.len()],
        active: first_part,
        step: None,
        score: Score::default(),
        departure_estimate: 0.0,
    }];
    for _ in contours {
        let mut choices = Vec::new();
        let mut routes = Vec::new();
        let mut blocked_contour = None;
        for (parent, state) in beam.iter().enumerate() {
            let last = state.step.as_deref();
            let released: Vec<_> = std::iter::successors(last, |step| step.previous.as_deref())
                .map(|step| {
                    let contour = &contours[step.contour];
                    let ignore_cut_clearance =
                        contour.kind == ContourKind::Hole && settings.ignore_hole_slug_clearance;
                    (contour.released_piece(step.start), ignore_cut_clearance)
                })
                .collect();
            let exit = last.map(|last| contours[last.contour].starts[last.start].exit());
            let previous = last.map(|last| contours[last.contour].owner);
            for index in state.eligible(parts, order, previous) {
                blocked_contour.get_or_insert(index);
                let contour = &contours[index];
                if released.iter().any(|&(piece, ignore_clearance)| {
                    piece.blocks_cut(
                        &contour.ring,
                        contour.bounds,
                        contour.chord_error,
                        ignore_clearance,
                    )
                }) {
                    continue;
                }
                let part = &parts[contour.owner];
                // Keep accounting for the next part even in the unrestricted search,
                // where a high retract on another cut may rule out a guided route.
                let mut successors = state.eligible_after(index, contours, parts, order);
                let terminal = part
                    .outside
                    .filter(|&outside| contour.hole_index.is_some() && successors == [outside]);
                if let (Some(hole), Some(inner)) = (contour.hole_index, &part.inner)
                    && terminal.is_none()
                    && successors.iter().any(|&next| {
                        contours[next].owner == contour.owner
                            && contours[next]
                                .hole_index
                                .is_some_and(|next| inner.neighbors.linked(hole, next))
                    })
                {
                    successors.retain(|&next| {
                        contours[next].owner == contour.owner
                            && contours[next]
                                .hole_index
                                .is_some_and(|next| inner.neighbors.linked(hole, next))
                    });
                }
                let mut terminal_pierces = Vec::new();
                if let Some(outside_index) = terminal {
                    let outside = &contours[outside_index];
                    let inner = part.inner.as_ref().unwrap();
                    let links = &inner.outside_links[contour.hole_index.unwrap()];
                    let has_link = links.iter().any(|&linked| linked);
                    let onward = state.eligible_after(outside_index, contours, parts, order);
                    for (start, &linked) in outside.starts.iter().zip(links) {
                        if linked || !has_link {
                            let bias = onward
                                .iter()
                                .map(|&next| {
                                    let target = &contours
                                        [parts[contours[next].owner].outside.unwrap_or(next)];
                                    estimate_departure(outside, start, target.bounds)
                                })
                                .reduce(f64::min)
                                .unwrap_or(0.0);
                            terminal_pierces.push((start.pierce, bias));
                        }
                    }
                }
                let previous_hole = last.and_then(|last| {
                    let previous = &contours[last.contour];
                    (previous.owner == contour.owner)
                        .then_some(previous.hole_index)
                        .flatten()
                });
                for (start, candidate) in contour.starts.iter().enumerate() {
                    // Budget for departure before pruning alternative starts.
                    let departure_estimate = if terminal.is_some() {
                        let exit = candidate.exit();
                        let outward = contour.outward(candidate);
                        terminal_pierces
                            .iter()
                            .map(|&(pierce, bias)| estimate_to_point(exit, outward, pierce) + bias)
                            .fold(f64::INFINITY, f64::min)
                    } else if successors.is_empty() {
                        0.0
                    } else {
                        successors
                            .iter()
                            .map(|&next| {
                                let target = if contour.kind == ContourKind::Outside {
                                    parts[contours[next].owner].outside.unwrap_or(next)
                                } else {
                                    next
                                };
                                estimate_departure(contour, candidate, contours[target].bounds)
                            })
                            .fold(f64::INFINITY, f64::min)
                    };
                    let inner_jump = usize::from(previous_hole.is_some_and(|from| {
                        !part
                            .inner
                            .as_ref()
                            .unwrap()
                            .linked(from, contour.hole_index, start)
                    }));
                    choices.push(Choice {
                        parent,
                        contour: index,
                        start,
                        lower_bound: Score {
                            retracts: state.score.retracts,
                            inner_jumps: state.score.inner_jumps + inner_jump,
                            xy: state.score.xy
                                + exit.map_or(0.0, |exit| distance(exit, candidate.pierce))
                                + departure_estimate,
                        },
                        departure_estimate,
                        inner_jump,
                    });
                }
            }
            let router = last.map(|last| {
                let contour = &contours[last.contour];
                Router::new(
                    stock,
                    released[1..].iter().map(|&(piece, _)| piece).collect(),
                    released[0].0,
                    contour.departure(&contour.starts[last.start]),
                    waypoints,
                )
            });
            routes.push((router, released));
        }
        choices.sort_by(|a, b| a.lower_bound.compare(b.lower_bound));
        let mut next: Vec<State> = Vec::with_capacity(width);
        for choice in choices {
            if next.len() == width && choice.lower_bound.compare(next[width - 1].rank()).is_gt() {
                break;
            }
            let parent = &beam[choice.parent];
            let contour = &contours[choice.contour];
            let candidate = &contour.starts[choice.start];
            let (router, released) = &mut routes[choice.parent];
            if released.iter().any(|&(piece, ignore_clearance)| {
                candidate
                    .lead_in
                    .iter()
                    .chain(&candidate.lead_out)
                    .any(|lead| {
                        piece.blocks_cut(&lead.path, lead.bounds, ARC_TOLERANCE, ignore_clearance)
                    })
            }) {
                continue;
            }
            let mut done = parent.done.clone();
            done[choice.contour] = true;
            // The lower bound can also rule out a third variant of this cut set
            // before running the more expensive visibility search.
            if next
                .iter()
                .filter(|state| {
                    state.done == done && !choice.lower_bound.compare(state.rank()).is_lt()
                })
                .count()
                >= 2
            {
                continue;
            }
            let travel = router
                .as_mut()
                .map(|router| router.route(candidate.pierce, settings.resolved_high_retract()));
            // A graph order is an optional shortcut. If it needs a high
            // retract, let the unrestricted search try other orders and the
            // detailed router refine any crossings in the selected path.
            if guided
                && travel
                    .as_ref()
                    .is_some_and(|travel| matches!(travel.mode, TravelMode::HighRetract { .. }))
            {
                continue;
            }
            let mut score = parent.score;
            score.inner_jumps += choice.inner_jump;
            if let Some(travel) = &travel {
                score.add_traverse(travel);
            }
            let rank = Score {
                xy: score.xy + choice.departure_estimate,
                ..score
            };
            let mut same_set = next
                .iter()
                .enumerate()
                .filter(|(_, state)| state.done == done);
            let duplicate = same_set
                .clone()
                .find(|(_, state)| {
                    let last = state.step.as_ref().unwrap();
                    last.contour == choice.contour && last.start == choice.start
                })
                .map(|(index, _)| index);
            let replace = duplicate.or_else(|| same_set.nth(1).map(|(index, _)| index));
            if let Some(index) = replace {
                if !rank.compare(next[index].rank()).is_lt() {
                    continue;
                }
                next.remove(index);
            }
            let index = next.partition_point(|state| !state.rank().compare(rank).is_gt());
            if index < width {
                let active = (!parts[contour.owner].complete(&done)).then_some(contour.owner);
                next.insert(
                    index,
                    State {
                        done,
                        active,
                        step: Some(Rc::new(Step {
                            contour: choice.contour,
                            start: choice.start,
                            travel,
                            previous: parent.step.clone(),
                        })),
                        score,
                        departure_estimate: choice.departure_estimate,
                    },
                );
                next.truncate(width);
            }
        }
        if next.is_empty() {
            return Err(blocked_contour.unwrap_or(0));
        }
        beam = next;
    }
    Ok(beam.remove(0))
}
