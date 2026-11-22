use crate::{NavMesh, parse_json};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io,
    path::Path,
    sync::{Arc, OnceLock},
};

#[derive(Debug)]
pub struct NativeMaps {
    meshes: BTreeMap<String, MeshAsset>,
    pub levels: BTreeMap<String, LevelLayout>,
    pub modes_and_camps: BTreeMap<String, CampOrMode>,
}

#[derive(Debug)]
struct MeshAsset {
    info: MeshInfo,
    bytes: &'static [u8],
    parsed: OnceLock<Result<Arc<NavMesh>, crate::NavMeshError>>,
    vismesh: OnceLock<Result<VisMesh, crate::NavMeshError>>,
}

/// Deterministic 2D visibility polygon extracted from a Detour `vismesh` asset.
#[derive(Clone, Copy, Debug, PartialEq)]
struct VisPolygon {
    bounds: [f32; 4],
    vertices: [[f32; 2]; 6],
    len: u8,
}

/// Deterministic 2D terrain-blocking boundary edge (`neighbor == 0`) from a `vismesh` asset.
#[derive(Clone, Copy, Debug, PartialEq)]
struct VisEdge {
    a: [f32; 2],
    b: [f32; 2],
    bounds: [f32; 4],
}

/// Parsed 2D `vismesh` visibility geometry: walkable open-sight polygons, polygon AABBs,
/// terrain-blocking boundary edges, and a deterministic tile spatial index.
#[derive(Clone, Debug)]
struct VisMesh {
    origin: [f32; 2],
    tile_width: f32,
    tile_depth: f32,
    bounds: [f32; 4],
    polygons: Vec<VisPolygon>,
    polygon_aabbs: Vec<[f32; 4]>,
    blocking_edges: Vec<VisEdge>,
    blocking_segments: Vec<[[f32; 2]; 2]>,
    tile_polygons: BTreeMap<(i32, i32), Vec<usize>>,
    tile_edges: BTreeMap<(i32, i32), Vec<usize>>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct MeshInfo {
    pub file: String,
    pub source_path: String,
    pub obb_md5: String,
    pub size_bytes: usize,
    pub detour_header: MeshHeader,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MeshHeader {
    pub tile_count: usize,
    pub origin_xyz: [f32; 3],
    pub tile_width: f32,
    pub tile_height: f32,
    pub max_tiles: usize,
    pub max_polys: usize,
    pub tile0_magic: String,
    pub tile0_version: u32,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct LevelLayout {
    pub level_id: String,
    pub navmesh: String,
    pub vismesh: Option<String>,
    pub spawn_points: Vec<Placement>,
    pub spawn_stages: Vec<Area>,
    pub turrets_and_structures: Vec<Placement>,
    pub static_entities: Vec<Placement>,
    pub brushes: Vec<Area>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Placement {
    pub name: String,
    pub team: Option<u8>,
    pub pos: [f32; 3],
    pub rot: [f32; 3],
    pub scale: [f32; 3],
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Area {
    pub name: String,
    pub team: Option<u8>,
    pub buff_recharge: Option<String>,
    pub buff_murder: Option<String>,
    pub polygon_xz: Vec<[f32; 2]>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CampOrMode {
    pub id: String,
    pub root_label: Option<String>,
    pub len: usize,
    pub local_spawns: Vec<CampSpawn>,
    pub entity_refs: Vec<String>,
    pub parameters: BTreeMap<String, ExtractedParameter>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CampSpawn {
    pub name: String,
    pub local_pos: [f32; 3],
}

#[derive(Debug, Serialize)]
pub struct PlacedCamp<'a> {
    pub placement: &'a Placement,
    pub definition: &'a CampOrMode,
}

impl PlacedCamp<'_> {
    /// World-space position for extracted camp offsets with axis-aligned
    /// transforms. The offset labels are retained verbatim.
    pub fn spawn_position(&self, spawn: &CampSpawn) -> Option<[f32; 3]> {
        let [0., yaw, 0.] = self.placement.rot else {
            return None;
        };
        let sign = match yaw {
            0. => 1.,
            180. | -180. => -1.,
            _ => return None,
        };
        let p = self.placement.pos;
        let scale = self.placement.scale;
        let [x, y, z] = spawn.local_pos;
        Some([
            p[0] + x * scale[0] * sign,
            p[1] + y * scale[1],
            p[2] + z * scale[2] * sign,
        ])
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ExtractedParameter {
    #[serde(rename = "type")]
    pub kind: String,
    pub value: serde_json::Value,
}

impl NativeMaps {
    pub(crate) fn load_builtin() -> io::Result<Self> {
        let mut meshes = BTreeMap::new();
        for asset in parse_json::<Vec<MeshInfo>>(
            crate::assets::MAPS_NAVMESH_INDEX,
            "extra/maps/navmesh_index.json",
        )? {
            if asset.obb_md5.len() != 32 || !asset.obb_md5.bytes().all(|c| c.is_ascii_hexdigit()) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid mesh OBB key",
                ));
            }
            let name = Path::new(&asset.file);
            if name.file_name() != Some(name.as_os_str())
                || name.extension().is_none_or(|e| e != "navmesh")
                || !asset
                    .file
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid mesh asset filename",
                ));
            }
            let relative = format!("maps/navmesh/{}", asset.file);
            let bytes = crate::assets::embedded_navmesh(&asset.file).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("missing embedded mesh asset {relative}"),
                )
            })?;
            if bytes.len() != asset.size_bytes {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("mesh size mismatch for {relative}"),
                ));
            }
            NavMesh::check_index(bytes, &asset.detour_header).map_err(|error| {
                io::Error::new(io::ErrorKind::InvalidData, format!("{relative}: {error}"))
            })?;
            let key = asset.source_path.clone();
            let mesh = MeshAsset {
                info: asset,
                bytes,
                parsed: OnceLock::new(),
                vismesh: OnceLock::new(),
            };
            if meshes.insert(key, mesh).is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "duplicate mesh source path",
                ));
            }
        }
        let levels = unique(
            parse_json::<Vec<LevelLayout>>(
                crate::assets::MAPS_LEVEL_LAYOUTS,
                "extra/maps/level_layouts.json",
            )?,
            |l| &l.level_id,
        )?;
        for level in levels.values() {
            if !meshes.contains_key(&level.navmesh)
                || level
                    .vismesh
                    .as_ref()
                    .is_some_and(|key| !meshes.contains_key(key))
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unindexed mesh in level {}", level.level_id),
                ));
            }
        }
        let modes_and_camps = unique(
            parse_json::<Vec<CampOrMode>>(
                crate::assets::MAPS_CAMPS_AND_MODES,
                "extra/maps/camps_and_modes.json",
            )?,
            |m| &m.id,
        )?;
        Ok(Self {
            meshes,
            levels,
            modes_and_camps,
        })
    }

    /// All indexed variants, including walk and visibility assets.
    pub fn mesh_paths(&self) -> impl Iterator<Item = &str> {
        self.meshes.keys().map(String::as_str)
    }

    pub fn mesh_catalog(&self) -> impl Iterator<Item = &MeshInfo> {
        self.meshes.values().map(|asset| &asset.info)
    }

    /// Parse on first query. The bytes are frozen when game data is loaded.
    pub fn mesh(&self, source_path: &str) -> io::Result<Option<Arc<NavMesh>>> {
        self.meshes
            .get(source_path)
            .map(|asset| {
                asset
                    .parsed
                    .get_or_init(|| NavMesh::parse(asset.bytes).map(Arc::new))
                    .as_ref()
                    .cloned()
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))
            })
            .transpose()
    }

    /// Returns the shared cached `polyanya::Mesh` for `source_path`, building it lazily on first query.
    pub fn polyanya_mesh(&self, source_path: &str) -> io::Result<Option<Arc<polyanya::Mesh>>> {
        let Some(mesh) = self.mesh(source_path)? else {
            return Ok(None);
        };
        mesh.polyanya()
            .cloned()
            .map(Some)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))
    }

    fn parsed_vismesh(&self, source_path: &str) -> io::Result<Option<&VisMesh>> {
        self.meshes
            .get(source_path)
            .map(|asset| {
                asset
                    .vismesh
                    .get_or_init(|| VisMesh::parse(asset.bytes))
                    .as_ref()
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))
            })
            .transpose()
    }

    /// Global 2D `[min_x, min_z, max_x, max_z]` bounding box of the parsed `vismesh` asset.
    pub fn vismesh_bounds(&self, source_path: &str) -> io::Result<Option<[f32; 4]>> {
        Ok(self.parsed_vismesh(source_path)?.map(|vis| vis.bounds))
    }

    /// All 2D open-sight polygons (`(x, z)` vertex loops) parsed from `source_path`.
    pub fn vismesh_polygons(&self, source_path: &str) -> io::Result<Option<Vec<Vec<[f32; 2]>>>> {
        Ok(self.parsed_vismesh(source_path)?.map(|vis| {
            vis.polygons
                .iter()
                .map(|p| p.vertices[..usize::from(p.len)].to_vec())
                .collect()
        }))
    }

    /// Per-polygon `[min_x, min_z, max_x, max_z]` AABBs extracted from `source_path`.
    pub fn vismesh_polygon_aabbs(&self, source_path: &str) -> io::Result<Option<&[[f32; 4]]>> {
        Ok(self
            .parsed_vismesh(source_path)?
            .map(|vis| vis.polygon_aabbs.as_slice()))
    }

    /// Deterministic 2D blocking boundary edges (`neighbor == 0`) parsed from `source_path`.
    pub fn vismesh_blocking_edges(
        &self,
        source_path: &str,
    ) -> io::Result<Option<&[[[f32; 2]; 2]]>> {
        Ok(self
            .parsed_vismesh(source_path)?
            .map(|vis| vis.blocking_segments.as_slice()))
    }

    /// Returns `true` if `point` `[x, z]` lies inside any parsed 2D `vismesh` open-sight polygon.
    pub fn vismesh_contains(&self, source_path: &str, point: [f32; 2]) -> io::Result<Option<bool>> {
        Ok(self
            .parsed_vismesh(source_path)?
            .map(|vis| vis.contains(point)))
    }

    /// Projects `point` `[x, z]` onto the nearest `vismesh` polygon within `radius`.
    pub fn vismesh_nearest_point(
        &self,
        source_path: &str,
        point: [f32; 2],
        radius: f32,
    ) -> io::Result<Option<Option<[f32; 2]>>> {
        Ok(self
            .parsed_vismesh(source_path)?
            .map(|vis| vis.nearest_point(point, radius)))
    }

    /// Checks whether the 2D segment `[start, end]` is unobstructed by parsed `vismesh` blocking edges.
    pub fn vismesh_segment_clear(
        &self,
        source_path: &str,
        start: [f32; 2],
        end: [f32; 2],
    ) -> io::Result<Option<bool>> {
        Ok(self
            .parsed_vismesh(source_path)?
            .map(|vis| vis.segment_clear(start, end)))
    }

    pub fn solo(&self) -> Option<&LevelLayout> {
        self.levels.get("SovereignsRiseLevel_Base")
    }

    pub fn aral(&self) -> Option<&LevelLayout> {
        self.levels.get("TestingGrounds_ARAL")
    }

    pub fn halcyon_fold(&self) -> Option<&LevelLayout> {
        self.levels.get("HalcyonFoldLevel_Base")
    }

    pub fn halcyon_fold_placements(&self) -> Option<&LevelLayout> {
        self.levels.get("TestingGrounds_HF")
    }

    pub fn blitz_standard(&self) -> Option<&LevelLayout> {
        self.levels.get("TestingGrounds_Blitz")
    }

    pub fn blitz(&self) -> Option<&LevelLayout> {
        self.levels.get("Blitz_Revamp_Level")
    }

    pub fn camp_or_mode(&self, id: &str) -> Option<&CampOrMode> {
        self.modes_and_camps.get(id)
    }

    pub fn placed_camps<'a>(
        &'a self,
        level: &'a LevelLayout,
    ) -> impl Iterator<Item = PlacedCamp<'a>> {
        level.static_entities.iter().filter_map(|placement| {
            let key = &placement.name;
            if !["NeutralCamp", "BuffCamp", "BossCamp"]
                .iter()
                .any(|prefix| key.starts_with(prefix))
            {
                return None;
            }
            let definition = self.modes_and_camps.get(key).or_else(|| {
                let (base, side) = key.split_once('_')?;
                matches!(side, "TopLeft" | "TopRight" | "BotLeft" | "BotRight")
                    .then(|| self.modes_and_camps.get(base))
                    .flatten()
            })?;
            (!definition.local_spawns.is_empty()).then_some(PlacedCamp {
                placement,
                definition,
            })
        })
    }
}

