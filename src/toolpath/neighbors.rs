use geo::{
    BoundingRect, Intersects, Line, Point,
    line_intersection::{LineIntersection, line_intersection},
};

use super::{Footprint, distance};

const SEARCH_LIMIT: usize = 4096;

struct Neighbor {
    part: usize,
    length: f64,
}

fn graph(footprints: &[&Footprint]) -> Vec<Vec<Neighbor>> {
    let centers: Vec<_> = footprints.iter().map(|part| part.bounds.center()).collect();
    let mut candidates = Vec::new();
    for (a, &from) in centers.iter().enumerate() {
        for (b, &to) in centers.iter().enumerate().skip(a + 1) {
            if from != to {
                candidates.push((a, b, distance(from, to), Line::new(from, to)));
            }
        }
    }
    candidates.sort_by(|a, b| a.2.total_cmp(&b.2));

    let mut result: Vec<Vec<Neighbor>> = (0..centers.len()).map(|_| Vec::new()).collect();
    let mut edges = Vec::new();
    for (a, b, length, line) in candidates {
        let bounds = line.bounding_rect();
        let crosses_part = footprints.iter().enumerate().any(|(i, part)| {
            i != a
                && i != b
                && bounds.intersects(&part.bounds)
                && (line.intersects(&Point::from(centers[i])) || line.intersects(&part.material))
        });
        if crosses_part {
            continue;
        }
        // Keep the shortest links first. Shared endpoints are legal only
        // when they represent the same part; overlaps are never added.
        let crosses_edge = edges
            .iter()
            .any(|&(c, d, edge)| match line_intersection(line, edge) {
                None => false,
                Some(LineIntersection::SinglePoint { intersection, .. }) => ![a, b]
                    .into_iter()
                    .any(|i| (i == c || i == d) && centers[i] == intersection),
                Some(LineIntersection::Collinear { .. }) => true,
            });
        if !crosses_edge {
            result[a].push(Neighbor { part: b, length });
            result[b].push(Neighbor { part: a, length });
            edges.push((a, b, line));
        }
    }
    result
}

pub(super) struct Graph(Vec<Vec<Neighbor>>);

impl Graph {
    pub fn new<'a>(footprints: impl IntoIterator<Item = &'a Footprint>) -> Self {
        Self(graph(&footprints.into_iter().collect::<Vec<_>>()))
    }

    pub fn linked(&self, a: usize, b: usize) -> bool {
        self.0[a].iter().any(|neighbor| neighbor.part == b)
    }

    pub fn part_order(
        &self,
        prerequisites: &[&[usize]],
        first_part: Option<usize>,
    ) -> Option<Vec<usize>> {
        part_order(&self.0, prerequisites, first_part)
    }
}

fn part_order(
    graph: &[Vec<Neighbor>],
    prerequisites: &[&[usize]],
    first_part: Option<usize>,
) -> Option<Vec<usize>> {
    if graph.len() < 2 {
        return None;
    }
    if graph.iter().any(Vec::is_empty) || graph.iter().filter(|edges| edges.len() == 1).count() > 2
    {
        return None;
    }
    let mut search = Search {
        graph,
        prerequisites,
        path: Vec::with_capacity(graph.len()),
        visited: vec![false; graph.len()],
        best: None,
        best_length: f64::INFINITY,
        remaining: SEARCH_LIMIT,
    };
    let mut starts: Vec<_> = (0..graph.len())
        .filter(|&i| prerequisites[i].is_empty() && first_part.is_none_or(|first| first == i))
        .collect();
    starts.sort_by_key(|&i| graph[i].len());
    for start in starts {
        search.extend(start, 0.0);
    }
    search.best
}

struct Search<'a> {
    graph: &'a [Vec<Neighbor>],
    prerequisites: &'a [&'a [usize]],
    path: Vec<usize>,
    visited: Vec<bool>,
    best: Option<Vec<usize>>,
    best_length: f64,
    remaining: usize,
}

