//! Built-in deterministic full-map `polyanya::Mesh` for 3v3 Halcyon Fold and Blitz.
//!
//! Used as a deterministic fallback when a world has not installed native `.navmesh`
//! assets (e.g. `World::new` in headless unit tests), providing genuine lane + jungle cliff obstacle
//! avoidance and any-angle routing across bases, lane corridors, Treants, Elder Treants,
//! Bears, Minion Mines, Kraken, and Gold Mine.

use crate::Position;
use halcyon_data::polyanya;
use std::sync::LazyLock;

const ORIGIN_X: f32 = -86.0;
const ORIGIN_Z: f32 = -8.0;
const CELL_SIZE: f32 = 2.0;
const COLS: usize = 86;
const ROWS: usize = 27;
const PROJECT_RADIUS: f32 = 8.0;

/// 86x27 2.0 m-resolution manifold walkable bitmap matching A001 (`HalcyonFold` / `Blitz`)
/// lane corridors, spawn bases, jungle passages, camps, Kraken pit, and Gold Mine pit.
const FOLD_GRID_ROWS: [u128; ROWS] = [
    0x1ff800f000000003007c1c,
    0x0fff01fcf80007ffe1fe18,
    0x1fffe1fffffffffff1fe38,
    0x3ffff3fffffffffff3fffd,
    0x3fffbfcff7fffbfcff7fff,
    0x3fff9fcff7fffbfcfe7ffd,
    0x3fffdffffffffffffefffd,
    0x3ffffffffffffffffffffd,
    0x3fffeffffffffffff9fffc,
    0x3cffc41efbffe7fe18ffcf,
    0x3effcf3c6180610e3cffdf,
    0x3fff8ffffb8067fffc7fff,
    0x3fff0fffff003ffffe7fff,
    0x3cdf1cff0f003c3fce7ecf,
    0x3cdf18fe0737781fcf3ecf,
    0x3ffe187e739e739f871fff,
    0x3ffc387c7fffff87870fff,
    0x3ff83ff1ffffffc3ff07ff,
    0x1ff07ffffffffff7ff01fe,
    0x07c03f3fffffffff7f807e,
    0x00007e1fb8ffcffe1f8010,
    0x00007c3f01ffc03f0f8000,
    0x00003f9e03fff83fff0000,
    0x00001fcf07dcfc7cfc0000,
    0x00000fffdf803fffe00000,
    0x000001fff8000fff000000,
    0x0000000060000380000000,
];

struct FoldPolyanyaNav {
    mesh: polyanya::Mesh,
}

static FOLD_NAV: LazyLock<FoldPolyanyaNav> = LazyLock::new(build_fold_nav);

#[inline]
fn cell_walkable(col: usize, row: usize) -> bool {
    col < COLS && row < ROWS && ((FOLD_GRID_ROWS[row] >> col) & 1) != 0
}

fn intern_grid_vert(
    grid_vert_id: &mut [u32],
    vert_coords: &mut Vec<[f32; 2]>,
    gx: usize,
    gz: usize,
) -> usize {
    let key = gz * (COLS + 1) + gx;
    if grid_vert_id[key] == u32::MAX {
        let id = vert_coords.len() as u32;
        grid_vert_id[key] = id;
        vert_coords.push([
            ORIGIN_X + gx as f32 * CELL_SIZE,
            ORIGIN_Z + gz as f32 * CELL_SIZE,
        ]);
    }
    grid_vert_id[key] as usize
}

