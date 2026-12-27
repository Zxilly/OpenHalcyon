use crate::Kind;
use crate::Position;
use crate::Room;
use crate::ecs::rules::Layout;
use halcyon_data::GameData;
use halcyon_data::{NativeMaps, NavMesh, RouteSearch};
use serde::Serialize;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};

const PROJECT_RADIUS: f32 = 8.;
const REPLAN_DISTANCE: f32 = 1.25;
const VIS_GRID_CELL: f32 = 4.0;
const VIS_SNAP_RADIUS: f32 = 0.35;
const VIS_BRUSH_EXIT_MARGIN: f32 = 0.85;
type Triangle = [[f32; 2]; 3];

struct Brush {
    bounds: [f32; 4],
    triangles: Box<[Triangle]>,
}

impl Brush {
    fn new(points: &[[f32; 2]]) -> Self {
        let bounds = points.iter().fold(
            [
                f32::INFINITY,
                f32::INFINITY,
                f32::NEG_INFINITY,
                f32::NEG_INFINITY,
            ],
            |[low_x, low_y, high_x, high_y], &[x, y]| {
                [low_x.min(x), low_y.min(y), high_x.max(x), high_y.max(y)]
            },
        );
        Self {
            bounds,
            triangles: triangles(points).collect(),
        }
    }

    fn contains(&self, p: Position) -> bool {
        let [low_x, low_y, high_x, high_y] = self.bounds;
        (low_x..=high_x).contains(&p.x)
            && (low_y..=high_y).contains(&p.y)
            && contains(&self.triangles, p)
    }

    fn distance_to_point(&self, p: [f32; 2]) -> f32 {
        let pos = Position { x: p[0], y: p[1] };
        if self.contains(pos) {
            return 0.0;
        }
        let mut best_sq = f32::INFINITY;
        for tri in &self.triangles {
            for i in 0..3 {
                let a = tri[i];
                let b = tri[(i + 1) % 3];
                let cand = closest_point_on_segment(p, a, b);
                let d_sq = (p[0] - cand[0]).powi(2) + (p[1] - cand[1]).powi(2);
                best_sq = best_sq.min(d_sq);
            }
        }
        best_sq.sqrt()
    }
}

struct VisPoly {
    bounds: [f32; 4],
    vertices: Vec<[f32; 2]>,
}

struct VisEdge {
    a: [f32; 2],
    b: [f32; 2],
    bounds: [f32; 4],
}

/// Spatial-indexed 2D terrain visibility occlusion built from a map's parsed `vismesh`.
pub(crate) struct VisOcclusion {
    bounds: [f32; 4],
    polygons: Vec<VisPoly>,
    edges: Vec<VisEdge>,
    poly_grid: BTreeMap<(i32, i32), Vec<usize>>,
    edge_grid: BTreeMap<(i32, i32), Vec<usize>>,
}

fn closest_point_on_segment(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> [f32; 2] {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let len_sq = dx * dx + dy * dy;
    if len_sq > 1e-12 {
        let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len_sq).clamp(0.0, 1.0);
        [a[0] + t * dx, a[1] + t * dy]
    } else {
        a
    }
}

fn poly_bounds(verts: &[[f32; 2]]) -> [f32; 4] {
    verts.iter().fold(
        [
            f32::INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
        ],
        |[min_x, min_y, max_x, max_y], &[x, y]| {
            [min_x.min(x), min_y.min(y), max_x.max(x), max_y.max(y)]
        },
    )
}