fn unique<T>(values: Vec<T>, key: impl Fn(&T) -> &String) -> io::Result<BTreeMap<String, T>> {
    let mut index = BTreeMap::new();
    for value in values {
        if index.insert(key(&value).clone(), value).is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "duplicate map metadata ID",
            ));
        }
    }
    Ok(index)
}

const VIS_NAV_MAGIC: u32 = 0x444e_4156;
const VIS_NAV_VERSION: u32 = 7;
const VIS_TILE_HEADER_BYTES: usize = 100;
const VIS_EDGE_TOL: f64 = 1e-6;

fn vis_u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn vis_u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes(bytes[offset..offset + 2].try_into().unwrap())
}

fn vis_f32_at(bytes: &[u8], offset: usize) -> f32 {
    f32::from_bits(vis_u32_at(bytes, offset))
}

fn vis_cross(a: [f32; 2], b: [f32; 2], p: [f32; 2]) -> f64 {
    (f64::from(b[0]) - f64::from(a[0])) * (f64::from(p[1]) - f64::from(a[1]))
        - (f64::from(b[1]) - f64::from(a[1])) * (f64::from(p[0]) - f64::from(a[0]))
}

fn vis_point_in_poly(poly: &VisPolygon, p: [f32; 2]) -> bool {
    let [min_x, min_z, max_x, max_z] = poly.bounds;
    let tol = 1e-4;
    if p[0] < min_x - tol || p[0] > max_x + tol || p[1] < min_z - tol || p[1] > max_z + tol {
        return false;
    }
    let count = usize::from(poly.len);
    let verts = &poly.vertices[..count];
    let mut pos = false;
    let mut neg = false;
    for i in 0..count {
        let a = verts[i];
        let b = verts[(i + 1) % count];
        let c = vis_cross(a, b, p);
        pos |= c > VIS_EDGE_TOL;
        neg |= c < -VIS_EDGE_TOL;
    }
    !(pos && neg)
}