impl Search<'_> {
    fn extend(&mut self, part: usize, length: f64) {
        if self.remaining == 0 || length >= self.best_length {
            return;
        }
        self.remaining -= 1;
        self.visited[part] = true;
        self.path.push(part);
        if self.path.len() == self.graph.len() {
            self.best = Some(self.path.clone());
            self.best_length = length;
        } else {
            let mut candidates: Vec<_> = self.graph[part]
                .iter()
                .filter(|neighbor| {
                    !self.visited[neighbor.part]
                        && self.prerequisites[neighbor.part]
                            .iter()
                            .all(|&i| self.visited[i])
                })
                .map(|neighbor| {
                    let onward = self.graph[neighbor.part]
                        .iter()
                        .filter(|edge| !self.visited[edge.part])
                        .count();
                    (onward, neighbor)
                })
                .collect();
            // Try endpoints while they're still reachable and let the bounded
            // backtracking search compare complete routes by center distance.
            candidates.sort_by(|a, b| {
                a.0.cmp(&b.0)
                    .then_with(|| a.1.length.total_cmp(&b.1.length))
            });
            for (_, neighbor) in candidates {
                self.extend(neighbor.part, length + neighbor.length);
            }
        }
        self.path.pop();
        self.visited[part] = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::{rectangle, xy};

    fn parts(centers: &[(f64, f64)]) -> Vec<Footprint> {
        centers
            .iter()
            .map(|&(x, y)| {
                let material = rectangle(xy(x - 1.0, y - 1.0), xy(x + 1.0, y + 1.0));
                Footprint {
                    bounds: material.bounding_rect().unwrap(),
                    material,
                }
            })
            .collect()
    }

    #[test]
    fn rejects_links_through_other_parts_and_crossing_links() {
        let row = Graph::new(&parts(&[(0.0, 0.0), (10.0, 0.0), (20.0, 0.0)])).0;
        assert_eq!(row[0].iter().map(|edge| edge.part).collect::<Vec<_>>(), [1]);
        let square = Graph::new(&parts(&[
            (0.0, 0.0),
            (10.0, 10.0),
            (0.0, 10.0),
            (10.0, 0.0),
        ]))
        .0;
        assert!(square[0].iter().any(|edge| edge.part == 1));
        assert!(!square[2].iter().any(|edge| edge.part == 3));
    }

    #[test]
    fn finds_one_short_path_through_a_scrambled_grid() {
        let footprints = parts(&[
            (20.0, 0.0),
            (0.0, 10.0),
            (30.0, 10.0),
            (10.0, 0.0),
            (30.0, 0.0),
            (0.0, 0.0),
            (20.0, 10.0),
            (10.0, 10.0),
        ]);
        let prerequisites: [&[usize]; 8] = [&[]; 8];
        let graph = Graph::new(&footprints);
        let order = graph.part_order(&prerequisites, Some(5)).unwrap();
        assert_eq!(order[0], 5);
        let mut visited = order.clone();
        visited.sort_unstable();
        assert_eq!(visited, (0..8).collect::<Vec<_>>());
        assert!(order.windows(2).all(|pair| {
            distance(
                footprints[pair[0]].bounds.center(),
                footprints[pair[1]].bounds.center(),
            ) == 10.0
        }));
        assert_eq!(graph.part_order(&prerequisites, Some(5)).unwrap(), order);
    }

    #[test]
    fn respects_prerequisites_and_declines_impossible_graph_orders() {
        let footprints = parts(&[(0.0, 0.0), (10.0, 0.0), (20.0, 0.0)]);
        assert_eq!(
            Graph::new(&footprints)
                .part_order(&[&[1], &[], &[]], None)
                .unwrap(),
            [2, 1, 0]
        );
        assert!(
            Graph::new(&footprints)
                .part_order(&[&[1], &[], &[1]], None)
                .is_none()
        );
    }
}