fn point_in_convex_or_ccw_poly(verts: &[[f32; 2]], bounds: [f32; 4], p: [f32; 2]) -> bool {
    const EDGE_TOL: f32 = 1e-4;
    if p[0] < bounds[0] - EDGE_TOL
        || p[0] > bounds[2] + EDGE_TOL
        || p[1] < bounds[1] - EDGE_TOL
        || p[1] > bounds[3] + EDGE_TOL
        || verts.len() < 3
    {
        return false;
    }
    let mut pos = false;
    let mut neg = false;
    let n = verts.len();
    for i in 0..n {
        let a = verts[i];
        let b = verts[(i + 1) % n];
        let c = (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
        pos |= c > EDGE_TOL;
        neg |= c < -EDGE_TOL;
    }
    !(pos && neg)
}

fn segment_intersection_t(a: [f32; 2], b: [f32; 2], c: [f32; 2], d: [f32; 2]) -> Option<f32> {
    let x1 = f64::from(a[0]);
    let y1 = f64::from(a[1]);
    let x2 = f64::from(b[0]);
    let y2 = f64::from(b[1]);
    let x3 = f64::from(c[0]);
    let y3 = f64::from(c[1]);
    let x4 = f64::from(d[0]);
    let y4 = f64::from(d[1]);
    let den = (x1 - x2) * (y3 - y4) - (y1 - y2) * (x3 - x4);
    if den.abs() <= 1e-12 {
        return None;
    }
    let t = ((x1 - x3) * (y3 - y4) - (y1 - y3) * (x3 - x4)) / den;
    let u = -((x1 - x2) * (y1 - y3) - (y1 - y2) * (x1 - x3)) / den;
    (t > 1e-5 && t < 1.0 - 1e-5 && (-1e-5..=1.0 + 1e-5).contains(&u)).then_some(t as f32)
}

impl VisOcclusion {
    fn from_maps(maps: &NativeMaps, level: &halcyon_data::LevelLayout) -> Option<Self> {
        let vis_path = level.vismesh.as_deref()?;
        let bounds = maps.vismesh_bounds(vis_path).ok().flatten()?;
        let raw_polys = maps.vismesh_polygons(vis_path).ok().flatten()?;
        let raw_edges = maps.vismesh_blocking_edges(vis_path).ok().flatten()?;
        Some(Self::from_raw(bounds, raw_polys, raw_edges))
    }

    fn from_raw(
        bounds: [f32; 4],
        raw_polys: Vec<Vec<[f32; 2]>>,
        raw_edges: &[[[f32; 2]; 2]],
    ) -> Self {
        let cell_of = |p: [f32; 2]| -> (i32, i32) {
            (
                (p[0] / VIS_GRID_CELL).floor() as i32,
                (p[1] / VIS_GRID_CELL).floor() as i32,
            )
        };
        let mut polygons = Vec::with_capacity(raw_polys.len());
        let mut poly_grid: BTreeMap<(i32, i32), Vec<usize>> = BTreeMap::new();
        for vertices in raw_polys {
            if vertices.len() < 3 {
                continue;
            }
            let b = poly_bounds(&vertices);
            let idx = polygons.len();
            polygons.push(VisPoly {
                bounds: b,
                vertices,
            });
            let lo = cell_of([b[0], b[1]]);
            let hi = cell_of([b[2], b[3]]);
            for cx in lo.0..=hi.0 {
                for cy in lo.1..=hi.1 {
                    poly_grid.entry((cx, cy)).or_default().push(idx);
                }
            }
        }
        let mut edges = Vec::with_capacity(raw_edges.len());
        let mut edge_grid: BTreeMap<(i32, i32), Vec<usize>> = BTreeMap::new();
        for &[a, b] in raw_edges {
            let eb = [
                a[0].min(b[0]),
                a[1].min(b[1]),
                a[0].max(b[0]),
                a[1].max(b[1]),
            ];
            let idx = edges.len();
            edges.push(VisEdge { a, b, bounds: eb });
            let lo = cell_of([eb[0], eb[1]]);
            let hi = cell_of([eb[2], eb[3]]);
            for cx in lo.0..=hi.0 {
                for cy in lo.1..=hi.1 {
                    edge_grid.entry((cx, cy)).or_default().push(idx);
                }
            }
        }
        Self {
            bounds,
            polygons,
            edges,
            poly_grid,
            edge_grid,
        }
    }

    fn cell_of(p: [f32; 2]) -> (i32, i32) {
        (
            (p[0] / VIS_GRID_CELL).floor() as i32,
            (p[1] / VIS_GRID_CELL).floor() as i32,
        )
    }

    fn contains(&self, p: [f32; 2]) -> bool {
        if !p[0].is_finite() || !p[1].is_finite() {
            return false;
        }
        if p[0] < self.bounds[0] - 1e-3
            || p[0] > self.bounds[2] + 1e-3
            || p[1] < self.bounds[1] - 1e-3
            || p[1] > self.bounds[3] + 1e-3
        {
            return false;
        }
        let cell = Self::cell_of(p);
        self.poly_grid.get(&cell).is_some_and(|indices| {
            indices.iter().any(|&idx| {
                point_in_convex_or_ccw_poly(
                    &self.polygons[idx].vertices,
                    self.polygons[idx].bounds,
                    p,
                )
            })
        })
    }

    fn nearest_point(&self, p: [f32; 2], radius: f32) -> Option<[f32; 2]> {
        if !p[0].is_finite() || !p[1].is_finite() || !radius.is_finite() || radius < 0.0 {
            return None;
        }
        let lo = Self::cell_of([p[0] - radius, p[1] - radius]);
        let hi = Self::cell_of([p[0] + radius, p[1] + radius]);
        let mut best: Option<(f32, [f32; 2])> = None;
        for cx in lo.0..=hi.0 {
            for cy in lo.1..=hi.1 {
                let Some(indices) = self.poly_grid.get(&(cx, cy)) else {
                    continue;
                };
                for &idx in indices {
                    let poly = &self.polygons[idx];
                    let aabb_dist = (poly.bounds[0] - p[0])
                        .max(p[0] - poly.bounds[2])
                        .max(poly.bounds[1] - p[1])
                        .max(p[1] - poly.bounds[3]);
                    if aabb_dist > best.map_or(radius, |(d, _)| d) + 1e-3 {
                        continue;
                    }
                    let cand = if point_in_convex_or_ccw_poly(&poly.vertices, poly.bounds, p) {
                        return Some(p);
                    } else {
                        let n = poly.vertices.len();
                        let mut poly_best = p;
                        let mut poly_best_sq = f32::INFINITY;
                        for i in 0..n {
                            let c = closest_point_on_segment(
                                p,
                                poly.vertices[i],
                                poly.vertices[(i + 1) % n],
                            );
                            let d_sq = (p[0] - c[0]).powi(2) + (p[1] - c[1]).powi(2);
                            if d_sq < poly_best_sq {
                                poly_best_sq = d_sq;
                                poly_best = c;
                            }
                        }
                        poly_best
                    };
                    let dist = (p[0] - cand[0]).hypot(p[1] - cand[1]);
                    if dist <= radius && best.is_none_or(|(d, _)| dist < d) {
                        best = Some((dist, cand));
                    }
                }
            }
        }
        best.map(|(_, pt)| pt)
    }

    fn snap_point(&self, p: [f32; 2]) -> Option<[f32; 2]> {
        if self.contains(p) {
            Some(p)
        } else {
            self.nearest_point(p, VIS_SNAP_RADIUS)
        }
    }

    fn collect_edge_hits(&self, start: [f32; 2], end: [f32; 2]) -> Vec<(f32, [f32; 2])> {
        let seg_bounds = [
            start[0].min(end[0]) - 1e-4,
            start[1].min(end[1]) - 1e-4,
            start[0].max(end[0]) + 1e-4,
            start[1].max(end[1]) + 1e-4,
        ];
        let lo = Self::cell_of([seg_bounds[0], seg_bounds[1]]);
        let hi = Self::cell_of([seg_bounds[2], seg_bounds[3]]);
        let mut seen = Vec::new();
        let mut hits = Vec::new();
        for cx in lo.0..=hi.0 {
            for cy in lo.1..=hi.1 {
                let Some(edge_indices) = self.edge_grid.get(&(cx, cy)) else {
                    continue;
                };
                for &ei in edge_indices {
                    let edge = &self.edges[ei];
                    if edge.bounds[2] < seg_bounds[0]
                        || edge.bounds[0] > seg_bounds[2]
                        || edge.bounds[3] < seg_bounds[1]
                        || edge.bounds[1] > seg_bounds[3]
                    {
                        continue;
                    }
                    if seen.contains(&ei) {
                        continue;
                    }
                    seen.push(ei);
                    if let Some(t) = segment_intersection_t(start, end, edge.a, edge.b) {
                        let hit = [
                            start[0] + (end[0] - start[0]) * t,
                            start[1] + (end[1] - start[1]) * t,
                        ];
                        hits.push((t, hit));
                    }
                }
            }
        }
        hits.sort_by(|(a, _), (b, _)| a.total_cmp(b));
        hits
    }

    fn segment_clear(&self, start: [f32; 2], end: [f32; 2]) -> bool {
        if ![start[0], start[1], end[0], end[1]]
            .into_iter()
            .all(f32::is_finite)
        {
            return false;
        }
        let Some(s) = self.snap_point(start) else {
            return false;
        };
        let Some(e) = self.snap_point(end) else {
            return false;
        };
        if (s[0] - e[0]).hypot(s[1] - e[1]) <= 1e-4 {
            return true;
        }
        self.collect_edge_hits(s, e).is_empty() && {
            let mid = [(s[0] + e[0]) * 0.5, (s[1] + e[1]) * 0.5];
            self.contains(mid) || self.nearest_point(mid, 0.25).is_some()
        }
    }
}

#[derive(Default, Serialize)]
struct Route {
    goal: Option<Position>,
    steps: VecDeque<Position>,
    retry_at: u64,
    expected: Option<Position>,
}

pub(crate) struct NativeNavigation {
    walk: Arc<NavMesh>,
    lane_height: Option<Arc<NavMesh>>,
    polyanya: Option<Arc<halcyon_data::polyanya::Mesh>>,
    vis: Option<VisOcclusion>,
    search: RouteSearch,
    routes: [Route; 10],
    unit_routes: BTreeMap<u32, Route>,
    brushes: Vec<Brush>,
    fountains: [Vec<Triangle>; 2],
    shops: [Option<Position>; 2],
}

fn point([x, _, z]: [f32; 3]) -> Position {
    Position { x, y: z }
}

fn horizontal(p: Position) -> [f32; 2] {
    [p.x, p.y]
}

fn triangles(points: &[[f32; 2]]) -> impl Iterator<Item = [[f32; 2]; 3]> + '_ {
    points.as_chunks::<3>().0.iter().copied()
}

fn contains(area: &[[[f32; 2]; 3]], p: Position) -> bool {
    area.iter().any(|t| {
        let cross =
            |a: [f32; 2], b: [f32; 2]| (b[0] - a[0]) * (p.y - a[1]) - (b[1] - a[1]) * (p.x - a[0]);
        let [a, b, c] = *t;
        if ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])).abs() <= f32::EPSILON {
            return false;
        }
        let sides = [cross(a, b), cross(b, c), cross(c, a)];
        sides.iter().all(|s| *s >= 0.) || sides.iter().all(|s| *s <= 0.)
    })
}