fn vis_closest_on_poly(poly: &VisPolygon, p: [f32; 2]) -> [f32; 2] {
    if vis_point_in_poly(poly, p) {
        return p;
    }
    let count = usize::from(poly.len);
    let verts = &poly.vertices[..count];
    let mut best_dist_sq = f32::INFINITY;
    let mut best = p;
    for i in 0..count {
        let a = verts[i];
        let b = verts[(i + 1) % count];
        let dx = b[0] - a[0];
        let dz = b[1] - a[1];
        let len_sq = dx * dx + dz * dz;
        let cand = if len_sq > 1e-12 {
            let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dz) / len_sq).clamp(0.0, 1.0);
            [a[0] + t * dx, a[1] + t * dz]
        } else {
            a
        };
        let d_sq = (p[0] - cand[0]).powi(2) + (p[1] - cand[1]).powi(2);
        if d_sq < best_dist_sq {
            best_dist_sq = d_sq;
            best = cand;
        }
    }
    best
}

fn vis_segments_intersect(a: [f32; 2], b: [f32; 2], c: [f32; 2], d: [f32; 2]) -> bool {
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
        return false;
    }
    let t = ((x1 - x3) * (y3 - y4) - (y1 - y3) * (x3 - x4)) / den;
    let u = -((x1 - x2) * (y1 - y3) - (y1 - y2) * (x1 - x3)) / den;
    t > 1e-5 && t < 1.0 - 1e-5 && (-1e-5..=1.0 + 1e-5).contains(&u)
}