fn build_fold_nav() -> FoldPolyanyaNav {
    let mut cell_poly = vec![u32::MAX; COLS * ROWS];
    let mut raw_polys: Vec<[usize; 4]> = Vec::new();
    let mut grid_vert_id = vec![u32::MAX; (COLS + 1) * (ROWS + 1)];
    let mut vert_coords: Vec<[f32; 2]> = Vec::new();

    for r in 0..ROWS {
        for c in 0..COLS {
            if !cell_walkable(c, r) {
                continue;
            }
            let pid = raw_polys.len() as u32;
            cell_poly[r * COLS + c] = pid;
            // CCW vertex loop in (x, z).
            let v0 = intern_grid_vert(&mut grid_vert_id, &mut vert_coords, c, r);
            let v1 = intern_grid_vert(&mut grid_vert_id, &mut vert_coords, c + 1, r);
            let v2 = intern_grid_vert(&mut grid_vert_id, &mut vert_coords, c + 1, r + 1);
            let v3 = intern_grid_vert(&mut grid_vert_id, &mut vert_coords, c, r + 1);
            raw_polys.push([v0, v1, v2, v3]);
        }
    }

    let mut vert_polys = vec![Vec::with_capacity(4); vert_coords.len()];
    for (pid, poly) in raw_polys.iter().enumerate() {
        for &v in poly {
            vert_polys[v].push(pid as u32);
        }
    }

    let polyanya_vertices: Vec<polyanya::Vertex> = vert_coords
        .into_iter()
        .zip(vert_polys)
        .map(|([x, y], polys)| {
            let mut coords = polyanya::Layer::default().offset;
            coords.x = x;
            coords.y = y;
            polyanya::Vertex::new(coords, polys)
        })
        .collect();

    let mut polyanya_polygons = Vec::with_capacity(raw_polys.len());
    for r in 0..ROWS {
        for c in 0..COLS {
            let pid = cell_poly[r * COLS + c];
            if pid == u32::MAX {
                continue;
            }
            let verts = raw_polys[pid as usize];
            let shared_edges = usize::from(r > 0 && cell_walkable(c, r - 1))
                + usize::from(c + 1 < COLS && cell_walkable(c + 1, r))
                + usize::from(r + 1 < ROWS && cell_walkable(c, r + 1))
                + usize::from(c > 0 && cell_walkable(c - 1, r));
            polyanya_polygons.push(polyanya::Polygon::new(
                verts.into_iter().map(|v| v as u32).collect(),
                shared_edges <= 1,
            ));
        }
    }

    let layer = polyanya::Layer::new(polyanya_vertices, polyanya_polygons)
        .expect("valid fallback fold polyanya layer");
    let mut mesh = polyanya::Mesh {
        layers: vec![layer],
        search_delta: 0.01,
        search_steps: 2,
    };
    mesh.reorder_neighbors_ccw_and_fix_corners();
    mesh.bake();
    FoldPolyanyaNav { mesh }
}

/// Returns `true` when `p` falls inside (or on the closed boundary of) a walkable cell.
pub(crate) fn has_ground(p: Position) -> bool {
    if !p.x.is_finite() || !p.y.is_finite() {
        return false;
    }
    const EPS: f32 = 1e-4;
    let c0 = ((p.x - EPS - ORIGIN_X) / CELL_SIZE).floor() as isize;
    let c1 = ((p.x + EPS - ORIGIN_X) / CELL_SIZE).floor() as isize;
    let r0 = ((p.y - EPS - ORIGIN_Z) / CELL_SIZE).floor() as isize;
    let r1 = ((p.y + EPS - ORIGIN_Z) / CELL_SIZE).floor() as isize;
    for r in r0.max(0)..=r1.min(ROWS as isize - 1) {
        for c in c0.max(0)..=c1.min(COLS as isize - 1) {
            if cell_walkable(c as usize, r as usize) {
                return true;
            }
        }
    }
    false
}

/// Projects `p` onto the closest walkable point within `radius` (or returns `p` if already walkable).
pub(crate) fn nearest_ground(p: Position, radius: f32) -> Option<Position> {
    if !p.x.is_finite() || !p.y.is_finite() || !radius.is_finite() || radius < 0.0 {
        return None;
    }
    if has_ground(p) {
        return Some(p);
    }
    let min_c = (((p.x - radius - ORIGIN_X) / CELL_SIZE).floor() as isize)
        .clamp(0, COLS as isize - 1) as usize;
    let max_c = (((p.x + radius - ORIGIN_X) / CELL_SIZE).floor() as isize)
        .clamp(0, COLS as isize - 1) as usize;
    let min_r = (((p.y - radius - ORIGIN_Z) / CELL_SIZE).floor() as isize)
        .clamp(0, ROWS as isize - 1) as usize;
    let max_r = (((p.y + radius - ORIGIN_Z) / CELL_SIZE).floor() as isize)
        .clamp(0, ROWS as isize - 1) as usize;

    let mut best: Option<(f32, Position)> = None;
    let margin = 0.05;
    for r in min_r..=max_r {
        for c in min_c..=max_c {
            if !cell_walkable(c, r) {
                continue;
            }
            let x0 = ORIGIN_X + c as f32 * CELL_SIZE;
            let z0 = ORIGIN_Z + r as f32 * CELL_SIZE;
            // Clamp slightly inward so the projected endpoint sits cleanly inside the cell.
            let cx = p.x.clamp(x0 + margin, x0 + CELL_SIZE - margin);
            let cz = p.y.clamp(z0 + margin, z0 + CELL_SIZE - margin);
            let cand = Position { x: cx, y: cz };
            let dist = p.dist(cand);
            if dist <= radius && best.is_none_or(|(bd, _)| dist < bd) {
                best = Some((dist, cand));
            }
        }
    }
    best.map(|(_, pos)| pos)
}