impl NativeNavigation {
    fn build(
        walk: Arc<NavMesh>,
        lane_height: Option<Arc<NavMesh>>,
        maps: &NativeMaps,
        level: &halcyon_data::LevelLayout,
        aral: bool,
    ) -> Self {
        let polyanya = walk.polyanya().ok().cloned();
        let vis = VisOcclusion::from_maps(maps, level);
        Self {
            walk,
            lane_height,
            polyanya,
            vis,
            search: RouteSearch::default(),
            routes: std::array::from_fn(|_| Route::default()),
            unit_routes: BTreeMap::new(),
            brushes: level
                .brushes
                .iter()
                .map(|b| Brush::new(&b.polygon_xz))
                .collect(),
            fountains: std::array::from_fn(|team| {
                level
                    .spawn_stages
                    .iter()
                    .filter(|area| area.team == Some(team as u8 + 1))
                    .flat_map(|area| triangles(&area.polygon_xz))
                    .collect()
            }),
            shops: std::array::from_fn(|team| {
                let (names, placements) = if aral {
                    (["ShopHome", "ShopAway"], &level.turrets_and_structures)
                } else {
                    (["LBaseShop", "RBaseShop"], &level.static_entities)
                };
                placements
                    .iter()
                    .find(|p| p.name == names[team])
                    .map(|p| point(p.pos))
            }),
        }
    }

    pub(crate) fn digest(&self, hash: &mut impl std::io::Write) {
        serde_json::to_writer(&mut *hash, &self.routes).expect("finite native navigation");
        serde_json::to_writer(hash, &self.unit_routes).expect("finite unit navigation");
    }

    pub(crate) fn in_brush(&self, p: Position) -> bool {
        self.brushes.iter().any(|area| area.contains(p))
    }

    pub(crate) fn can_see(&self, viewer: Position, target: Position) -> bool {
        let viewer_brush = self.brushes.iter().position(|area| area.contains(viewer));
        let target_brush = self.brushes.iter().position(|area| area.contains(target));
        if let Some(tb) = target_brush
            && viewer_brush != Some(tb)
        {
            return false;
        }
        let Some(vis) = self.vis.as_ref() else {
            return true;
        };
        if let Some(tb) = target_brush {
            // Both viewer and target occupy brush `tb`: clear unless a non-brush terrain wall
            // crosses the sightline inside/across the brush.
            let hits = vis.collect_edge_hits(horizontal(viewer), horizontal(target));
            return !hits
                .iter()
                .any(|(_, hit)| self.brushes[tb].distance_to_point(*hit) > VIS_BRUSH_EXIT_MARGIN);
        }
        if let Some(vb) = viewer_brush {
            // Viewer is inside brush `vb` looking out to non-brush `target`: `vismesh` excludes
            // brush cutouts, so allow exiting `vb`'s perimeter while blocking distant walls or
            // thin cliffs hugging the brush boundary.
            let Some(end) = vis.snap_point(horizontal(target)) else {
                return false;
            };
            if viewer.dist(Position {
                x: end[0],
                y: end[1],
            }) <= 1e-4
            {
                return true;
            }
            let hits = vis.collect_edge_hits(horizontal(viewer), end);
            if hits.is_empty() {
                let mid = [(viewer.x + end[0]) * 0.5, (viewer.y + end[1]) * 0.5];
                return vis.contains(mid)
                    || self.brushes[vb].contains(Position {
                        x: mid[0],
                        y: mid[1],
                    });
            }
            if hits
                .iter()
                .any(|(_, hit)| self.brushes[vb].distance_to_point(*hit) > VIS_BRUSH_EXIT_MARGIN)
            {
                return false;
            }
            let &(t_last, hit_last) = hits.last().expect("non-empty vismesh hits");
            let seg_len = viewer
                .dist(Position {
                    x: end[0],
                    y: end[1],
                })
                .max(1e-4);
            let step_back = (0.15 / seg_len).min(0.02);
            let pre_t = if hits.len() >= 2 {
                let prev_t = hits[hits.len() - 2].0;
                (t_last - step_back).max((prev_t + t_last) * 0.5)
            } else {
                (t_last - step_back).max(t_last * 0.5)
            };
            let pre = [
                viewer.x + (end[0] - viewer.x) * pre_t,
                viewer.y + (end[1] - viewer.y) * pre_t,
            ];
            let pre_ok = self.brushes[vb].contains(Position {
                x: pre[0],
                y: pre[1],
            }) || vis.contains(pre)
                || self.walk.height_at(pre[0], pre[1]).is_some();
            if !pre_ok {
                return false;
            }
            let mid_after = [(hit_last[0] + end[0]) * 0.5, (hit_last[1] + end[1]) * 0.5];
            return vis.contains(mid_after)
                || vis.nearest_point(mid_after, VIS_SNAP_RADIUS).is_some();
        }
        vis.segment_clear(horizontal(viewer), horizontal(target))
    }

    pub(crate) fn at_fountain(&self, team: u8, pos: Position) -> bool {
        self.in_spawn_stage(team, pos)
    }

    pub(crate) fn in_spawn_stage(&self, team: u8, pos: Position) -> bool {
        self.fountains
            .get(usize::from(team))
            .is_some_and(|area| contains(area, pos))
    }

    pub(crate) fn at_shop(&self, team: u8, pos: Position) -> bool {
        self.at_fountain(team, pos)
            || self.shops[usize::from(team)].is_some_and(|p| pos.dist(p) <= 3.)
    }

    pub(crate) fn can_project(&self, destination: Position) -> bool {
        self.project(destination).is_some()
    }

    pub(crate) fn project(&self, destination: Position) -> Option<Position> {
        self.walk
            .nearest_ground(horizontal(destination), PROJECT_RADIUS)
            .map(point)
    }

    pub(crate) fn has_ground(&self, p: Position) -> bool {
        self.walk.height_at(p.x, p.y).is_some()
    }

    /// Height of an object placed on the walk mesh. Project only for the
    /// sample, since the original impact can be inside a structure.
    pub(crate) fn placement_height(&self, p: Position) -> Option<f32> {
        self.walk.height_at(p.x, p.y).or_else(|| {
            self.walk
                .nearest_ground(horizontal(p), PROJECT_RADIUS)
                .map(|[_, height, _]| height)
        })
    }

    pub(crate) fn height_at(&self, p: Position) -> Option<f32> {
        // On A001 the lane triangles also differ on slopes remote from
        // the pads (#15496 and #15615). Keep the original mesh for movement
        // and for positions in the spawn areas missing from the lane mesh.
        //
        // 2becf48d actor 1502, stops #48866 and #52025. ARM64
        // libGameKindred.so sub_DF05B4 projects before sub_DF44A4
        // walks the detail triangles. Replaying sub_DFA8A0's f32 dot
        // products at the transmitted X/Z gives the following Y words:
        // row     lane tile/poly/tri    lane       with pads  capture
        // 48866   (5,8)/0/1             3e2462c0   3e2039fa   3e1e51ac
        // 52025   (5,10)/2/2            3ed7dc58   3ecd6616   3ed556a3
        // The f64 path below yields 3ed7dc59 on the second point.
        // Both interpolations match the same 1735 of 1802 hero stops
        // across seven ARAL captures. The server's sample position
        // and polygon selection at these two stops remain unknown.
        self.lane_height
            .as_ref()
            .and_then(|mesh| mesh.height_at(p.x, p.y))
            .or_else(|| self.walk.height_at(p.x, p.y))
    }