impl VisMesh {
    /// Parses Detour binary tiles into deterministic 2D visibility polygons,
    /// terrain-blocking boundary edges (`neighbor == 0`), and AABB spatial indices.
    fn parse(bytes: &[u8]) -> Result<Self, crate::NavMeshError> {
        use crate::NavMeshError;

        if bytes.len() < 32 {
            return Err(NavMeshError("truncated vismesh header"));
        }
        let tile_count = vis_u32_at(bytes, 0) as usize;
        let origin_x = vis_f32_at(bytes, 4);
        let origin_z = vis_f32_at(bytes, 12);
        let tile_width = vis_f32_at(bytes, 16);
        let tile_depth = vis_f32_at(bytes, 20);
        let max_tiles = vis_u32_at(bytes, 24) as usize;
        let max_polys = vis_u32_at(bytes, 28) as usize;
        if tile_count == 0
            || tile_count > max_tiles
            || !(1..=usize::from(u16::MAX)).contains(&max_polys)
            || ![origin_x, origin_z, tile_width, tile_depth]
                .into_iter()
                .all(f32::is_finite)
            || tile_width <= 0.0
            || tile_depth <= 0.0
        {
            return Err(NavMeshError("invalid vismesh header"));
        }

        let mut offset = 32usize;
        type RawVisTile = ((i32, i32), Vec<VisPolygon>, Vec<VisEdge>);
        let mut tiles_raw: Vec<RawVisTile> = Vec::with_capacity(tile_count);
        let mut global_bounds = [
            f32::INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
        ];

        for _ in 0..tile_count {
            let rec_hdr = bytes
                .get(offset..offset + 8)
                .ok_or(NavMeshError("truncated vismesh tile record"))?;
            let tile_ref = vis_u32_at(rec_hdr, 0);
            let tile_size = vis_u32_at(rec_hdr, 4) as usize;
            offset += 8;
            let tile = bytes
                .get(offset..offset + tile_size)
                .ok_or(NavMeshError("truncated vismesh tile body"))?;
            offset += tile_size;
            if tile_ref == 0 || tile.len() < VIS_TILE_HEADER_BYTES {
                return Err(NavMeshError("invalid vismesh tile header"));
            }
            if vis_u32_at(tile, 0) != VIS_NAV_MAGIC
                || vis_u32_at(tile, 4) != VIS_NAV_VERSION
                || vis_u32_at(tile, 16) != 0
            {
                return Err(NavMeshError("unsupported vismesh Detour tile version"));
            }
            let tx = vis_u32_at(tile, 8) as i32;
            let tz = vis_u32_at(tile, 12) as i32;
            let poly_count = vis_u32_at(tile, 24) as usize;
            let vert_count = vis_u32_at(tile, 28) as usize;
            let detail_count = vis_u32_at(tile, 36) as usize;
            if poly_count == 0
                || poly_count > max_polys
                || vert_count > usize::from(u16::MAX)
                || detail_count > poly_count
            {
                return Err(NavMeshError("invalid vismesh tile counts"));
            }

            let verts_off = VIS_TILE_HEADER_BYTES;
            let polys_off = verts_off
                .checked_add(
                    vert_count
                        .checked_mul(12)
                        .ok_or(NavMeshError("vismesh vertex overflow"))?,
                )
                .ok_or(NavMeshError("vismesh offset overflow"))?;
            let polys_end = polys_off
                .checked_add(
                    poly_count
                        .checked_mul(32)
                        .ok_or(NavMeshError("vismesh poly overflow"))?,
                )
                .ok_or(NavMeshError("vismesh offset overflow"))?;
            if tile.len() < polys_end {
                return Err(NavMeshError("truncated vismesh tile payload"));
            }

            let mut verts_xz = Vec::with_capacity(vert_count);
            for vi in 0..vert_count {
                let vo = verts_off + vi * 12;
                let x = vis_f32_at(tile, vo);
                let z = vis_f32_at(tile, vo + 8);
                if !x.is_finite() || !z.is_finite() {
                    return Err(NavMeshError("non-finite vismesh vertex"));
                }
                verts_xz.push([x, z]);
            }

            let mut tile_polys = Vec::with_capacity(detail_count);
            let mut tile_edges = Vec::new();
            for pi in 0..detail_count {
                let po = polys_off + pi * 32;
                let row = &tile[po..po + 32];
                let flags = vis_u16_at(row, 28);
                let count = usize::from(row[30]);
                let kind = row[31] >> 6;
                if kind != 0 || !(3..=6).contains(&count) {
                    return Err(NavMeshError("invalid vismesh polygon geometry"));
                }
                if flags == 0 {
                    continue;
                }
                let mut poly_verts = [[0.0_f32; 2]; 6];
                let mut bounds = [
                    f32::INFINITY,
                    f32::INFINITY,
                    f32::NEG_INFINITY,
                    f32::NEG_INFINITY,
                ];
                for (k, poly_vert) in poly_verts.iter_mut().enumerate().take(count) {
                    let v_idx = usize::from(vis_u16_at(row, 4 + k * 2));
                    let v = *verts_xz
                        .get(v_idx)
                        .ok_or(NavMeshError("out-of-range vismesh vertex"))?;
                    *poly_vert = v;
                    bounds[0] = bounds[0].min(v[0]);
                    bounds[1] = bounds[1].min(v[1]);
                    bounds[2] = bounds[2].max(v[0]);
                    bounds[3] = bounds[3].max(v[1]);
                }
                global_bounds[0] = global_bounds[0].min(bounds[0]);
                global_bounds[1] = global_bounds[1].min(bounds[1]);
                global_bounds[2] = global_bounds[2].max(bounds[2]);
                global_bounds[3] = global_bounds[3].max(bounds[1].max(bounds[3]));

                tile_polys.push(VisPolygon {
                    bounds,
                    vertices: poly_verts,
                    len: count as u8,
                });

                for e in 0..count {
                    let neighbor = vis_u16_at(row, 16 + e * 2);
                    if neighbor == 0 {
                        let a = poly_verts[e];
                        let b = poly_verts[(e + 1) % count];
                        if (a[0] - b[0]).hypot(a[1] - b[1]) > 1e-5 {
                            tile_edges.push(VisEdge {
                                a,
                                b,
                                bounds: [
                                    a[0].min(b[0]),
                                    a[1].min(b[1]),
                                    a[0].max(b[0]),
                                    a[1].max(b[1]),
                                ],
                            });
                        }
                    }
                }
            }
            tiles_raw.push(((tx, tz), tile_polys, tile_edges));
        }

        if offset != bytes.len() {
            return Err(NavMeshError("trailing vismesh bytes"));
        }

        // Sort tiles deterministically by (tx, tz) before building indices.
        tiles_raw.sort_unstable_by_key(|(cell, _, _)| *cell);

        let mut polygons = Vec::new();
        let mut polygon_aabbs = Vec::new();
        let mut blocking_edges = Vec::new();
        let mut blocking_segments = Vec::new();
        let mut tile_polygons: BTreeMap<(i32, i32), Vec<usize>> = BTreeMap::new();
        let mut tile_edges: BTreeMap<(i32, i32), Vec<usize>> = BTreeMap::new();

        let cell_of = |x: f32, z: f32| -> (i32, i32) {
            (
                ((x - origin_x) / tile_width).floor() as i32,
                ((z - origin_z) / tile_depth).floor() as i32,
            )
        };

        for (cell, polys, edges) in tiles_raw {
            let poly_bucket = tile_polygons.entry(cell).or_default();
            for poly in polys {
                let idx = polygons.len();
                polygon_aabbs.push(poly.bounds);
                polygons.push(poly);
                poly_bucket.push(idx);
            }
            for edge in edges {
                let idx = blocking_edges.len();
                blocking_segments.push([edge.a, edge.b]);
                blocking_edges.push(edge);
                let lo = cell_of(edge.bounds[0], edge.bounds[1]);
                let hi = cell_of(edge.bounds[2], edge.bounds[3]);
                for cx in lo.0..=hi.0 {
                    for cz in lo.1..=hi.1 {
                        tile_edges.entry((cx, cz)).or_default().push(idx);
                    }
                }
            }
        }

        if polygons.is_empty() {
            return Err(NavMeshError("vismesh contains no polygons"));
        }

        Ok(Self {
            origin: [origin_x, origin_z],
            tile_width,
            tile_depth,
            bounds: global_bounds,
            polygons,
            polygon_aabbs,
            blocking_edges,
            blocking_segments,
            tile_polygons,
            tile_edges,
        })
    }