/// Returns `true` if `p` can project onto the walkable 3v3/Blitz geometry within `PROJECT_RADIUS`.
pub(crate) fn can_project(p: Position) -> bool {
    nearest_ground(p, PROJECT_RADIUS).is_some()
}

/// Checks whether the straight segment `[a, b]` stays entirely over walkable ground.
pub(crate) fn segment_clear(a: Position, b: Position) -> bool {
    if !has_ground(a) || !has_ground(b) {
        return false;
    }
    let dist = a.dist(b);
    if dist <= 1e-4 {
        return true;
    }
    let steps = (dist / 0.5).ceil().max(1.0) as usize;
    (0..=steps).all(|k| {
        let t = k as f32 / steps as f32;
        has_ground(Position {
            x: a.x + (b.x - a.x) * t,
            y: a.y + (b.y - a.y) * t,
        })
    })
}

/// Computes an any-angle optimal route over the fallback 3v3/Blitz `polyanya::Mesh`.
pub(crate) fn route(from: Position, to: Position) -> Option<Vec<Position>> {
    let start = nearest_ground(from, PROJECT_RADIUS)?;
    let goal = nearest_ground(to, PROJECT_RADIUS)?;

    let mut from_coords = polyanya::Layer::default().offset;
    from_coords.x = start.x;
    from_coords.y = start.y;
    let mut to_coords = polyanya::Layer::default().offset;
    to_coords.x = goal.x;
    to_coords.y = goal.y;

    let path = FOLD_NAV.mesh.path(
        polyanya::Coords::on_mesh(from_coords),
        polyanya::Coords::on_mesh(to_coords),
    )?;
    let mut out = Vec::with_capacity(path.path.len() + 1);
    if start != from && start != goal {
        out.push(start);
    }
    for step in path.path {
        let pt = Position {
            x: step.x,
            y: step.y,
        };
        if out.last().copied() != Some(pt) {
            out.push(pt);
        }
    }
    if out.is_empty() {
        out.push(goal);
    }
    Some(out)
}

/// Returns the immediate next waypoint along the shortest `polyanya` path from `from` to `to`.
pub(crate) fn next_waypoint(from: Position, to: Position) -> Option<Position> {
    if segment_clear(from, to) {
        return Some(to);
    }
    let steps = route(from, to)?;
    steps
        .iter()
        .copied()
        .find(|pt| from.dist(*pt) > 0.05)
        .or_else(|| steps.last().copied())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_polyanya_routes_between_lane_camps_kraken_and_gold_mine() {
        let lane_mid = Position { x: 0.0, y: 5.0 };
        let wall_point = Position { x: 1.0, y: 15.0 };
        let kraken = Position { x: 0.0, y: 23.6 };
        let gold_mine = Position { x: 0.2, y: 39.5 };
        let treant_west = Position {
            x: -40.915,
            y: 20.251,
        };
        let minion_mine_east = Position { x: 35.19, y: 35.73 };
        let home_pad = Position { x: -78.18, y: 0.88 };

        assert!(has_ground(lane_mid));
        assert!(!has_ground(wall_point));
        assert!(!segment_clear(lane_mid, kraken));

        for (a, b) in [
            (home_pad, lane_mid),
            (lane_mid, kraken),
            (lane_mid, gold_mine),
            (lane_mid, treant_west),
            (treant_west, minion_mine_east),
            (kraken, gold_mine),
            (gold_mine, lane_mid),
        ] {
            let path = route(a, b).expect("fallback polyanya path exists");
            assert!(!path.is_empty());
            for pt in &path {
                assert!(has_ground(*pt), "waypoint off walkable grid: {pt:?}");
            }
            assert_eq!(route(a, b).unwrap(), path);
        }

        // Verify lane -> Kraken actually routes around the cliff wall rather than straight across y=14.
        let to_kraken = route(lane_mid, kraken).unwrap();
        assert!(
            to_kraken.len() >= 2,
            "expected multi-segment wall detour: {to_kraken:?}"
        );
        assert!(to_kraken.iter().any(|p| p.x.abs() > 4.0));
    }
}