    pub(crate) fn project_within(&self, p: Position, radius: f32) -> Option<Position> {
        self.walk.nearest_ground(horizontal(p), radius).map(point)
    }

    pub(crate) fn ground_segment(&self, start: Position, end: Position) -> bool {
        self.walk.ground_segment(horizontal(start), horizontal(end))
    }

    pub(crate) fn route_waypoints(&self, from: Position, to: Position) -> Option<Vec<Position>> {
        if self.ground_segment(from, to) {
            return Some(vec![to]);
        }
        let steps = self
            .polyanya
            .as_deref()
            .and_then(|poly| {
                halcyon_data::navmesh_polyanya::polyanya_route(
                    &self.walk,
                    poly,
                    horizontal(from),
                    horizontal(to),
                    PROJECT_RADIUS,
                )
            })
            .or_else(|| {
                let mut local_search = RouteSearch::default();
                self.walk.route_with_graph(
                    horizontal(from),
                    horizontal(to),
                    PROJECT_RADIUS,
                    &mut local_search,
                )
            })?;
        Some(steps.into_iter().map(|[x, y]| Position { x, y }).collect())
    }

    pub(crate) fn can_route(&self, from: Position, to: Position) -> bool {
        if self.ground_segment(from, to) {
            return true;
        }
        self.route_waypoints(from, to)
            .is_some_and(|steps| !steps.is_empty())
    }

    pub(crate) fn forget_route(&mut self, actor: u32) {
        if let Some(route) = self.routes.get_mut(actor.saturating_sub(1) as usize) {
            route.goal = None;
            route.steps.clear();
            route.retry_at = 0;
            route.expected = None;
        }
        self.unit_routes.remove(&actor);
    }