    fn cell_of(&self, p: [f32; 2]) -> (i32, i32) {
        (
            ((p[0] - self.origin[0]) / self.tile_width).floor() as i32,
            ((p[1] - self.origin[1]) / self.tile_depth).floor() as i32,
        )
    }

    fn contains(&self, p: [f32; 2]) -> bool {
        if !p[0].is_finite() || !p[1].is_finite() {
            return false;
        }
        let [min_x, min_z, max_x, max_z] = self.bounds;
        if p[0] < min_x - 1e-3 || p[0] > max_x + 1e-3 || p[1] < min_z - 1e-3 || p[1] > max_z + 1e-3
        {
            return false;
        }
        let (col, row) = self.cell_of(p);
        for dx in -1..=1 {
            for dz in -1..=1 {
                if let Some(indices) = self
                    .tile_polygons
                    .get(&(col.saturating_add(dx), row.saturating_add(dz)))
                {
                    for &idx in indices {
                        if vis_point_in_poly(&self.polygons[idx], p) {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }

    fn nearest_point(&self, p: [f32; 2], radius: f32) -> Option<[f32; 2]> {
        if !p[0].is_finite() || !p[1].is_finite() || !radius.is_finite() || radius < 0.0 {
            return None;
        }
        let lo = self.cell_of([p[0] - radius, p[1] - radius]);
        let hi = self.cell_of([p[0] + radius, p[1] + radius]);
        let mut best: Option<(f32, [f32; 2])> = None;
        for cx in lo.0..=hi.0 {
            for cz in lo.1..=hi.1 {
                let Some(indices) = self.tile_polygons.get(&(cx, cz)) else {
                    continue;
                };
                for &idx in indices {
                    let poly = &self.polygons[idx];
                    let [min_x, min_z, max_x, max_z] = poly.bounds;
                    let aabb_dist = (min_x - p[0])
                        .max(p[0] - max_x)
                        .max(min_z - p[1])
                        .max(p[1] - max_z);
                    if aabb_dist > best.map_or(radius, |(d, _)| d) + 1e-3 {
                        continue;
                    }
                    let cand = vis_closest_on_poly(poly, p);
                    let dist = (p[0] - cand[0]).hypot(p[1] - cand[1]);
                    if dist == 0.0 {
                        return Some(cand);
                    }
                    if dist <= radius && best.is_none_or(|(d, _)| dist < d) {
                        best = Some((dist, cand));
                    }
                }
            }
        }
        best.map(|(_, pt)| pt)
    }

    fn segment_clear(&self, start: [f32; 2], end: [f32; 2]) -> bool {
        if ![start[0], start[1], end[0], end[1]]
            .into_iter()
            .all(f32::is_finite)
        {
            return false;
        }
        let s = if self.contains(start) {
            start
        } else if let Some(snapped) = self.nearest_point(start, 0.35) {
            snapped
        } else {
            return false;
        };
        let e = if self.contains(end) {
            end
        } else if let Some(snapped) = self.nearest_point(end, 0.35) {
            snapped
        } else {
            return false;
        };
        if (s[0] - e[0]).hypot(s[1] - e[1]) <= 1e-4 {
            return true;
        }
        let seg_bounds = [
            s[0].min(e[0]) - 1e-4,
            s[1].min(e[1]) - 1e-4,
            s[0].max(e[0]) + 1e-4,
            s[1].max(e[1]) + 1e-4,
        ];
        let lo = self.cell_of([seg_bounds[0], seg_bounds[1]]);
        let hi = self.cell_of([seg_bounds[2], seg_bounds[3]]);
        for cx in lo.0..=hi.0 {
            for cz in lo.1..=hi.1 {
                let Some(edge_indices) = self.tile_edges.get(&(cx, cz)) else {
                    continue;
                };
                for &ei in edge_indices {
                    let edge = &self.blocking_edges[ei];
                    if edge.bounds[2] < seg_bounds[0]
                        || edge.bounds[0] > seg_bounds[2]
                        || edge.bounds[3] < seg_bounds[1]
                        || edge.bounds[1] > seg_bounds[3]
                    {
                        continue;
                    }
                    if vis_segments_intersect(s, e, edge.a, edge.b) {
                        return false;
                    }
                }
            }
        }
        self.contains([(s[0] + e[0]) * 0.5, (s[1] + e[1]) * 0.5])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_vismesh_blob() -> Vec<u8> {
        // Two 2x2 walkable/visible squares forming a U-corridor around an opaque wall pillar at [2..4, 2..4]:
        // Tile (0,0) covers [0..6, 0..6] with 4 quads:
        // P0:[0..2, 0..2], P1:[2..4, 0..2], P2:[4..6, 0..2], P3:[0..2, 2..4]
        // Pillar [2..4, 2..4] is omitted, creating blocking edges along x=2 (z=2..4) and z=2 (x=2..4).
        let verts: [[f32; 3]; 10] = [
            [0.0, 0.0, 0.0], // 0
            [2.0, 0.0, 0.0], // 1
            [4.0, 0.0, 0.0], // 2
            [6.0, 0.0, 0.0], // 3
            [0.0, 0.0, 2.0], // 4
            [2.0, 0.0, 2.0], // 5
            [4.0, 0.0, 2.0], // 6
            [6.0, 0.0, 2.0], // 7
            [0.0, 0.0, 4.0], // 8
            [2.0, 0.0, 4.0], // 9
        ];
        // CW vertex loops in (x, z) with explicit neighbor indices (1-based; 0 = boundary wall).
        let polys: [([u16; 4], [u16; 4]); 4] = [
            ([0, 4, 5, 1], [0, 4, 2, 0]), // P0: top->P3(4), right->P1(2)
            ([1, 5, 6, 2], [1, 0, 3, 0]), // P1: left->P0(1), top->WALL(0), right->P2(3)
            ([2, 6, 7, 3], [2, 0, 0, 0]), // P2: left->P1(2)
            ([4, 8, 9, 5], [0, 0, 0, 1]), // P3: right->WALL(0), bottom->P0(1)
        ];
        let mut tile = vec![0u8; VIS_TILE_HEADER_BYTES];
        let put = |b: &mut [u8], o: usize, v: u32| b[o..o + 4].copy_from_slice(&v.to_le_bytes());
        for (off, val) in [
            (0, VIS_NAV_MAGIC),
            (4, VIS_NAV_VERSION),
            (24, polys.len() as u32),
            (28, verts.len() as u32),
            (36, polys.len() as u32),
            (44, (polys.len() * 2) as u32),
            (56, polys.len() as u32),
            (84, 6.0f32.to_bits()),
            (88, 1.0f32.to_bits()),
            (92, 6.0f32.to_bits()),
        ] {
            put(&mut tile, off, val);
        }
        for v in verts {
            for f in v {
                tile.extend(f.to_le_bytes());
            }
        }
        for (vs, ns) in polys {
            let mut row = [0u8; 32];
            for (i, v) in vs.iter().enumerate() {
                row[4 + i * 2..6 + i * 2].copy_from_slice(&v.to_le_bytes());
            }
            for (i, n) in ns.iter().enumerate() {
                row[16 + i * 2..18 + i * 2].copy_from_slice(&n.to_le_bytes());
            }
            row[28] = 1;
            row[30] = 4;
            tile.extend(row);
        }
        for i in 0..polys.len() as u32 {
            let mut d = [0u8; 12];
            d[4..8].copy_from_slice(&(i * 2).to_le_bytes());
            d[9] = 2;
            tile.extend(d);
        }
        for _ in 0..polys.len() {
            tile.extend([0, 1, 2, 0, 0, 2, 3, 0]);
        }

        let mut file: Vec<u8> = [1u32, 0, 0, 0, 6.0f32.to_bits(), 6.0f32.to_bits(), 1, 16]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect();
        file.extend(1u32.to_le_bytes());
        file.extend((tile.len() as u32).to_le_bytes());
        file.extend(tile);
        file
    }

    #[test]
    fn vismesh_parser_extracts_blocking_edges_aabbs_and_occludes_walls() {
        let vis = VisMesh::parse(&synthetic_vismesh_blob()).unwrap();
        assert_eq!(vis.polygons.len(), 4);
        assert_eq!(vis.polygon_aabbs.len(), 4);
        assert!(!vis.blocking_edges.is_empty());
        assert_eq!(vis.bounds, [0.0, 0.0, 6.0, 4.0]);

        // Inside open corridor vs inside omitted wall pillar [2..4, 2..4].
        assert!(vis.contains([1.0, 1.0]));
        assert!(vis.contains([5.0, 1.0]));
        assert!(vis.contains([1.0, 3.0]));
        assert!(!vis.contains([3.0, 3.0]));

        // Clear line of sight along bottom corridor P0 -> P1 -> P2 and left corridor P0 -> P3.
        assert!(vis.segment_clear([1.0, 1.0], [5.0, 1.0]));
        assert!(vis.segment_clear([1.0, 1.0], [1.0, 3.0]));

        // Blocked diagonally across the wall corner/pillar from P3 (1, 3.5) to P2 (5, 1.0).
        assert!(!vis.segment_clear([1.0, 3.5], [5.0, 1.0]));
    }

    #[test]
    fn loads_supplement_and_can_query_every_indexed_variant() {
        let data = crate::GameData::builtin().native_maps().unwrap();
        assert_eq!(data.mesh_paths().count(), 16);
        for path in data.mesh_paths() {
            assert!(data.mesh(path).unwrap().is_some(), "{path}");
        }

        // Parse F002 (5v5), A001 (3v3 Fold / Blitz / ARAL), C001 (Brawl), and D001 (Arena) vismeshes.
        for vis_path in [
            "build://Environment/F002/F002_visMesh.navmesh",
            "build://Environment/A001/A001_vis.navmesh",
            "build://Environment/C001/C001_visMesh.navmesh",
            "build://Environment/D001/D001_visMesh.navmesh",
        ] {
            let polys = data.vismesh_polygons(vis_path).unwrap().unwrap();
            let aabbs = data.vismesh_polygon_aabbs(vis_path).unwrap().unwrap();
            let edges = data.vismesh_blocking_edges(vis_path).unwrap().unwrap();
            let bounds = data.vismesh_bounds(vis_path).unwrap().unwrap();
            assert!(!polys.is_empty(), "{vis_path}");
            assert_eq!(polys.len(), aabbs.len(), "{vis_path}");
            assert!(!edges.is_empty(), "{vis_path}");
            assert!(bounds[0] < bounds[2] && bounds[1] < bounds[3], "{vis_path}");
        }

        // Verify F002 5v5 terrain wall occlusion: mid corridor open, jungle wall between mid & pit blocked.
        let f002_vis = "build://Environment/F002/F002_visMesh.navmesh";
        assert_eq!(
            data.vismesh_segment_clear(f002_vis, [0.0, 0.0], [5.0, 0.0])
                .unwrap(),
            Some(true)
        );
        assert_eq!(
            data.vismesh_segment_clear(f002_vis, [0.0, 0.0], [-20.86, -20.11])
                .unwrap(),
            Some(false)
        );

        // Verify A001 3v3/Blitz terrain wall occlusion: lane open, lane-to-Kraken wall blocked, Kraken-to-GoldMine open.
        let a001_vis = "build://Environment/A001/A001_vis.navmesh";
        assert_eq!(
            data.vismesh_segment_clear(a001_vis, [0.0, 2.0], [10.0, 2.0])
                .unwrap(),
            Some(true)
        );
        assert_eq!(
            data.vismesh_segment_clear(a001_vis, [0.0, 2.0], [0.0, 23.6])
                .unwrap(),
            Some(false)
        );
        assert_eq!(
            data.vismesh_segment_clear(a001_vis, [0.0, 23.6], [0.2, 39.5])
                .unwrap(),
            Some(true)
        );

        // Verify C001 Brawl vismesh terrain occlusion across center divider vs open lane.
        let c001_vis = "build://Environment/C001/C001_visMesh.navmesh";
        assert_eq!(
            data.vismesh_segment_clear(c001_vis, [-10.0, 4.0], [10.0, 4.0])
                .unwrap(),
            Some(true)
        );
        assert_eq!(
            data.vismesh_segment_clear(c001_vis, [-20.0, -14.0], [0.0, -14.0])
                .unwrap(),
            Some(false)
        );

        let camps: Vec<_> = data.placed_camps(data.solo().unwrap()).collect();
        assert_eq!(camps.len(), 14);
        assert!(camps.iter().all(|camp| {
            camp.definition
                .local_spawns
                .iter()
                .all(|spawn| camp.spawn_position(spawn).is_some())
        }));
        let asset = data.meshes.values().next().unwrap();
        let mut header = asset.info.detour_header.clone();
        header.origin_xyz[0] += 1.;
        assert!(NavMesh::check_index(asset.bytes, &header).is_err());
    }
}