    pub(crate) fn moved(&mut self, actor: u32, position: Position) {
        if let Some(route) = self.routes.get_mut(actor.saturating_sub(1) as usize) {
            route.expected = Some(position);
        } else if let Some(route) = self.unit_routes.get_mut(&actor) {
            route.expected = Some(position);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn advance_cached_route(
        walk: &NavMesh,
        polyanya: Option<&halcyon_data::polyanya::Mesh>,
        search: &mut RouteSearch,
        cache: &mut Route,
        pos: Position,
        tick: u64,
        goal: Position,
        budget: &mut u8,
        exact_goal: bool,
    ) -> Option<Position> {
        if cache.expected.is_some_and(|expected| expected != pos) {
            cache.steps.clear();
            cache.goal = None;
        }
        cache.expected = Some(pos);
        let changed = cache.goal.is_none_or(|old| {
            if exact_goal {
                old != goal
            } else {
                old.dist(goal) > REPLAN_DISTANCE
            }
        });
        if changed || (cache.steps.is_empty() && cache.goal != Some(goal) && tick >= cache.retry_at)
        {
            if walk.ground_segment(horizontal(pos), horizontal(goal)) {
                cache.goal = Some(goal);
                cache.steps.clear();
                cache.steps.push_back(goal);
                return Some(goal);
            }
            if *budget == 0 {
                return cache.steps.front().copied();
            }
            *budget -= 1;
            cache.goal = Some(goal);
            cache.retry_at = tick + 10;
            cache.steps = polyanya
                .and_then(|poly| {
                    halcyon_data::navmesh_polyanya::polyanya_route(
                        walk,
                        poly,
                        horizontal(pos),
                        horizontal(goal),
                        PROJECT_RADIUS,
                    )
                })
                .or_else(|| {
                    walk.route_with_graph(horizontal(pos), horizontal(goal), PROJECT_RADIUS, search)
                })
                .into_iter()
                .flatten()
                .map(|[x, y]| Position { x, y })
                .collect();
        }
        while let Some(&front) = cache.steps.front() {
            if front == pos || pos.dist(front) <= 1e-4 {
                cache.steps.pop_front();
            } else if let Some(&second) = cache.steps.get(1)
                && pos.dist(front) <= 0.45
                && walk.ground_segment(horizontal(pos), horizontal(second))
            {
                cache.steps.pop_front();
            } else {
                break;
            }
        }
        cache.steps.front().copied()
    }

    pub(crate) fn next(
        &mut self,
        id: u32,
        pos: Position,
        tick: u64,
        goal: Position,
        budget: &mut u8,
        exact_goal: bool,
    ) -> Option<Position> {
        let cache = self.routes.get_mut(id.checked_sub(1)? as usize)?;
        Self::advance_cached_route(
            &self.walk,
            self.polyanya.as_deref(),
            &mut self.search,
            cache,
            pos,
            tick,
            goal,
            budget,
            exact_goal,
        )
    }

    pub(crate) fn next_unit(
        &mut self,
        id: u32,
        pos: Position,
        tick: u64,
        goal: Position,
        budget: &mut u8,
    ) -> Option<Position> {
        if self.walk.ground_segment(horizontal(pos), horizontal(goal)) {
            self.unit_routes.remove(&id);
            return Some(goal);
        }
        let cache = self.unit_routes.entry(id).or_default();
        Self::advance_cached_route(
            &self.walk,
            self.polyanya.as_deref(),
            &mut self.search,
            cache,
            pos,
            tick,
            goal,
            budget,
            false,
        )
    }
}

pub(crate) struct DashLanding {
    pub minimum: f32,
    pub edge_snap: f32,
    pub corner_snap: f32,
}

impl Room<'_> {
    /// Heights for 0403 and its 0410 when a dash ends outside the lane.
    /// ARAL 02 #17615 and 04 #98953 use the adjacent lane surface even
    /// where the walk mesh with spawn pads has a different elevation.
    /// None of the 323 captured 0403s or 207 captured 0410s is flat, so a dash
    /// that ends farther out takes the height of the nearest lane surface.
    pub fn dash_height(&self, at: Position) -> Option<f32> {
        // The navigation mesh rejects an infinite search radius.
        const FALLBACK_DISTANCE: f32 = 32.;
        self.dash_landing_height(at).or_else(|| {
            self.native_navigation
                .as_ref()?
                .lane_height
                .as_ref()?
                .nearest_ground(horizontal(at), FALLBACK_DISTANCE)
                .map(|p| p[1])
        })
    }

    /// Height of a surface a dash can land on: the lane, its edge or a spawn
    /// pad. `None` marks a point off the map, which targeting rules rely on.
    pub(crate) fn dash_landing_height(&self, at: Position) -> Option<f32> {
        const EDGE_DISTANCE: f32 = 2.;
        self.native_navigation
            .as_ref()
            .and_then(|nav| nav.lane_height.as_ref())
            .and_then(|lane| {
                lane.height_at(at.x, at.y).or_else(|| {
                    lane.nearest_ground(horizontal(at), EDGE_DISTANCE)
                        .map(|p| p[1])
                })
            })
            .or_else(|| self.ground_height(at))
    }

    /// Short forced displacements may stop on a neighboring lane triangle.
    /// Normal navigation has additional geometry at the spawn platforms.
    pub(crate) fn project_lane_endpoint(&self, goal: Position, radius: f32) -> Option<Position> {
        let lane = self.native_navigation.as_ref()?.lane_height.as_ref()?;
        if lane.height_at(goal.x, goal.y).is_some() {
            Some(goal)
        } else {
            lane.nearest_ground(horizontal(goal), radius).map(point)
        }
    }

    /// Projectile-backed dashes keep their own edge and minimum travel rules.
    pub(crate) fn dash_goal(
        &self,
        origin: Position,
        aim: Position,
        range: f32,
        kind: crate::DashProjectile,
    ) -> Position {
        use crate::DashProjectile as Dash;
        // 08 #40912 snaps 0.454 across the lane edge, 02 #27715
        // snaps 0.091. Exact search radii are not on the wire.
        let edge_snap = match kind {
            Dash::RoseOffensive => 0.5,
            Dash::Rollout | Dash::AmaelClothesline => 0.1,
            _ => 0.,
        };
        // 02 #17614 and 04 #98952 retain short outward movements
        // of two and one units even with no ground at the requested tip.
        let minimum = match kind {
            // 8033dd36 #9810 and #35106 stop at 8 units, outside the mesh.
            Dash::AmaelForward | Dash::AmaelClothesline => 8.0_f32.min(range),
            Dash::InaraRush => 2.0_f32.min(range),
            Dash::Twister => 1.,
            _ => 0.,
        };
        self.directional_dash_goal(
            origin,
            aim,
            range,
            DashLanding {
                minimum,
                edge_snap,
                corner_snap: 0.,
            },
        )
    }

    /// ARAL uses the lane triangles for skill endpoints. Normal walking
    /// continues to use the mesh with spawn pads. A short directional
    /// tap still requests full range, even when the intervening ray
    /// leaves the lane (Rose Offensive, 08 #22258 and #34014).
    pub(crate) fn directional_dash_goal(
        &self,
        origin: Position,
        aim: Position,
        range: f32,
        landing: DashLanding,
    ) -> Position {
        let length = origin.dist(aim);
        if length <= 0.01 {
            return origin;
        }
        let ray = |distance: f32| Position {
            x: origin.x + (aim.x - origin.x) / length * distance,
            y: origin.y + (aim.y - origin.y) / length * distance,
        };
        let goal = ray(range);
        let Some(lane) = self
            .native_navigation
            .as_ref()
            .and_then(|nav| nav.lane_height.as_ref())
        else {
            return goal;
        };
        let grounded = |p: Position| lane.height_at(p.x, p.y).is_some();
        if grounded(goal) {
            return goal;
        }
        if landing.edge_snap > 0.
            && let Some(p) = lane.nearest_ground(horizontal(goal), landing.edge_snap)
        {
            return point(p);
        }
        let min_distance = landing.minimum;
        let mut hi = range;
        while hi > min_distance {
            let mut lo = (hi - 1.).max(min_distance);
            let p = ray(lo);
            if grounded(p) {
                for _ in 0..16 {
                    let middle = (lo + hi) * 0.5;
                    if grounded(ray(middle)) {
                        lo = middle;
                    } else {
                        hi = middle;
                    }
                }
                let clipped = ray(lo);
                if landing.corner_snap > 0.
                    && let Some(vertex) =
                        lane.ground_polygon_vertex(horizontal(clipped), landing.corner_snap)
                {
                    return point(vertex);
                }
                return clipped;
            }
            // 04 #76802 ends at 4.0, just beyond the last triangle.
            if lane.nearest_ground(horizontal(p), 0.05).is_some() {
                return p;
            }
            hi = lo;
        }
        ray(min_distance)
    }

    /// Install the configured geometry and placements for the selected native layout.
    pub fn install_map_data(&mut self, data: &GameData) -> Result<(), String> {
        if let Some(maps) = data.native_maps() {
            self.install_native_navigation(maps)?;
        }
        if matches!(self.layout, Layout::SoloMid { .. }) {
            self.install_native_camps(data)?;
        }
        if matches!(self.layout, Layout::HalcyonFold { .. }) {
            self.install_halcyon_fold_units(data);
        }
        if matches!(self.layout, Layout::Blitz { .. }) {
            self.install_blitz_units(data);
        }
        Ok(())
    }
    /// Install the operator-supplied map on a newly constructed native room.
    pub fn install_native_navigation(&mut self, maps: &NativeMaps) -> Result<(), String> {
        if self.tick != 0 {
            return Err("native map needs an unstarted simulation".into());
        }
        if self.native_navigation.is_some() {
            return Ok(());
        }
        let (level, is_aral) = match self.layout {
            Layout::Aral { .. } => (maps.aral(), true),
            Layout::HalcyonFold { .. } => (
                maps.halcyon_fold()
                    .or_else(|| maps.halcyon_fold_placements()),
                true,
            ),
            Layout::Blitz { .. } => {
                let level = match self.blitz_state().expect("Blitz layout").variant {
                    crate::map_blitz::BlitzVariant::Standard => maps.blitz_standard(),
                    crate::map_blitz::BlitzVariant::Revamp => maps.blitz(),
                };
                (level, true)
            }
            Layout::SoloMid { .. } => (maps.solo(), false),
            Layout::Validation => {
                return Err("native map requires a native simulation layout".into());
            }
        };
        let level = level.ok_or("native level metadata missing")?;
        let walk = maps
            .mesh(&level.navmesh)
            .map_err(|e| e.to_string())?
            .ok_or("native walk mesh missing")?;
        const ARAL_LANE: &str = "build://Environment/A001/navMesh_aramWOSpawn.navmesh";
        let lane_height = if matches!(self.layout, Layout::Aral { .. }) {
            maps.mesh(ARAL_LANE).map_err(|e| e.to_string())?
        } else {
            None
        };
        let mut replacements = Vec::new();
        if is_aral {
            let mut pads = [[Position::default(); 3]; 2];
            for (team, list) in pads.iter_mut().enumerate() {
                for (ordinal, pad) in list.iter_mut().enumerate() {
                    let name = format!(
                        "Spawn_Team{}_Player{}",
                        if team == 0 { "A" } else { "B" },
                        ordinal + 1
                    );
                    let p = level
                        .spawn_points
                        .iter()
                        .find(|p| p.name == name && p.team == Some(team as u8 + 1))
                        .ok_or("ARAL hero pad missing")?;
                    *pad = point(p.pos);
                    if walk.height_at(pad.x, pad.y).is_none() {
                        return Err("ARAL hero pad outside walk mesh".into());
                    }
                }
            }
            let mut ordinal = [0; 2];
            let mut starts = [Position::default(); 6];
            for e in self.entities.iter().take(6) {
                let team = usize::from(e.team);
                starts[(e.id - 1) as usize] = pads[team][ordinal[team]];
                ordinal[team] += 1;
            }
            let names = [
                (1, "VainCrystal"),
                (3, "VainTurret"),
                (4, "VainTurret"),
                (5, "BaseTurret"),
                (6, "InnerTurret"),
                (7, "OuterTurret"),
            ];
            for e in &self.entities {
                let Some(slot) = self
                    .aral_structure_slot(e.id)
                    .or_else(|| self.halcyon_fold_structure_slot(e.id))
                    .or_else(|| self.blitz_structure_slot(e.id))
                else {
                    continue;
                };
                let (_, base) = names
                    .iter()
                    .find(|(i, _)| *i == slot % 8)
                    .ok_or("ARAL structure slot missing")?;
                let side = if e.team == 0 { "Home" } else { "Away" };
                let suffix = match slot % 8 {
                    3 => "1",
                    4 => "2",
                    _ => "",
                };
                let name = format!("{base}{side}{suffix}");
                let p = level
                    .turrets_and_structures
                    .iter()
                    .find(|p| p.name == name)
                    .ok_or("ARAL structure placement missing")?;
                replacements.push((e.id, point(p.pos)));
            }
            match &mut self.layout {
                Layout::Aral { hero_starts, .. }
                | Layout::HalcyonFold { hero_starts }
                | Layout::Blitz { hero_starts, .. } => {
                    *hero_starts = starts;
                }
                _ => {}
            }
            for idx in 0..6 {
                let (id, team, kind) = {
                    let e = &self.entities[idx];
                    (e.id, e.team, e.kind)
                };
                let home = self.state.layout.home(id, team, kind);
                self.entities.set_position(idx, home);
            }
        } else {
            // This asset contains only canonical turret/crystal positions. The live capture
            // remains the source for pads and the additional armories.
            for (idx, e) in self
                .entities
                .iter()
                .enumerate()
                .filter(|(_, e)| matches!(e.kind, Kind::Tower | Kind::Crystal))
            {
                let e_pos = self.entities.position(idx);
                if let Some(p) = level
                    .turrets_and_structures
                    .iter()
                    .find(|p| point(p.pos).dist(e_pos) < 0.1)
                {
                    replacements.push((e.id, point(p.pos)));
                }
            }
        }
        for (id, position) in replacements {
            let i = self.index(id).expect("known static entity");
            self.entities.set_position(i, position);
        }
        self.native_navigation = Some(Box::new(NativeNavigation::build(
            walk,
            lane_height,
            maps,
            level,
            is_aral,
        )));
        self.sync_expirations_and_map_visibility();
        Ok(())
    }

    pub(crate) fn in_item_shop_zone(&self, idx: usize) -> bool {
        let actor = &self.entities[idx];
        let pos = self.entities.position(idx);
        self.layout.at_base(actor.team, pos, true)
            || self
                .native_navigation
                .as_ref()
                .is_some_and(|map| map.at_shop(actor.team, pos))
            || self.at_jungle_shop(pos)
            || self
                .map_5v5
                .as_ref()
                .is_some_and(|map| map.at_river_shop(self.tick, pos))
    }

    pub(crate) fn at_item_shop(&self, idx: usize) -> bool {
        if matches!(self.layout, Layout::Aral { .. })
            && let Some(seat) = self.entities[idx]
                .id
                .checked_sub(1)
                .and_then(|s| usize::try_from(s).ok())
                .filter(|&s| s < 6)
            && self.aral_left_spawn[seat]
        {
            return false;
        }
        self.in_item_shop_zone(idx)
    }
}

#[cfg(test)]
impl NativeNavigation {
    pub(crate) fn first_brush_center(&self) -> Option<Position> {
        self.brushes.iter().find_map(|b| {
            let [a, p, c] = *b.triangles.first()?;
            Some(Position {
                x: (a[0] + p[0] + c[0]) / 3.0,
                y: (a[1] + p[1] + c[1]) / 3.0,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::Command;
    use crate::World;
    #[test]
    fn both_side_lanes_can_leave_the_tower_perimeter() {
        let data = GameData::builtin();
        // Observed F002 hero positions and speeds at two different tower edges.
        for (start, goal, speed) in [
            (
                Position {
                    x: -66.238396,
                    y: 22.67097,
                },
                Position {
                    x: -58.53056,
                    y: 27.734348,
                },
                4.0,
            ),
            (
                Position {
                    x: -52.49301,
                    y: -38.05774,
                },
                Position {
                    x: -45.06493,
                    y: -42.10127,
                },
                3.8,
            ),
        ] {
            let mut world = World::from_data(0, 10, data).unwrap();
            world.use_solo_mid_lane().unwrap();
            world
                .install_native_navigation(data.native_maps().unwrap())
                .unwrap();
            world.entities[0].stats.speed = speed;
            world.entities.set_position(0, start);
            world.entities.set_order(0, Command::MoveTo(goal));
            world.tick = 600;
            let mut previous = start;
            for _ in 0..100 {
                world.step();
                let current = world.entities.position(0);
                assert!(
                    world
                        .native_navigation
                        .as_ref()
                        .unwrap()
                        .has_ground(current)
                );
                assert!(previous.dist(current) <= speed / crate::TICK_HZ as f32 + 0.0001);
                previous = current;
                if current.dist(goal) < 0.1 {
                    break;
                }
            }
            assert!(
                previous.dist(goal) < 0.1,
                "stalled at {previous:?} toward {goal:?}"
            );
        }
    }

    #[test]
    fn bot_cannot_acquire_a_hidden_hero_until_its_team_can_see_inside_the_brush() {
        let data = GameData::builtin();
        let mut world = World::from_data(0, 6, data).unwrap();
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        world.install_map_data(data).unwrap();
        // Remove the starter ARAL VisionTotem so the bot evaluates brush-gated target acquisition
        // instead of detouring into the adjacent unwarded lane brush to deploy a Scout Cam.
        world.entities[0].aral_inventory = None;
        for idx in 2..world.entities.len() {
            world.entities.set_hp(idx, 0.);
        }
        let hidden = Position {
            x: -22.94,
            y: -5.37,
        };
        world.entities.set_position(0, Position { x: -22., y: 1. });
        world.entities.set_position(1, hidden);
        let team = world.entities[0].team;
        let attack = Command::Attack(world.entities[1].id);
        assert!(!world.visible_index(team, 1));
        assert_ne!(world.decide(0), attack);

        assert_eq!(world.entities[2].team, team);
        world.entities.set_position(2, hidden);
        let scout_max_hp = world.entities.max_hp(2);
        world.entities.set_hp(2, scout_max_hp);
        assert!(world.visible_index(team, 1));
        assert_eq!(world.decide(0), attack);
    }

    #[test]
    fn supplemental_native_hero_uses_connected_ground_in_both_modes() {
        let data = GameData::builtin();
        let maps = data.native_maps().unwrap();
        for aral in [false, true] {
            let mut world = World::from_data(0, if aral { 6 } else { 1 }, data).unwrap();
            if aral {
                world.use_six_human_roster().unwrap();
                world.use_aral_lane().unwrap();
            } else {
                world.use_solo_mid_lane().unwrap();
            }
            world.install_native_navigation(maps).unwrap();
            assert!(
                world
                    .native_navigation
                    .as_ref()
                    .unwrap()
                    .at_fountain(world.entities[0].team, world.entities.position(0))
            );
            let start = world.entities.position(0);
            // Move out of the home platform; direct movement crosses the edge of the mesh.
            let goal = if aral {
                Position { x: -70., y: 14. }
            } else {
                Position { x: -82., y: 6. }
            };
            world.command(1, Command::MoveTo(goal)).unwrap();
            for _ in 0..150 {
                world.step();
                let p = world.entities.position(0);
                assert!(
                    world
                        .native_navigation
                        .as_ref()
                        .unwrap()
                        .walk
                        .height_at(p.x, p.y)
                        .is_some(),
                    "{aral}: {p:?}"
                );
            }
            let end = world.entities.position(0);
            assert!(
                start.dist(end) > 4. && end.dist(goal) < 1.5,
                "{aral}: {start:?} {end:?}"
            );
        }
    }

    #[test]
    fn polyanya_and_dodgy_steering_navigate_f002_a001_f003_crowd_deterministically() {
        let data = GameData::builtin();
        let maps = data.native_maps().unwrap();

        let run_crowd = |aral: bool| {
            let mut world = World::from_data(7, 6, data).unwrap();
            if aral {
                world.use_six_human_roster().unwrap();
                world.use_aral_lane().unwrap();
            } else {
                world.use_solo_mid_lane().unwrap();
            }
            world.install_native_navigation(maps).unwrap();
            assert!(
                world
                    .native_navigation
                    .as_ref()
                    .and_then(|n| n.polyanya.as_ref())
                    .is_some()
            );

            let team0: Vec<usize> = world
                .entities
                .iter()
                .enumerate()
                .filter(|(_, e)| e.kind == Kind::Hero && e.team == 0)
                .map(|(i, _)| i)
                .take(3)
                .collect();
            for idx in 0..world.entities.len() {
                if world.entities[idx].kind == Kind::Hero && !team0.contains(&idx) {
                    world.entities.set_hp(idx, 0.0);
                }
            }
            let (starts, goal) = if aral {
                (
                    [
                        Position { x: -64.0, y: 0.0 },
                        Position { x: -64.4, y: 0.25 },
                        Position { x: -64.4, y: -0.25 },
                    ],
                    Position { x: -24.0, y: 0.0 },
                )
            } else {
                (
                    [
                        Position { x: -66.0, y: 0.0 },
                        Position { x: -66.4, y: 0.25 },
                        Position { x: -66.4, y: -0.25 },
                    ],
                    Position { x: -38.0, y: 0.0 },
                )
            };
            world.set_steering(true);
            let ids: Vec<u32> = team0
                .iter()
                .enumerate()
                .map(|(k, &idx)| {
                    world.entities.set_position(idx, starts[k]);
                    world.entities[idx].id
                })
                .collect();
            for &id in &ids {
                world.command(id, Command::MoveTo(goal)).unwrap();
            }

            for _ in 0..240 {
                world.step();
                let walk = &world.native_navigation.as_ref().unwrap().walk;
                for &idx in &team0 {
                    let p = world.entities.position(idx);
                    assert!(walk.height_at(p.x, p.y).is_some(), "off navmesh: {p:?}");
                }
            }

            let positions: Vec<Position> = team0
                .iter()
                .map(|&idx| world.entities.position(idx))
                .collect();
            for (k, p) in positions.iter().enumerate() {
                assert!(
                    p.dist(goal) < starts[k].dist(goal) - 10.0,
                    "aral={aral} hero {k} failed to progress: {p:?}"
                );
            }
            for a in 0..positions.len() {
                for b in (a + 1)..positions.len() {
                    let d = positions[a].dist(positions[b]);
                    assert!(d > 0.45, "aral={aral} crowd stacked at {d}");
                }
            }
            world.state_digest()
        };

        for aral in [false, true] {
            let d1 = run_crowd(aral);
            let d2 = run_crowd(aral);
            assert_eq!(d1, d2, "non-deterministic digest for aral={aral}");
        }

        // Verify F003 (ARAL 5v5) NavMesh caches polyanya and produces deterministic ground routes.
        let f003_path =
            "build://Environment/F003/navMeshes/ARAL_5v5_W_Platforms_andMidJungle.navmesh";
        let f003_nav = maps.mesh(f003_path).unwrap().unwrap();
        let f003_poly = maps.polyanya_mesh(f003_path).unwrap().unwrap();
        assert!(Arc::ptr_eq(&f003_poly, f003_nav.polyanya().unwrap()));
        let r1 = f003_nav
            .polyanya_route([-90.0, 0.0], [0.0, 8.0], 8.0)
            .unwrap();
        let r2 = f003_nav
            .polyanya_route([-90.0, 0.0], [0.0, 8.0], 8.0)
            .unwrap();
        assert_eq!(r1, r2);
        assert!(!r1.is_empty());
        for pt in r1 {
            assert!(f003_nav.height_at(pt[0], pt[1]).is_some());
        }
    }

    #[test]
    fn vismesh_occlusion_blocks_wall_rays_while_preserving_open_corridors() {
        // Walkable L-corridor wrapping around a 2x2 opaque cliff pillar at [2..4, 2..4].
        let polys = vec![
            vec![[0.0, 0.0], [2.0, 0.0], [2.0, 2.0], [0.0, 2.0]],
            vec![[2.0, 0.0], [4.0, 0.0], [4.0, 2.0], [2.0, 2.0]],
            vec![[4.0, 0.0], [6.0, 0.0], [6.0, 2.0], [4.0, 2.0]],
            vec![[0.0, 2.0], [2.0, 2.0], [2.0, 4.0], [0.0, 4.0]],
            vec![[4.0, 2.0], [6.0, 2.0], [6.0, 4.0], [4.0, 4.0]],
        ];
        let edges = vec![
            [[2.0, 2.0], [2.0, 4.0]],
            [[2.0, 2.0], [4.0, 2.0]],
            [[4.0, 2.0], [4.0, 4.0]],
        ];
        let vis = VisOcclusion::from_raw([0.0, 0.0, 6.0, 4.0], polys, &edges);
        assert!(vis.segment_clear([0.5, 1.0], [5.5, 1.0]));
        assert!(vis.segment_clear([1.0, 3.5], [1.0, 0.5]));
        assert!(!vis.segment_clear([1.0, 3.5], [5.0, 3.5]));
        assert!(!vis.segment_clear([1.0, 3.5], [3.0, 3.0]));
    }

    #[test]
    fn vismesh_terrain_occlusion_blocks_wall_los_across_5v5_3v3_blitz_and_c001() {
        let data = GameData::builtin();
        let maps = data.native_maps().unwrap();

        let assert_map_occlusion = |vis: &VisOcclusion, label: &str| {
            // Find an interior rock barrier where both sides of an edge (or normal offset) have open vismesh sight,
            // confirming walls occlude while adjacent open points still see each other cleanly.
            let mut tested_barrier = false;
            'edges: for edge in &vis.edges {
                let dx = edge.b[0] - edge.a[0];
                let dy = edge.b[1] - edge.a[1];
                let len = dx.hypot(dy);
                if len < 0.8 {
                    continue;
                }
                let nx = -dy / len;
                let ny = dx / len;
                let mid = [(edge.a[0] + edge.b[0]) * 0.5, (edge.a[1] + edge.b[1]) * 0.5];
                for sign in [1.0_f32, -1.0_f32] {
                    let s_pos = [mid[0] + sign * nx * 1.2, mid[1] + sign * ny * 1.2];
                    if !vis.contains(s_pos) {
                        continue;
                    }
                    for &dist_opp in &[1.2_f32, 3.0, 5.0, 8.0, 12.0, 16.0, 20.0] {
                        let s_opp = [mid[0] - sign * nx * dist_opp, mid[1] - sign * ny * dist_opp];
                        if vis.contains(s_opp) {
                            assert!(
                                !vis.segment_clear(s_pos, s_opp),
                                "{label}: wall between {s_pos:?} and {s_opp:?} failed to occlude"
                            );
                            let along = [s_pos[0] + (dx / len) * 0.5, s_pos[1] + (dy / len) * 0.5];
                            if vis.contains(along) {
                                assert!(
                                    vis.segment_clear(s_pos, along),
                                    "{label}: open corridor {s_pos:?} -> {along:?} unexpectedly blocked"
                                );
                            }
                            tested_barrier = true;
                            break 'edges;
                        }
                    }
                }
            }
            assert!(
                tested_barrier,
                "{label}: could not find wall barrier in vismesh"
            );
        };

        // 1. 5v5 Sovereign's Rise (F002), 3v3 Halcyon Fold (A001), Blitz (A001) inside World LoS.
        for mode in 0..3u8 {
            let (mut world, label) = match mode {
                0 => {
                    let mut w = World::from_data(1, 10, data).unwrap();
                    w.use_solo_mid_lane().unwrap();
                    (w, "5v5_F002")
                }
                1 => {
                    let mut w = World::from_data(2, 6, data).unwrap();
                    w.use_six_human_roster().unwrap();
                    w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
                    w.use_halcyon_fold().unwrap();
                    (w, "3v3_HalcyonFold_A001")
                }
                _ => {
                    let mut w = World::from_data(3, 6, data).unwrap();
                    w.use_six_human_roster().unwrap();
                    w.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
                    w.use_blitz().unwrap();
                    (w, "Blitz_A001")
                }
            };
            world.install_map_data(data).unwrap();
            let nav = world.native_navigation.as_ref().unwrap();
            let vis = nav.vis.as_ref().expect("vismesh occlusion loaded");
            assert!(nav.polyanya.is_some(), "{label}: polyanya missing");
            assert_map_occlusion(vis, label);

            // Verify rock wall blocks World::visible even when within 15m team vision radius.
            let mut rock_pair = None;
            'pair: for edge in &vis.edges {
                let dx = edge.b[0] - edge.a[0];
                let dy = edge.b[1] - edge.a[1];
                let len = dx.hypot(dy);
                if len < 0.8 {
                    continue;
                }
                let nx = -dy / len;
                let ny = dx / len;
                let mid = [(edge.a[0] + edge.b[0]) * 0.5, (edge.a[1] + edge.b[1]) * 0.5];
                for sign in [1.0_f32, -1.0_f32] {
                    let a = Position {
                        x: mid[0] + sign * nx * 1.5,
                        y: mid[1] + sign * ny * 1.5,
                    };
                    if !vis.contains([a.x, a.y]) {
                        continue;
                    }
                    for &d_neg in &[2.0_f32, 4.5, 7.0, 10.0, 13.0] {
                        let b = Position {
                            x: mid[0] - sign * nx * d_neg,
                            y: mid[1] - sign * ny * d_neg,
                        };
                        let not_in_brush = !nav
                            .brushes
                            .iter()
                            .any(|br| br.contains(a) || br.contains(b));
                        if not_in_brush
                            && a.dist(b) <= 15.0
                            && vis.contains([b.x, b.y])
                            && !nav.can_see(a, b)
                        {
                            rock_pair = Some((a, b));
                            break 'pair;
                        }
                    }
                }
            }
            let (obs_pos, tgt_pos) = rock_pair.expect("rock barrier pair in world");
            let first_brush = nav.first_brush_center();
            for idx in 0..world.entities.len() {
                if world.entities[idx].kind != Kind::Crystal {
                    world.entities.set_hp(idx, 0.0);
                }
            }
            let h0 = world
                .entities
                .iter()
                .position(|e| e.kind == Kind::Hero && e.team == 0)
                .unwrap();
            let h1 = world
                .entities
                .iter()
                .position(|e| e.kind == Kind::Hero && e.team == 1)
                .unwrap();
            let h0_max = world.entities.max_hp(h0);
            world.entities.set_hp(h0, h0_max);
            world.entities.set_position(h0, obs_pos);
            let h1_max = world.entities.max_hp(h1);
            world.entities.set_hp(h1, h1_max);
            world.entities.set_position(h1, tgt_pos);
            assert!(
                !world.visible_index(0, h1),
                "{label}: wall at {obs_pos:?}->{tgt_pos:?} should block World::visible"
            );

            // Verify brush-to-open-lane LoS still works from inside the first brush.
            if let Some(brush_pt) = first_brush {
                let nav = world.native_navigation.as_ref().unwrap();
                let vis = nav.vis.as_ref().unwrap();
                let open_near = (-80..=80)
                    .flat_map(|ix| {
                        (-30..=50).map(move |iy| Position {
                            x: ix as f32,
                            y: iy as f32,
                        })
                    })
                    .find(|&p| {
                        p.dist(brush_pt) >= 2.0
                            && p.dist(brush_pt) <= 8.0
                            && !nav.brushes.iter().any(|br| br.contains(p))
                            && vis.contains([p.x, p.y])
                            && nav.can_see(brush_pt, p)
                    });
                assert!(
                    open_near.is_some(),
                    "{label}: expected open sight from brush {brush_pt:?} into adjacent lane"
                );
            }
        }

        // 2. Also verify any C001 Brawl/Blitz level vismesh present in the supplement parses & occludes.
        for level in maps.levels.values() {
            if level.vismesh.as_deref().is_some_and(|p| p.contains("C001")) {
                let vis = VisOcclusion::from_maps(maps, level).expect("C001 vismesh parsed");
                assert_map_occlusion(&vis, &level.level_id);
            }
        }
    }

    #[test]
    fn aral_dash_height_falls_back_to_the_nearest_lane_surface() {
        let mut world = World::new(9, 6);
        world.use_six_human_roster().unwrap();
        world.use_aral_lane().unwrap();
        world.install_map_data(GameData::builtin()).unwrap();

        // Amael dash ends from the 8033dd36 and b98d3255 parity runs.
        for (x, y) in [
            (-86.13, 5.49),
            (-23.73, -6.93),
            (-57.25, 22.15),
            (-24.86, 13.40),
        ] {
            let at = Position { x, y };
            assert_eq!(world.dash_landing_height(at), None, "{at:?}");
            let nav = world.native_navigation.as_ref().unwrap();
            let lane = nav.lane_height.as_ref().unwrap();
            let nearest = lane.nearest_ground([x, y], 32.).unwrap()[1];
            assert_ne!(nearest, 0., "{at:?}");
            assert_eq!(world.dash_height(at), Some(nearest), "{at:?}");
        }

        // Points with a landing surface keep its height.
        let pad = world.aral_hero_pad(world.entities[0].id).unwrap();
        for at in [pad, Position { x: 0., y: 4. }] {
            let landing = world.dash_landing_height(at);
            assert!(landing.is_some(), "{at:?}");
            assert_eq!(world.dash_height(at), landing, "{at:?}");
        }
        assert_eq!(world.dash_height(Position { x: 0., y: 500. }), None);
    }

    #[test]
    fn fold_3v3_and_blitz_route_across_lane_and_jungle_with_polyanya() {
        let data = GameData::builtin();

        for is_blitz in [false, true] {
            let mut world = World::from_data(9, 6, data).unwrap();
            world.use_six_human_roster().unwrap();
            world.assign_teams(&[0, 1, 0, 1, 0, 1]).unwrap();
            if is_blitz {
                world.use_blitz().unwrap();
            } else {
                world.use_halcyon_fold().unwrap();
            }
            world.install_map_data(data).unwrap();
            let nav = world.native_navigation.as_ref().unwrap();
            assert!(nav.polyanya.is_some());
            let pairs = [
                (
                    Position { x: 0.0, y: 0.0 },
                    crate::maps::fold_3v3::KRAKEN_POS,
                ),
                (
                    Position { x: 0.0, y: 0.0 },
                    crate::maps::fold_3v3::GOLD_MINE_POS,
                ),
                (
                    Position { x: -30.0, y: 0.0 },
                    Position { x: -24.0, y: 24.0 },
                ),
                (Position { x: 30.0, y: 0.0 }, Position { x: 24.0, y: 24.0 }),
            ];
            for (from, to) in pairs {
                let wps = nav
                    .route_waypoints(from, to)
                    .unwrap_or_else(|| panic!("missing polyanya route {from:?} -> {to:?}"));
                assert!(!wps.is_empty());
                for wp in wps {
                    assert!(
                        nav.project_within(wp, 1.0).is_some(),
                        "waypoint {wp:?} off ground"
                    );
                }
            }
        }
    }
}
