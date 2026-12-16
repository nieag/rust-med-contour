use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{BuildHasherDefault, Hasher};

use glam::{DVec3, Vec3};
use med_core::{PlaneFrame, Result};

use crate::contour::ContourSet;
use crate::mesh::TriangleMesh;
use crate::types::BooleanOp;

const BRICK_DIM: usize = 8;
const BRICK_VOXELS: usize = BRICK_DIM * BRICK_DIM * BRICK_DIM;
const TILE_DIM: usize = BRICK_DIM + 1;
const TILE_VOXELS: usize = TILE_DIM * TILE_DIM * TILE_DIM;

const CUBE_EDGES: [(usize, usize); 12] = [
    (0, 1),
    (2, 3),
    (4, 5),
    (6, 7),
    (0, 2),
    (1, 3),
    (4, 6),
    (5, 7),
    (0, 4),
    (1, 5),
    (2, 6),
    (3, 7),
];

/// 2D footprint of an oblique or orthogonal planar edit slab.
#[derive(Debug, Clone, Copy)]
pub enum SlabShape2D<'a> {
    Capsule {
        a_uv: [f64; 2],
        b_uv: [f64; 2],
        radius_mm: f64,
    },
    Polygon(&'a [[f64; 2]]),
}

/// Inputs for extruding a 2D capsule or polygon on `frame` into a 3D slab and booleaning it with a mesh.
#[derive(Debug, Clone, Copy)]
pub struct ObliqueSlabCsgInput<'a> {
    pub frame: &'a PlaneFrame,
    pub shape: SlabShape2D<'a>,
    pub half_thickness_mm: f64,
    pub erase: bool,
    pub detail_mm: f64,
}

#[derive(Debug, Clone)]
enum BrickData {
    SolidInside,
    NarrowBand(Box<[f32; BRICK_VOXELS]>),
}

#[derive(Debug, Clone)]
struct BrickVertChunk {
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    cell_to_local: Box<[u16; BRICK_VOXELS]>,
}

#[derive(Debug, Clone, Default)]
struct BrickQuadChunk {
    internal_tris: Vec<[u16; 3]>,
    boundary_tris: Vec<[(u8, u16); 3]>,
    signed_vol6_mm3: f64,
    area_mm2: f64,
}

/// Untouched disconnected mesh components isolated from the brushed region.
#[derive(Debug, Clone, Default)]
struct UntouchedPart {
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    indices: Vec<u32>,
    bbox: Option<([f64; 3], [f64; 3])>,
    signed_vol6_mm3: f64,
    area_mm2: f64,
}

/// Fast non-cryptographic multiplicative hasher for integer brick coordinates.
#[derive(Default)]
struct CoordHasher(u64);

impl Hasher for CoordHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ b as u64).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
    }

    #[inline]
    fn write_i32(&mut self, i: i32) {
        self.0 = (self.0 ^ (i as u32 as u64)).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

type BrickMap<V> = HashMap<[i32; 3], V, BuildHasherDefault<CoordHasher>>;
type XyBrickMap<V> = HashMap<[i32; 2], V, BuildHasherDefault<CoordHasher>>;

/// Persistent world-LPS sparse `8x8x8` narrow-band SDF brick grid with incremental Surface Nets chunks.
#[derive(Debug, Clone)]
pub struct SparseSdfGrid {
    pub spacing_mm: f64,
    pub band_limit: f32,
    bricks: BrickMap<BrickData>,
    brick_verts: BTreeMap<[i32; 3], BrickVertChunk>,
    brick_quads: BTreeMap<[i32; 3], BrickQuadChunk>,
    untouched: UntouchedPart,
}

#[derive(Debug, Clone, Copy)]
pub struct SparseBrickCounts {
    pub narrow_band_bricks: usize,
    pub solid_inside_bricks: usize,
}

#[derive(Clone, Copy)]
struct SlabBoundsUv {
    cu_min: f64,
    cu_max: f64,
    cv_min: f64,
    cv_max: f64,
    half_t: f64,
}

#[derive(Clone, Copy)]
struct Seg2D {
    ax: f64,
    ay: f64,
    bx: f64,
    by: f64,
    min_x: f64,
    max_x: f64,
    min_y: f64,
    max_y: f64,
}

#[derive(Clone, Copy)]
struct SubBinGrid {
    bin_shift: u32,
    sub_x0: i32,
    sub_y0: i32,
    nx: usize,
    ny: usize,
}

struct XyTriBins {
    grid: SubBinGrid,
    offsets: Vec<usize>,
    tri_ids: Vec<u32>,
}

#[derive(Clone, Copy)]
struct ClosestEntry {
    dist_sq: f32,
    pt: [f32; 3],
    valid: bool,
}

impl Default for ClosestEntry {
    fn default() -> Self {
        Self {
            dist_sq: f32::INFINITY,
            pt: [0.0; 3],
            valid: false,
        }
    }
}

/// Snaps a requested per-ROI detail spacing cleanly to `0.05 mm` steps within `[0.25, 3.0] mm`.
pub fn snap_detail_mm(detail_mm: f64) -> f64 {
    let clamped = if detail_mm.is_finite() {
        detail_mm.clamp(0.25, 3.0)
    } else {
        0.75
    };
    ((clamped * 20.0).round() / 20.0).clamp(0.25, 3.0)
}

impl SparseSdfGrid {
    /// Creates an empty sparse brick grid at `detail_mm` resolution.
    pub fn empty(detail_mm: f64) -> Self {
        let h = snap_detail_mm(detail_mm);
        let band_limit = (6.0 * h as f32).max(8.0);
        Self {
            spacing_mm: h,
            band_limit,
            bricks: BrickMap::default(),
            brick_verts: BTreeMap::new(),
            brick_quads: BTreeMap::new(),
            untouched: UntouchedPart::default(),
        }
    }

    /// Returns counts of materialized narrow-band and compact solid-inside bricks.
    pub fn brick_counts(&self) -> SparseBrickCounts {
        let mut narrow_band_bricks = 0usize;
        let mut solid_inside_bricks = 0usize;
        for b in self.bricks.values() {
            match b {
                BrickData::NarrowBand(_) => narrow_band_bricks += 1,
                BrickData::SolidInside => solid_inside_bricks += 1,
            }
        }
        SparseBrickCounts {
            narrow_band_bricks,
            solid_inside_bricks,
        }
    }

    /// Builds a sparse brick SDF grid directly from a closed `TriangleMesh`.
    pub fn from_mesh(mesh: &TriangleMesh, detail_mm: f64) -> Self {
        let (grid, _) =
            Self::from_mesh_internal(mesh, detail_mm, false, true, UntouchedPart::default());
        grid
    }

    fn from_mesh_internal(
        mesh: &TriangleMesh,
        detail_mm: f64,
        record_closest: bool,
        build_surface: bool,
        untouched: UntouchedPart,
    ) -> (Self, BrickMap<Box<[ClosestEntry; BRICK_VOXELS]>>) {
        let mut grid = Self::empty(detail_mm);
        grid.untouched = untouched;
        let mut closest_map: BrickMap<Box<[ClosestEntry; BRICK_VOXELS]>> = BrickMap::default();
        if mesh.is_empty() {
            return (grid, closest_map);
        }

        let h = grid.spacing_mm;
        let h32 = h as f32;
        let band_cells = if record_closest { 2_i32 } else { 1_i32 };
        let init_dist_sq = if record_closest {
            (2.0 * h32).powi(2)
        } else {
            (1.75 * h32).powi(2)
        };
        let band_limit = grid.band_limit;

        let mut dist_bricks = if record_closest {
            fill_dist_bricks_map(mesh, h, band_cells, init_dist_sq, Some(&mut closest_map))
        } else {
            fill_dist_bricks_fast(mesh, h, band_cells, init_dist_sq)
        };

        let xy_bins = build_xy_tri_bins(mesh, h);
        let mut nb_by_xy: XyBrickMap<Vec<i32>> = XyBrickMap::default();
        let mut min_bx = i32::MAX;
        let mut max_bx = i32::MIN;
        let mut min_by = i32::MAX;
        let mut max_by = i32::MIN;
        for &[bx, by, bz] in dist_bricks.keys() {
            nb_by_xy.entry([bx, by]).or_default().push(bz);
            min_bx = min_bx.min(bx);
            max_bx = max_bx.max(bx);
            min_by = min_by.min(by);
            max_by = max_by.max(by);
        }

        if min_bx <= max_bx && min_by <= max_by {
            let mut scratch = ZColumnScratch::default();

            for by in min_by..=max_by {
                for bx in min_bx..=max_bx {
                    let nb_zs = nb_by_xy.get(&[bx, by]);
                    let has_nb = nb_zs.is_some();

                    let mut nb_set: Vec<i32> = nb_zs.cloned().unwrap_or_default();
                    nb_set.sort_unstable();

                    if has_nb {
                        let mut col_bricks: Vec<(i32, Box<[f32; BRICK_VOXELS]>)> =
                            Vec::with_capacity(nb_set.len());
                        for &bz in &nb_set {
                            if let Some(arr) = dist_bricks.remove(&[bx, by, bz]) {
                                col_bricks.push((bz, arr));
                            }
                        }

                        for ly in 0..BRICK_DIM {
                            let gy = by * 8 + ly as i32;
                            for lx in 0..BRICK_DIM {
                                let gx = bx * 8 + lx as i32;
                                cast_z_column_spans(mesh, &xy_bins, h, gx, gy, &mut scratch);

                                for (bz, arr) in &mut col_bricks {
                                    for lz in 0..BRICK_DIM {
                                        let gz = *bz * 8 + lz as i32;
                                        let lidx = lx + ly * BRICK_DIM + lz * 64;
                                        let d2 = arr[lidx];
                                        let dist = if d2 < init_dist_sq {
                                            d2.sqrt()
                                        } else {
                                            band_limit
                                        };
                                        let inside = z_in_spans(gz, &scratch.spans);
                                        const SURFACE_EPS: f32 = 1e-4;
                                        let signed_dist = dist.max(SURFACE_EPS);
                                        arr[lidx] = if inside { -signed_dist } else { signed_dist };
                                    }
                                }

                                if lx == 0 && ly == 0 && !scratch.spans.is_empty() {
                                    mark_interior_bricks_along_column(
                                        &mut grid.bricks,
                                        bx,
                                        by,
                                        &nb_set,
                                        &scratch.spans,
                                    );
                                }
                            }
                        }

                        for (bz, arr) in col_bricks {
                            let key = [bx, by, bz];
                            grid.bricks.insert(key, BrickData::NarrowBand(arr));
                            compact_brick(&mut grid.bricks, key, band_limit);
                        }
                    } else {
                        let gx = bx * 8;
                        let gy = by * 8;
                        cast_z_column_spans(mesh, &xy_bins, h, gx, gy, &mut scratch);
                        if !scratch.spans.is_empty() {
                            mark_interior_bricks_along_column(
                                &mut grid.bricks,
                                bx,
                                by,
                                &nb_set,
                                &scratch.spans,
                            );
                        }
                    }
                }
            }
        }

        if build_surface {
            grid.rebuild_all_surface_bricks();
        }
        (grid, closest_map)
    }

    fn fill_tile_9x9x9(&self, b: [i32; 3], tile: &mut [f32; TILE_VOXELS]) -> (bool, bool) {
        let b000 = self.bricks.get(&b);
        let b100 = self.bricks.get(&[b[0] + 1, b[1], b[2]]);
        let b010 = self.bricks.get(&[b[0], b[1] + 1, b[2]]);
        let b110 = self.bricks.get(&[b[0] + 1, b[1] + 1, b[2]]);
        let b001 = self.bricks.get(&[b[0], b[1], b[2] + 1]);
        let b101 = self.bricks.get(&[b[0] + 1, b[1], b[2] + 1]);
        let b011 = self.bricks.get(&[b[0], b[1] + 1, b[2] + 1]);
        let b111 = self.bricks.get(&[b[0] + 1, b[1] + 1, b[2] + 1]);

        let octants = [b000, b100, b010, b110, b001, b101, b011, b111];
        let mut has_neg = false;
        let mut has_pos = false;
        for opt in octants {
            match opt {
                Some(BrickData::SolidInside) => has_neg = true,
                Some(BrickData::NarrowBand(_)) => {
                    has_neg = true;
                    has_pos = true;
                }
                None => has_pos = true,
            }
        }
        if !has_neg || !has_pos {
            return (has_neg, has_pos);
        }

        let val_from = |opt: Option<&BrickData>, lx: usize, ly: usize, lz: usize| -> f32 {
            match opt {
                Some(BrickData::SolidInside) => -self.band_limit,
                Some(BrickData::NarrowBand(arr)) => arr[lx + ly * BRICK_DIM + lz * 64],
                None => self.band_limit,
            }
        };

        has_neg = false;
        has_pos = false;
        for lz in 0..TILE_DIM {
            let dz = usize::from(lz == 8);
            let oz = lz & 7;
            let z_tile = lz * 81;
            for ly in 0..TILE_DIM {
                let dy = usize::from(ly == 8);
                let oy = ly & 7;
                let y_tile = z_tile + ly * TILE_DIM;
                for lx in 0..TILE_DIM {
                    let dx = usize::from(lx == 8);
                    let ox = lx & 7;
                    let oct = octants[dx + dy * 2 + dz * 4];
                    let v = val_from(oct, ox, oy, oz);
                    if v < 0.0 {
                        has_neg = true;
                    } else {
                        has_pos = true;
                    }
                    tile[y_tile + lx] = v;
                }
            }
        }
        (has_neg, has_pos)
    }

    fn rebuild_all_surface_bricks(&mut self) {
        self.brick_verts.clear();
        self.brick_quads.clear();
        let mut candidates = BTreeSet::new();
        for &b in self.bricks.keys() {
            for dz in -1..=0_i32 {
                for dy in -1..=0_i32 {
                    for dx in -1..=0_i32 {
                        candidates.insert([b[0] + dx, b[1] + dy, b[2] + dz]);
                    }
                }
            }
        }
        let mut tile = [0.0_f32; TILE_VOXELS];
        for b in &candidates {
            self.rebuild_vert_brick(*b, &mut tile);
        }
        for b in &candidates {
            self.rebuild_quad_brick(*b);
        }
    }

    fn rebuild_dirty_surface_bricks(&mut self, g_min: [i32; 3], g_max: [i32; 3]) {
        let vbx0 = (g_min[0] - 1).div_euclid(8);
        let vbx1 = g_max[0].div_euclid(8);
        let vby0 = (g_min[1] - 1).div_euclid(8);
        let vby1 = g_max[1].div_euclid(8);
        let vbz0 = (g_min[2] - 1).div_euclid(8);
        let vbz1 = g_max[2].div_euclid(8);

        let mut tile = [0.0_f32; TILE_VOXELS];
        for bz in vbz0..=vbz1 {
            for by in vby0..=vby1 {
                for bx in vbx0..=vbx1 {
                    self.rebuild_vert_brick([bx, by, bz], &mut tile);
                }
            }
        }

        for bz in vbz0..=(vbz1 + 1) {
            for by in vby0..=(vby1 + 1) {
                for bx in vbx0..=(vbx1 + 1) {
                    self.rebuild_quad_brick([bx, by, bz]);
                }
            }
        }
    }

    fn rebuild_vert_brick(&mut self, b: [i32; 3], tile: &mut [f32; TILE_VOXELS]) {
        let (has_neg, has_pos) = self.fill_tile_9x9x9(b, tile);
        if !has_neg || !has_pos {
            self.brick_verts.remove(&b);
            return;
        }

        let h = self.spacing_mm;
        let gx_base = (b[0] * 8) as f64;
        let gy_base = (b[1] * 8) as f64;
        let gz_base = (b[2] * 8) as f64;

        let mut positions = Vec::new();
        let mut normals = Vec::new();
        let mut cell_to_local = Box::new([u16::MAX; BRICK_VOXELS]);

        for lz in 0..BRICK_DIM {
            let z0 = lz * 81;
            let z1 = z0 + 81;
            for ly in 0..BRICK_DIM {
                let y00 = z0 + ly * TILE_DIM;
                let y10 = y00 + TILE_DIM;
                let y01 = z1 + ly * TILE_DIM;
                let y11 = y01 + TILE_DIM;
                let c_row = lz * 64 + ly * BRICK_DIM;
                for lx in 0..BRICK_DIM {
                    let vals = [
                        tile[y00 + lx],
                        tile[y00 + lx + 1],
                        tile[y10 + lx],
                        tile[y10 + lx + 1],
                        tile[y01 + lx],
                        tile[y01 + lx + 1],
                        tile[y11 + lx],
                        tile[y11 + lx + 1],
                    ];
                    let mut mask_bits = 0u8;
                    for (c, &v) in vals.iter().enumerate() {
                        if v < 0.0 {
                            mask_bits |= 1 << c;
                        }
                    }
                    if mask_bits == 0 || mask_bits == 255 {
                        continue;
                    }

                    let mut sum = [0.0_f64; 3];
                    let mut crossings = 0usize;
                    for &(ca, cb) in &CUBE_EDGES {
                        let ia = vals[ca] < 0.0;
                        let ib = vals[cb] < 0.0;
                        if ia != ib {
                            let va = vals[ca];
                            let vb = vals[cb];
                            let denom = va - vb;
                            let t = if denom.abs() > 1e-12 {
                                (va / denom).clamp(0.0, 1.0) as f64
                            } else {
                                0.5
                            };
                            let ax = (ca & 1) as f64;
                            let ay = ((ca >> 1) & 1) as f64;
                            let az = ((ca >> 2) & 1) as f64;
                            let bx = (cb & 1) as f64;
                            let by = ((cb >> 1) & 1) as f64;
                            let bz = ((cb >> 2) & 1) as f64;
                            sum[0] += ax + t * (bx - ax);
                            sum[1] += ay + t * (by - ay);
                            sum[2] += az + t * (bz - az);
                            crossings += 1;
                        }
                    }
                    if crossings == 0 {
                        continue;
                    }
                    let inv = 1.0 / crossings as f64;
                    let mut u = sum[0] * inv;
                    let mut v = sum[1] * inv;
                    let mut w = sum[2] * inv;
                    let norm = project_to_trilinear_zero(&vals, &mut u, &mut v, &mut w);
                    let pos = [
                        ((gx_base + lx as f64 + u) * h) as f32,
                        ((gy_base + ly as f64 + v) * h) as f32,
                        ((gz_base + lz as f64 + w) * h) as f32,
                    ];
                    let local_id = positions.len() as u16;
                    positions.push(pos);
                    normals.push(norm);
                    cell_to_local[c_row + lx] = local_id;
                }
            }
        }

        if positions.is_empty() {
            self.brick_verts.remove(&b);
        } else {
            self.brick_verts.insert(
                b,
                BrickVertChunk {
                    positions,
                    normals,
                    cell_to_local,
                },
            );
        }
    }

    fn rebuild_quad_brick(&mut self, b: [i32; 3]) {
        let Some(v_self) = self.brick_verts.get(&b) else {
            self.brick_quads.remove(&b);
            return;
        };

        let n_000 = Some(v_self);
        let n_100 = self.brick_verts.get(&[b[0] - 1, b[1], b[2]]);
        let n_010 = self.brick_verts.get(&[b[0], b[1] - 1, b[2]]);
        let n_110 = self.brick_verts.get(&[b[0] - 1, b[1] - 1, b[2]]);
        let n_001 = self.brick_verts.get(&[b[0], b[1], b[2] - 1]);
        let n_101 = self.brick_verts.get(&[b[0] - 1, b[1], b[2] - 1]);
        let n_011 = self.brick_verts.get(&[b[0], b[1] - 1, b[2] - 1]);
        let neg_chunks = [n_000, n_100, n_010, n_110, n_001, n_101, n_011, None];

        let lookup_cell = |lx: isize, ly: isize, lz: isize| -> Option<(u8, u16)> {
            let dx = usize::from(lx < 0);
            let dy = usize::from(ly < 0);
            let dz = usize::from(lz < 0);
            let code = (dx | (dy << 1) | (dz << 2)) as u8;
            let chunk = neg_chunks[code as usize]?;
            let ox = lx.rem_euclid(8) as usize;
            let oy = ly.rem_euclid(8) as usize;
            let oz = lz.rem_euclid(8) as usize;
            let local_id = chunk.cell_to_local[ox + oy * BRICK_DIM + oz * 64];
            if local_id == u16::MAX {
                None
            } else {
                Some((code, local_id))
            }
        };

        let b_self = self.bricks.get(&b);
        let b_px = self.bricks.get(&[b[0] + 1, b[1], b[2]]);
        let b_py = self.bricks.get(&[b[0], b[1] + 1, b[2]]);
        let b_pz = self.bricks.get(&[b[0], b[1], b[2] + 1]);

        let sample_local = |opt: Option<&BrickData>, lx: usize, ly: usize, lz: usize| -> f32 {
            match opt {
                Some(BrickData::SolidInside) => -self.band_limit,
                Some(BrickData::NarrowBand(arr)) => arr[lx + ly * BRICK_DIM + lz * 64],
                None => self.band_limit,
            }
        };

        let mut internal_tris = Vec::new();
        let mut boundary_tris = Vec::new();
        let mut signed_vol6_mm3 = 0.0_f64;
        let mut area_mm2 = 0.0_f64;
        let mut push_quad =
            |a: (u8, u16), vb: (u8, u16), c: (u8, u16), d: (u8, u16), flip: bool| {
                let tris = if !flip {
                    [[a, vb, c], [a, c, d]]
                } else {
                    [[a, c, vb], [a, d, c]]
                };
                for t in tris {
                    if let (Some(c0), Some(c1), Some(c2)) = (
                        neg_chunks[t[0].0 as usize],
                        neg_chunks[t[1].0 as usize],
                        neg_chunks[t[2].0 as usize],
                    ) && let (Some(&p0), Some(&p1), Some(&p2)) = (
                        c0.positions.get(t[0].1 as usize),
                        c1.positions.get(t[1].1 as usize),
                        c2.positions.get(t[2].1 as usize),
                    ) {
                        let v0 = DVec3::new(p0[0] as f64, p0[1] as f64, p0[2] as f64);
                        let v1 = DVec3::new(p1[0] as f64, p1[1] as f64, p1[2] as f64);
                        let v2 = DVec3::new(p2[0] as f64, p2[1] as f64, p2[2] as f64);
                        signed_vol6_mm3 += v0.dot(v1.cross(v2));
                        area_mm2 += 0.5 * (v1 - v0).cross(v2 - v0).length();
                    }
                    if t[0].0 == 0 && t[1].0 == 0 && t[2].0 == 0 {
                        internal_tris.push([t[0].1, t[1].1, t[2].1]);
                    } else {
                        boundary_tris.push(t);
                    }
                }
            };

        for lz in 0..BRICK_DIM {
            for ly in 0..BRICK_DIM {
                for lx in 0..BRICK_DIM {
                    let local_id = v_self.cell_to_local[lx + ly * BRICK_DIM + lz * 64];
                    if local_id == u16::MAX {
                        continue;
                    }
                    let vc = (0u8, local_id);
                    let ix = lx as isize;
                    let iy = ly as isize;
                    let iz = lz as isize;
                    let s0 = sample_local(b_self, lx, ly, lz) < 0.0;

                    let sx1 = if lx + 1 < BRICK_DIM {
                        sample_local(b_self, lx + 1, ly, lz) < 0.0
                    } else {
                        sample_local(b_px, 0, ly, lz) < 0.0
                    };
                    if s0 != sx1
                        && let Some(va) = lookup_cell(ix, iy - 1, iz - 1)
                        && let Some(vb) = lookup_cell(ix, iy, iz - 1)
                        && let Some(vd) = lookup_cell(ix, iy - 1, iz)
                    {
                        push_quad(va, vb, vc, vd, !s0);
                    }

                    let sy1 = if ly + 1 < BRICK_DIM {
                        sample_local(b_self, lx, ly + 1, lz) < 0.0
                    } else {
                        sample_local(b_py, lx, 0, lz) < 0.0
                    };
                    if s0 != sy1
                        && let Some(va) = lookup_cell(ix - 1, iy, iz - 1)
                        && let Some(vb) = lookup_cell(ix - 1, iy, iz)
                        && let Some(vd) = lookup_cell(ix, iy, iz - 1)
                    {
                        push_quad(va, vb, vc, vd, !s0);
                    }

                    let sz1 = if lz + 1 < BRICK_DIM {
                        sample_local(b_self, lx, ly, lz + 1) < 0.0
                    } else {
                        sample_local(b_pz, lx, ly, 0) < 0.0
                    };
                    if s0 != sz1
                        && let Some(va) = lookup_cell(ix - 1, iy - 1, iz)
                        && let Some(vb) = lookup_cell(ix, iy - 1, iz)
                        && let Some(vd) = lookup_cell(ix - 1, iy, iz)
                    {
                        push_quad(va, vb, vc, vd, !s0);
                    }
                }
            }
        }

        if internal_tris.is_empty() && boundary_tris.is_empty() {
            self.brick_quads.remove(&b);
        } else {
            self.brick_quads.insert(
                b,
                BrickQuadChunk {
                    internal_tris,
                    boundary_tris,
                    signed_vol6_mm3,
                    area_mm2,
                },
            );
        }
    }

    /// Returns `(volume_cc, triangle_count, surface_area_cm2)` directly from cached brick stats.
    pub fn cached_metrics(&self) -> (f64, usize, f64) {
        let mut vol6 = self.untouched.signed_vol6_mm3;
        let mut area_mm2 = self.untouched.area_mm2;
        let mut tris = self.untouched.indices.len() / 3;
        for qc in self.brick_quads.values() {
            vol6 += qc.signed_vol6_mm3;
            area_mm2 += qc.area_mm2;
            tris += qc.internal_tris.len() + qc.boundary_tris.len();
        }
        ((vol6 / 6.0).abs() / 1000.0, tris, area_mm2 / 100.0)
    }

    /// Flattens cached per-brick Surface Nets chunks and untouched components into a `TriangleMesh`.
    pub fn extract_mesh(&self) -> TriangleMesh {
        let mut total_verts = self.untouched.positions.len();
        let mut brick_bases: BrickMap<u32> =
            BrickMap::with_capacity_and_hasher(self.brick_verts.len(), Default::default());
        for (&b, vc) in &self.brick_verts {
            brick_bases.insert(b, total_verts as u32);
            total_verts += vc.positions.len();
        }
        if total_verts == 0 {
            return TriangleMesh::default();
        }

        let mut total_indices = self.untouched.indices.len();
        for qc in self.brick_quads.values() {
            total_indices += (qc.internal_tris.len() + qc.boundary_tris.len()) * 3;
        }

        let mut positions = Vec::with_capacity(total_verts);
        let mut normals = Vec::with_capacity(total_verts);
        let mut indices = Vec::with_capacity(total_indices);

        if !self.untouched.positions.is_empty() && !self.untouched.indices.is_empty() {
            positions.extend_from_slice(&self.untouched.positions);
            normals.extend_from_slice(&self.untouched.normals);
            indices.extend_from_slice(&self.untouched.indices);
        }

        for vc in self.brick_verts.values() {
            positions.extend_from_slice(&vc.positions);
            normals.extend_from_slice(&vc.normals);
        }

        for (&b, qc) in &self.brick_quads {
            let Some(&base_self) = brick_bases.get(&b) else {
                continue;
            };
            for &[a, vb, c] in &qc.internal_tris {
                indices.push(base_self + a as u32);
                indices.push(base_self + vb as u32);
                indices.push(base_self + c as u32);
            }
            if !qc.boundary_tris.is_empty() {
                let mut nb_bases = [u32::MAX; 8];
                nb_bases[0] = base_self;
                for (code, slot) in nb_bases.iter_mut().enumerate().skip(1) {
                    let nb = [
                        b[0] - i32::from(code & 1 != 0),
                        b[1] - i32::from(code & 2 != 0),
                        b[2] - i32::from(code & 4 != 0),
                    ];
                    if let Some(&base) = brick_bases.get(&nb) {
                        *slot = base;
                    }
                }
                for &[(ca, ia), (cb, ib), (cc, ic)] in &qc.boundary_tris {
                    let ba = nb_bases[ca as usize];
                    let bb = nb_bases[cb as usize];
                    let bc = nb_bases[cc as usize];
                    if ba != u32::MAX && bb != u32::MAX && bc != u32::MAX {
                        indices.push(ba + ia as u32);
                        indices.push(bb + ib as u32);
                        indices.push(bc + ic as u32);
                    }
                }
            }
        }

        if positions.is_empty() || indices.len() < 3 {
            TriangleMesh::default()
        } else {
            TriangleMesh {
                positions,
                normals,
                indices,
            }
        }
    }

    fn apply_slab(&mut self, input: &ObliqueSlabCsgInput<'_>, bounds: SlabBoundsUv) {
        if let Some((dirty_gmin, dirty_gmax)) = self.apply_slab_bricks(input, bounds) {
            self.rebuild_dirty_surface_bricks(dirty_gmin, dirty_gmax);
        }
    }

    fn apply_slab_bricks(
        &mut self,
        input: &ObliqueSlabCsgInput<'_>,
        bounds: SlabBoundsUv,
    ) -> Option<([i32; 3], [i32; 3])> {
        let h = self.spacing_mm;
        let inv_h = 1.0 / h;
        let slab_pad = bounds.half_t + 2.5 * h;
        let (slab_min, slab_max) = slab_lps_aabb(
            input.frame,
            bounds.cu_min,
            bounds.cu_max,
            bounds.cv_min,
            bounds.cv_max,
            slab_pad,
        );

        let gx_lo = (slab_min[0] * inv_h).floor() as i32;
        let gx_hi = (slab_max[0] * inv_h).ceil() as i32;
        let gy_lo = (slab_min[1] * inv_h).floor() as i32;
        let gy_hi = (slab_max[1] * inv_h).ceil() as i32;
        let gz_lo = (slab_min[2] * inv_h).floor() as i32;
        let gz_hi = (slab_max[2] * inv_h).ceil() as i32;

        let bx_lo = gx_lo.div_euclid(8);
        let bx_hi = gx_hi.div_euclid(8);
        let by_lo = gy_lo.div_euclid(8);
        let by_hi = gy_hi.div_euclid(8);
        let bz_lo = gz_lo.div_euclid(8);
        let bz_hi = gz_hi.div_euclid(8);

        let poly_segs = match input.shape {
            SlabShape2D::Polygon(pts) => Some(build_polygon_segs(pts)),
            SlabShape2D::Capsule { .. } => None,
        };
        let half_t32 = bounds.half_t as f32;
        let u_lo = bounds.cu_min - slab_pad;
        let u_hi = bounds.cu_max + slab_pad;
        let v_lo = bounds.cv_min - slab_pad;
        let v_hi = bounds.cv_max + slab_pad;

        let frame_o = DVec3::from(input.frame.origin_lps);
        let frame_u = DVec3::from(input.frame.u_axis);
        let frame_v = DVec3::from(input.frame.v_axis);
        let frame_n = DVec3::from(input.frame.normal);
        let band_limit = self.band_limit;
        let erase = input.erase;

        let mut dirty_gmin = [i32::MAX; 3];
        let mut dirty_gmax = [i32::MIN; 3];
        let mut any_changed = false;

        for bz in bz_lo..=bz_hi {
            let z0 = (bz * 8).max(gz_lo);
            let z1 = (bz * 8 + 7).min(gz_hi);
            for by in by_lo..=by_hi {
                let y0 = (by * 8).max(gy_lo);
                let y1 = (by * 8 + 7).min(gy_hi);
                for bx in bx_lo..=bx_hi {
                    let x0 = (bx * 8).max(gx_lo);
                    let x1 = (bx * 8 + 7).min(gx_hi);
                    let key = [bx, by, bz];

                    let mut init_val = band_limit;
                    let mut is_narrow = false;
                    match self.bricks.get(&key) {
                        Some(BrickData::SolidInside) => {
                            if !erase {
                                continue;
                            }
                            init_val = -band_limit;
                        }
                        Some(BrickData::NarrowBand(_)) => is_narrow = true,
                        None => {
                            if erase {
                                continue;
                            }
                        }
                    }

                    let brick_center = DVec3::new(
                        (bx as f64 * 8.0 + 3.5) * h,
                        (by as f64 * 8.0 + 3.5) * h,
                        (bz as f64 * 8.0 + 3.5) * h,
                    );
                    let brick_half_diag = 3.5 * h * 1.732_050_8 + 0.5 * h;
                    let rel_c = brick_center - frame_o;
                    if rel_c.dot(frame_n).abs() > slab_pad + brick_half_diag {
                        continue;
                    }
                    let cu_c = rel_c.dot(frame_u);
                    if cu_c < u_lo - brick_half_diag || cu_c > u_hi + brick_half_diag {
                        continue;
                    }
                    let cv_c = rel_c.dot(frame_v);
                    if cv_c < v_lo - brick_half_diag || cv_c > v_hi + brick_half_diag {
                        continue;
                    }

                    let slab_ctx = SlabBrickEval {
                        h,
                        bx,
                        by,
                        bz,
                        x_range: [x0, x1],
                        y_range: [y0, y1],
                        z_range: [z0, z1],
                        frame_o,
                        frame_u,
                        frame_v,
                        frame_n,
                        slab_pad,
                        u_bounds: [u_lo, u_hi],
                        v_bounds: [v_lo, v_hi],
                        half_t32,
                        shape: input.shape,
                        poly_segs: poly_segs.as_deref(),
                        erase,
                        band_limit,
                    };

                    if is_narrow {
                        let mut existing_changed = false;
                        if let Some(BrickData::NarrowBand(arr)) = self.bricks.get_mut(&key) {
                            existing_changed = apply_slab_to_existing_brick(
                                arr,
                                &slab_ctx,
                                &mut dirty_gmin,
                                &mut dirty_gmax,
                            );
                        }
                        if existing_changed {
                            any_changed = true;
                            compact_brick(&mut self.bricks, key, band_limit);
                        }
                    } else if let Some(arr) = apply_slab_to_uniform_brick(
                        init_val,
                        &slab_ctx,
                        &mut dirty_gmin,
                        &mut dirty_gmax,
                    ) {
                        any_changed = true;
                        self.bricks.insert(key, BrickData::NarrowBand(arr));
                        compact_brick(&mut self.bricks, key, band_limit);
                    }
                }
            }
        }

        any_changed.then_some((dirty_gmin, dirty_gmax))
    }

    fn apply_margin_internal(
        &mut self,
        margin_mm: f64,
        closest_map: &BrickMap<Box<[ClosestEntry; BRICK_VOXELS]>>,
    ) {
        if margin_mm.abs() < 1e-4 {
            return;
        }
        let h = self.spacing_mm;
        let h32 = h as f32;
        let band_limit = self.band_limit;
        let shell_radius_mm = margin_mm.abs() + band_limit as f64 + 2.0 * h;
        let brick_hops = (shell_radius_mm / (8.0 * h)).ceil() as i32 + 1;

        let nb_keys: Vec<[i32; 3]> = self
            .bricks
            .iter()
            .filter_map(|(&k, v)| matches!(v, BrickData::NarrowBand(_)).then_some(k))
            .collect();
        if nb_keys.is_empty() {
            return;
        }

        let mut shell_set: BTreeSet<[i32; 3]> = BTreeSet::new();
        for &[bx, by, bz] in &nb_keys {
            for dz in -brick_hops..=brick_hops {
                for dy in -brick_hops..=brick_hops {
                    for dx in -brick_hops..=brick_hops {
                        let cand = [bx + dx, by + dy, bz + dz];
                        if margin_mm > 0.0 {
                            if !matches!(self.bricks.get(&cand), Some(BrickData::SolidInside)) {
                                shell_set.insert(cand);
                            }
                        } else if self.bricks.contains_key(&cand) {
                            shell_set.insert(cand);
                        }
                    }
                }
            }
        }

        let mut shell_closest: BrickMap<Box<[ClosestEntry; BRICK_VOXELS]>> =
            BrickMap::with_capacity_and_hasher(shell_set.len(), Default::default());
        let mut shell_inside: BrickMap<Box<[bool; BRICK_VOXELS]>> =
            BrickMap::with_capacity_and_hasher(shell_set.len(), Default::default());

        for &b in &shell_set {
            let entries = closest_map
                .get(&b)
                .cloned()
                .unwrap_or_else(|| Box::new([ClosestEntry::default(); BRICK_VOXELS]));
            let inside_flags = match self.bricks.get(&b) {
                Some(BrickData::SolidInside) => Box::new([true; BRICK_VOXELS]),
                Some(BrickData::NarrowBand(arr)) => {
                    let mut flags = Box::new([false; BRICK_VOXELS]);
                    for i in 0..BRICK_VOXELS {
                        flags[i] = arr[i] < 0.0;
                    }
                    flags
                }
                None => Box::new([false; BRICK_VOXELS]),
            };
            shell_closest.insert(b, entries);
            shell_inside.insert(b, inside_flags);
        }

        let mut shell_vec: Vec<[i32; 3]> = shell_set.iter().copied().collect();
        let sweep_dirs: [[i32; 3]; 8] = [
            [1, 1, 1],
            [-1, 1, 1],
            [1, -1, 1],
            [-1, -1, 1],
            [1, 1, -1],
            [-1, 1, -1],
            [1, -1, -1],
            [-1, -1, -1],
        ];

        for _pass in 0..2 {
            for &dir in &sweep_dirs {
                shell_vec.sort_unstable_by(|a, b| {
                    let cz = (a[2] * dir[2]).cmp(&(b[2] * dir[2]));
                    let cy = (a[1] * dir[1]).cmp(&(b[1] * dir[1]));
                    let cx = (a[0] * dir[0]).cmp(&(b[0] * dir[0]));
                    cz.then(cy).then(cx)
                });

                for &b in &shell_vec {
                    let bx = b[0];
                    let by = b[1];
                    let bz = b[2];
                    let nb_x = shell_closest.get(&[bx - dir[0], by, bz]).cloned();
                    let nb_y = shell_closest.get(&[bx, by - dir[1], bz]).cloned();
                    let nb_z = shell_closest.get(&[bx, by, bz - dir[2]]).cloned();

                    let Some(cur) = shell_closest.get_mut(&b) else {
                        continue;
                    };

                    for k_step in 0..BRICK_DIM {
                        let lz = if dir[2] > 0 { k_step } else { 7 - k_step };
                        let pz = (bz * 8 + lz as i32) as f32 * h32;
                        for j_step in 0..BRICK_DIM {
                            let ly = if dir[1] > 0 { j_step } else { 7 - j_step };
                            let py = (by * 8 + ly as i32) as f32 * h32;
                            for i_step in 0..BRICK_DIM {
                                let lx = if dir[0] > 0 { i_step } else { 7 - i_step };
                                let px = (bx * 8 + lx as i32) as f32 * h32;
                                let p = Vec3::new(px, py, pz);
                                let lidx = lx + ly * BRICK_DIM + lz * 64;
                                let mut best = cur[lidx];

                                let nx = lx as i32 - dir[0];
                                if (0..8).contains(&nx) {
                                    let c = cur[nx as usize + ly * BRICK_DIM + lz * 64];
                                    if c.valid {
                                        let d2 = p.distance_squared(Vec3::from(c.pt));
                                        if d2 < best.dist_sq {
                                            best = ClosestEntry {
                                                dist_sq: d2,
                                                pt: c.pt,
                                                valid: true,
                                            };
                                        }
                                    }
                                } else if let Some(ref nb) = nb_x {
                                    let ox = nx.rem_euclid(8) as usize;
                                    let c = nb[ox + ly * BRICK_DIM + lz * 64];
                                    if c.valid {
                                        let d2 = p.distance_squared(Vec3::from(c.pt));
                                        if d2 < best.dist_sq {
                                            best = ClosestEntry {
                                                dist_sq: d2,
                                                pt: c.pt,
                                                valid: true,
                                            };
                                        }
                                    }
                                }

                                let ny = ly as i32 - dir[1];
                                if (0..8).contains(&ny) {
                                    let c = cur[lx + ny as usize * BRICK_DIM + lz * 64];
                                    if c.valid {
                                        let d2 = p.distance_squared(Vec3::from(c.pt));
                                        if d2 < best.dist_sq {
                                            best = ClosestEntry {
                                                dist_sq: d2,
                                                pt: c.pt,
                                                valid: true,
                                            };
                                        }
                                    }
                                } else if let Some(ref nb) = nb_y {
                                    let oy = ny.rem_euclid(8) as usize;
                                    let c = nb[lx + oy * BRICK_DIM + lz * 64];
                                    if c.valid {
                                        let d2 = p.distance_squared(Vec3::from(c.pt));
                                        if d2 < best.dist_sq {
                                            best = ClosestEntry {
                                                dist_sq: d2,
                                                pt: c.pt,
                                                valid: true,
                                            };
                                        }
                                    }
                                }

                                let nz = lz as i32 - dir[2];
                                if (0..8).contains(&nz) {
                                    let c = cur[lx + ly * BRICK_DIM + nz as usize * 64];
                                    if c.valid {
                                        let d2 = p.distance_squared(Vec3::from(c.pt));
                                        if d2 < best.dist_sq {
                                            best = ClosestEntry {
                                                dist_sq: d2,
                                                pt: c.pt,
                                                valid: true,
                                            };
                                        }
                                    }
                                } else if let Some(ref nb) = nb_z {
                                    let oz = nz.rem_euclid(8) as usize;
                                    let c = nb[lx + ly * BRICK_DIM + oz * 64];
                                    if c.valid {
                                        let d2 = p.distance_squared(Vec3::from(c.pt));
                                        if d2 < best.dist_sq {
                                            best = ClosestEntry {
                                                dist_sq: d2,
                                                pt: c.pt,
                                                valid: true,
                                            };
                                        }
                                    }
                                }

                                cur[lidx] = best;
                            }
                        }
                    }
                }
            }
        }

        let m32 = margin_mm as f32;
        let max_d = shell_radius_mm as f32;
        for &b in &shell_set {
            let Some(clos) = shell_closest.get(&b) else {
                continue;
            };
            let Some(ins) = shell_inside.get(&b) else {
                continue;
            };
            let mut next_arr = Box::new([band_limit; BRICK_VOXELS]);
            for i in 0..BRICK_VOXELS {
                let d = if clos[i].valid {
                    clos[i].dist_sq.sqrt()
                } else {
                    max_d
                };
                let signed = if ins[i] { -d } else { d };
                next_arr[i] = (signed - m32).clamp(-band_limit, band_limit);
            }
            self.bricks.insert(b, BrickData::NarrowBand(next_arr));
            compact_brick(&mut self.bricks, b, band_limit);
        }

        self.rebuild_all_surface_bricks();
    }

    fn boolean_with(&self, other: &Self, op: BooleanOp) -> Self {
        let mut out = Self::empty(self.spacing_mm);
        let bl = out.band_limit;

        let mut all_keys: BTreeSet<[i32; 3]> = self.bricks.keys().copied().collect();
        all_keys.extend(other.bricks.keys().copied());

        for key in all_keys {
            let va = self.bricks.get(&key);
            let vb = other.bricks.get(&key);
            let merged = match (va, vb, op) {
                (Some(BrickData::SolidInside), _, BooleanOp::Union)
                | (_, Some(BrickData::SolidInside), BooleanOp::Union) => {
                    Some(BrickData::SolidInside)
                }
                (Some(BrickData::SolidInside), None, BooleanOp::Subtract) => {
                    Some(BrickData::SolidInside)
                }
                (_, Some(BrickData::SolidInside), BooleanOp::Subtract) => None,
                (None, _, BooleanOp::Intersect) | (_, None, BooleanOp::Intersect) => None,
                (None, _, BooleanOp::Subtract) => None,
                (
                    Some(BrickData::SolidInside),
                    Some(BrickData::SolidInside),
                    BooleanOp::Intersect,
                ) => Some(BrickData::SolidInside),
                (None, Some(b), BooleanOp::Union) => Some(b.clone()),
                (Some(a), None, BooleanOp::Union) => Some(a.clone()),
                (Some(a), None, BooleanOp::Subtract) => Some(a.clone()),
                (a_opt, b_opt, _) => {
                    let mut arr = Box::new([bl; BRICK_VOXELS]);
                    for i in 0..BRICK_VOXELS {
                        let da = brick_sample(a_opt, i, bl);
                        let db = brick_sample(b_opt, i, bl);
                        let v = match op {
                            BooleanOp::Union => da.min(db),
                            BooleanOp::Intersect => da.max(db),
                            BooleanOp::Subtract => da.max(-db),
                        };
                        arr[i] = v.clamp(-bl, bl);
                    }
                    Some(BrickData::NarrowBand(arr))
                }
            };

            if let Some(bdata) = merged {
                out.bricks.insert(key, bdata);
                compact_brick(&mut out.bricks, key, bl);
            }
        }

        out.rebuild_all_surface_bricks();
        out
    }
}

#[inline]
fn brick_sample(opt: Option<&BrickData>, idx: usize, band_limit: f32) -> f32 {
    match opt {
        Some(BrickData::SolidInside) => -band_limit,
        Some(BrickData::NarrowBand(arr)) => arr[idx],
        None => band_limit,
    }
}

fn compact_brick(bricks: &mut BrickMap<BrickData>, key: [i32; 3], band_limit: f32) {
    let replace = match bricks.get(&key) {
        Some(BrickData::NarrowBand(arr)) => {
            let eps = 1e-4;
            let all_in = arr.iter().all(|&v| v <= -band_limit + eps);
            if all_in {
                Some(Some(BrickData::SolidInside))
            } else {
                let all_out = arr.iter().all(|&v| v >= band_limit - eps);
                if all_out { Some(None) } else { None }
            }
        }
        _ => None,
    };
    if let Some(next) = replace {
        match next {
            Some(b) => {
                bricks.insert(key, b);
            }
            None => {
                bricks.remove(&key);
            }
        }
    }
}

/// Applies continuous sparse-brick SDF isotropic margin (`margin_mm`) onto a `TriangleMesh`.
pub fn apply_sdf_margin_mm(
    mesh: &TriangleMesh,
    margin_mm: f64,
    detail_mm: f64,
) -> Result<(TriangleMesh, SparseSdfGrid)> {
    let (mut grid, closest) =
        SparseSdfGrid::from_mesh_internal(mesh, detail_mm, true, false, UntouchedPart::default());
    grid.apply_margin_internal(margin_mm, &closest);
    let out = grid.extract_mesh();
    Ok((out, grid))
}

/// Applies continuous sparse-brick SDF boolean operation between two `TriangleMesh` inputs.
pub fn apply_sdf_boolean_op(
    mesh_a: &TriangleMesh,
    mesh_b: &TriangleMesh,
    op: BooleanOp,
    detail_mm: f64,
) -> Result<(TriangleMesh, SparseSdfGrid)> {
    let detail = snap_detail_mm(detail_mm);
    let grid_a = SparseSdfGrid::from_mesh(mesh_a, detail);
    let grid_b = SparseSdfGrid::from_mesh(mesh_b, detail);
    let result_grid = grid_a.boolean_with(&grid_b, op);
    let out = result_grid.extract_mesh();
    Ok((out, result_grid))
}

/// Applies an oblique 2D brush/polygon slab CSG union or subtraction onto a 3D `TriangleMesh`
/// via sparse `8x8x8` narrow-band SDF bricks.
pub fn apply_oblique_slab_csg(
    mesh: &TriangleMesh,
    input: &ObliqueSlabCsgInput<'_>,
) -> Result<TriangleMesh> {
    let mut scratch = None;
    let (edited, _) = apply_oblique_slab_csg_cached(&mut scratch, mesh, input)?;
    Ok(edited)
}

/// Applies an oblique 2D brush/polygon slab CSG union or subtraction directly onto a `ContourSet`,
/// building a warm `SparseSdfGrid` in one pass without intermediate meshing.
pub fn apply_oblique_slab_csg_from_contour(
    contours: &ContourSet,
    geom: &med_core::VolumeGeometry,
    input: &ObliqueSlabCsgInput<'_>,
) -> Result<(TriangleMesh, SparseSdfGrid)> {
    let Some(bounds) = compute_slab_bounds(input) else {
        let grid = SparseSdfGrid::from_mesh(&TriangleMesh::default(), input.detail_mm);
        return Ok((TriangleMesh::default(), grid));
    };

    let basis = contours.effective_basis(geom);
    let sz = basis.slice_step_mm;
    type SlicePolyEntry = (i32, f64, Vec<Vec<[f64; 2]>>);
    let mut slice_entries: Vec<SlicePolyEntry> = Vec::new();
    let mut u_min = f64::INFINITY;
    let mut u_max = f64::NEG_INFINITY;
    let mut v_min = f64::INFINITY;
    let mut v_max = f64::NEG_INFINITY;

    for (&slice_k, polys) in &contours.slices {
        let mut slice_polys_uv: Vec<Vec<[f64; 2]>> = Vec::new();
        for poly in polys {
            if poly.points_lps.len() < 3 {
                continue;
            }
            let pts_uv: Vec<[f64; 2]> = poly
                .points_lps
                .iter()
                .map(|&lps| {
                    let [u, v] = basis.lps_to_uv(lps);
                    u_min = u_min.min(u);
                    u_max = u_max.max(u);
                    v_min = v_min.min(v);
                    v_max = v_max.max(v);
                    [u, v]
                })
                .collect();
            slice_polys_uv.push(pts_uv);
        }
        if !slice_polys_uv.is_empty() {
            slice_entries.push((slice_k, slice_k as f64 * sz, slice_polys_uv));
        }
    }

    let detail = snap_detail_mm(input.detail_mm);
    let mut grid = SparseSdfGrid::empty(detail);
    if slice_entries.is_empty() {
        if !input.erase {
            let _ = grid.apply_slab_bricks(input, bounds);
            grid.rebuild_all_surface_bricks();
        }
        let mesh = grid.extract_mesh();
        return Ok((mesh, grid));
    }

    let first_w = slice_entries[0].1;
    let last_w = slice_entries[slice_entries.len() - 1].1;
    let pad_xy = (2.0 * detail).max(2.5);
    let pad_z = sz.max(2.0 * detail);
    let u0 = u_min - pad_xy;
    let v0 = v_min - pad_xy;
    let w0 = first_w - pad_z;
    let w1 = last_w + pad_z;

    let lx_grid = ((((u_max + pad_xy) - u0) / detail).ceil() as usize + 1).max(3);
    let ly_grid = ((((v_max + pad_xy) - v0) / detail).ceil() as usize + 1).max(3);
    let u1 = u0 + (lx_grid - 1) as f64 * detail;
    let v1 = v0 + (ly_grid - 1) as f64 * detail;

    let mut slice_sdfs: Vec<Vec<f32>> = Vec::with_capacity(slice_entries.len());
    for (_, _, polys_uv) in &slice_entries {
        slice_sdfs.push(compute_slice_sdf_2d_raw(
            polys_uv, u0, v0, detail, lx_grid, ly_grid,
        ));
    }

    let basis_o = DVec3::from(basis.origin_lps);
    let basis_u = DVec3::from(basis.u_axis);
    let basis_v = DVec3::from(basis.v_axis);
    let basis_n = DVec3::from(basis.normal);
    let mut lps_min = [f64::INFINITY; 3];
    let mut lps_max = [f64::NEG_INFINITY; 3];
    for &uu in &[u0, u1] {
        for &vv in &[v0, v1] {
            for &ww in &[w0, w1] {
                let pt = (basis_o + basis_u * uu + basis_v * vv + basis_n * ww).to_array();
                for axis in 0..3 {
                    lps_min[axis] = lps_min[axis].min(pt[axis]);
                    lps_max[axis] = lps_max[axis].max(pt[axis]);
                }
            }
        }
    }

    let inv_h = 1.0 / detail;
    let gx_lo = (lps_min[0] * inv_h).floor() as i32 - 1;
    let gx_hi = (lps_max[0] * inv_h).ceil() as i32 + 1;
    let gy_lo = (lps_min[1] * inv_h).floor() as i32 - 1;
    let gy_hi = (lps_max[1] * inv_h).ceil() as i32 + 1;
    let gz_lo = (lps_min[2] * inv_h).floor() as i32 - 1;
    let gz_hi = (lps_max[2] * inv_h).ceil() as i32 + 1;

    let bx_lo = gx_lo.div_euclid(8);
    let bx_hi = gx_hi.div_euclid(8);
    let by_lo = gy_lo.div_euclid(8);
    let by_hi = gy_hi.div_euclid(8);
    let bz_lo = gz_lo.div_euclid(8);
    let bz_hi = gz_hi.div_euclid(8);

    let band_limit = grid.band_limit;
    let half_dz = (0.5 * sz) as f32;
    let sample_slice_2d = |s_idx: usize, u: f64, v: f64| -> f32 {
        let uc = u.clamp(u0, u1);
        let vc = v.clamp(v0, v1);
        let fx = ((uc - u0) * inv_h).clamp(0.0, (lx_grid - 1) as f64);
        let fy = ((vc - v0) * inv_h).clamp(0.0, (ly_grid - 1) as f64);
        let i0 = (fx.floor() as usize).min(lx_grid - 1);
        let j0 = (fy.floor() as usize).min(ly_grid - 1);
        let i1 = (i0 + 1).min(lx_grid - 1);
        let j1 = (j0 + 1).min(ly_grid - 1);
        let tx = (fx - i0 as f64) as f32;
        let ty = (fy - j0 as f64) as f32;
        let src = &slice_sdfs[s_idx];
        let s00 = src[i0 + j0 * lx_grid];
        let s10 = src[i1 + j0 * lx_grid];
        let s01 = src[i0 + j1 * lx_grid];
        let s11 = src[i1 + j1 * lx_grid];
        let s0 = s00 + tx * (s10 - s00);
        let s1 = s01 + tx * (s11 - s01);
        let base = s0 + ty * (s1 - s0);
        let du = u - uc;
        let dv = v - vc;
        if du == 0.0 && dv == 0.0 {
            base
        } else {
            base.max(0.0) + (du * du + dv * dv).sqrt() as f32
        }
    };

    const SURFACE_EPS: f32 = 1e-4;
    for bz in bz_lo..=bz_hi {
        for by in by_lo..=by_hi {
            for bx in bx_lo..=bx_hi {
                let mut arr = Box::new([band_limit; BRICK_VOXELS]);
                for lz in 0..BRICK_DIM {
                    let gz = bz * 8 + lz as i32;
                    let pz = gz as f64 * detail;
                    let z_base = lz * 64;
                    for ly in 0..BRICK_DIM {
                        let gy = by * 8 + ly as i32;
                        let py = gy as f64 * detail;
                        let row_base = z_base + ly * BRICK_DIM;
                        for lx in 0..BRICK_DIM {
                            let gx = bx * 8 + lx as i32;
                            let px = gx as f64 * detail;
                            let rel = DVec3::new(px, py, pz) - basis_o;
                            let u = rel.dot(basis_u);
                            let v = rel.dot(basis_v);
                            let w = rel.dot(basis_n);
                            let raw = if w <= first_w {
                                rounded_cap_sdf(
                                    sample_slice_2d(0, u, v),
                                    (first_w - w) as f32,
                                    half_dz,
                                )
                            } else if w >= last_w {
                                rounded_cap_sdf(
                                    sample_slice_2d(slice_sdfs.len() - 1, u, v),
                                    (w - last_w) as f32,
                                    half_dz,
                                )
                            } else {
                                let mut b = 1usize;
                                while b + 1 < slice_entries.len() && slice_entries[b].1 < w {
                                    b += 1;
                                }
                                let a = b - 1;
                                let ka = slice_entries[a].0;
                                let kb = slice_entries[b].0;
                                let wa = slice_entries[a].1;
                                let wb = slice_entries[b].1;
                                let sa = sample_slice_2d(a, u, v);
                                let sb = sample_slice_2d(b, u, v);
                                if kb == ka + 1 && (wb - wa).abs() > 1e-9 {
                                    let t = ((w - wa) / (wb - wa)).clamp(0.0, 1.0) as f32;
                                    (1.0 - t) * sa + t * sb
                                } else {
                                    let va = rounded_cap_sdf(sa, (w - wa) as f32, half_dz);
                                    let vb = rounded_cap_sdf(sb, (wb - w) as f32, half_dz);
                                    va.min(vb)
                                }
                            };
                            let clamped = raw.clamp(-band_limit, band_limit);
                            arr[row_base + lx] = if clamped < 0.0 {
                                clamped.min(-SURFACE_EPS)
                            } else {
                                clamped.max(SURFACE_EPS)
                            };
                        }
                    }
                }
                let key = [bx, by, bz];
                grid.bricks.insert(key, BrickData::NarrowBand(arr));
                compact_brick(&mut grid.bricks, key, band_limit);
            }
        }
    }

    let _ = grid.apply_slab_bricks(input, bounds);
    grid.rebuild_all_surface_bricks();
    let mesh = grid.extract_mesh();
    Ok((mesh, grid))
}

fn compute_slab_bounds(input: &ObliqueSlabCsgInput<'_>) -> Option<SlabBoundsUv> {
    let (cu_min, cu_max, cv_min, cv_max) = match input.shape {
        SlabShape2D::Capsule {
            a_uv,
            b_uv,
            radius_mm,
        } => {
            if radius_mm <= 0.1 {
                return None;
            }
            (
                a_uv[0].min(b_uv[0]) - radius_mm,
                a_uv[0].max(b_uv[0]) + radius_mm,
                a_uv[1].min(b_uv[1]) - radius_mm,
                a_uv[1].max(b_uv[1]) + radius_mm,
            )
        }
        SlabShape2D::Polygon(pts) => {
            if pts.len() < 3 {
                return None;
            }
            let mut u0 = f64::INFINITY;
            let mut u1 = f64::NEG_INFINITY;
            let mut v0 = f64::INFINITY;
            let mut v1 = f64::NEG_INFINITY;
            for &[u, v] in pts {
                u0 = u0.min(u);
                u1 = u1.max(u);
                v0 = v0.min(v);
                v1 = v1.max(v);
            }
            (u0, u1, v0, v1)
        }
    };
    Some(SlabBoundsUv {
        cu_min,
        cu_max,
        cv_min,
        cv_max,
        half_t: input.half_thickness_mm.max(0.35),
    })
}

/// Incremental version of [`apply_oblique_slab_csg`] reusing `SparseSdfGrid` bricks across strokes.
pub fn apply_oblique_slab_csg_cached(
    cache: &mut Option<SparseSdfGrid>,
    mesh: &TriangleMesh,
    input: &ObliqueSlabCsgInput<'_>,
) -> Result<(TriangleMesh, bool)> {
    let Some(bounds) = compute_slab_bounds(input) else {
        return Ok((mesh.clone(), cache.is_some()));
    };

    if mesh.is_empty() && input.erase {
        return Ok((TriangleMesh::default(), cache.is_some()));
    }

    let detail = snap_detail_mm(input.detail_mm);
    let cull_pad = bounds.half_t + 3.0;
    let (cull_min, cull_max) = slab_lps_aabb(
        input.frame,
        bounds.cu_min,
        bounds.cu_max,
        bounds.cv_min,
        bounds.cv_max,
        cull_pad,
    );

    if let Some(c) = cache.as_ref() {
        if (c.spacing_mm - detail).abs() > 1e-4 {
            *cache = None;
        } else if let Some((ub_min, ub_max)) = c.untouched.bbox {
            let overlaps =
                (0..3).all(|axis| ub_min[axis] <= cull_max[axis] && ub_max[axis] >= cull_min[axis]);
            if overlaps {
                *cache = None;
            }
        }
    }

    if let Some(c) = cache.as_mut() {
        c.apply_slab(input, bounds);
        let edited = c.extract_mesh();
        return Ok((edited, true));
    }

    let (active_mesh, untouched) = split_components_by_aabb(mesh, cull_min, cull_max);

    if active_mesh.is_empty() && input.erase {
        return Ok((mesh.clone(), false));
    }

    let (mut grid, _) =
        SparseSdfGrid::from_mesh_internal(&active_mesh, detail, false, false, untouched);
    let _ = grid.apply_slab_bricks(input, bounds);
    grid.rebuild_all_surface_bricks();
    let edited = grid.extract_mesh();
    *cache = Some(grid);
    Ok((edited, false))
}

fn build_xy_tri_bins(mesh: &TriangleMesh, h: f64) -> XyTriBins {
    let inv_h = 1.0 / h;
    let mut gx_min = i32::MAX;
    let mut gx_max = i32::MIN;
    let mut gy_min = i32::MAX;
    let mut gy_max = i32::MIN;
    for &p in &mesh.positions {
        let gx = (p[0] as f64 * inv_h).floor() as i32;
        let gy = (p[1] as f64 * inv_h).floor() as i32;
        gx_min = gx_min.min(gx);
        gx_max = gx_max.max(gx + 1);
        gy_min = gy_min.min(gy);
        gy_max = gy_max.max(gy + 1);
    }
    if gx_min > gx_max || gy_min > gy_max {
        return XyTriBins {
            grid: SubBinGrid {
                bin_shift: 0,
                sub_x0: 0,
                sub_y0: 0,
                nx: 0,
                ny: 0,
            },
            offsets: vec![0],
            tri_ids: Vec::new(),
        };
    }
    let bin_shift = if (gx_max - gx_min) <= 256 && (gy_max - gy_min) <= 256 {
        0
    } else {
        1
    };
    let sub_x0 = gx_min >> bin_shift;
    let sub_x1 = gx_max >> bin_shift;
    let sub_y0 = gy_min >> bin_shift;
    let sub_y1 = gy_max >> bin_shift;
    let nx = (sub_x1 - sub_x0 + 1) as usize;
    let ny = (sub_y1 - sub_y0 + 1) as usize;
    let bin_count = nx * ny;
    let mut counts = vec![0u32; bin_count];
    let n_verts = mesh.positions.len();
    let tri_count = mesh.triangle_count();

    for t_idx in 0..tri_count {
        let i0 = mesh.indices[t_idx * 3] as usize;
        let i1 = mesh.indices[t_idx * 3 + 1] as usize;
        let i2 = mesh.indices[t_idx * 3 + 2] as usize;
        if i0 >= n_verts || i1 >= n_verts || i2 >= n_verts {
            continue;
        }
        let a = mesh.positions[i0];
        let b = mesh.positions[i1];
        let c = mesh.positions[i2];
        let sx_lo =
            ((a[0].min(b[0]).min(c[0]) as f64 * inv_h).floor() as i32 >> bin_shift).max(sub_x0);
        let sx_hi =
            ((a[0].max(b[0]).max(c[0]) as f64 * inv_h).ceil() as i32 >> bin_shift).min(sub_x1);
        let sy_lo =
            ((a[1].min(b[1]).min(c[1]) as f64 * inv_h).floor() as i32 >> bin_shift).max(sub_y0);
        let sy_hi =
            ((a[1].max(b[1]).max(c[1]) as f64 * inv_h).ceil() as i32 >> bin_shift).min(sub_y1);
        if sx_hi < sx_lo || sy_hi < sy_lo {
            continue;
        }
        for sy in sy_lo..=sy_hi {
            let row = (sy - sub_y0) as usize * nx;
            for sx in sx_lo..=sx_hi {
                counts[row + (sx - sub_x0) as usize] += 1;
            }
        }
    }

    let mut offsets = Vec::with_capacity(bin_count + 1);
    offsets.push(0usize);
    let mut total_refs = 0usize;
    for &c in &counts {
        total_refs += c as usize;
        offsets.push(total_refs);
    }

    let mut cursors = offsets[..bin_count].to_vec();
    let mut tri_ids = vec![0u32; total_refs];
    for t_idx in 0..tri_count {
        let i0 = mesh.indices[t_idx * 3] as usize;
        let i1 = mesh.indices[t_idx * 3 + 1] as usize;
        let i2 = mesh.indices[t_idx * 3 + 2] as usize;
        if i0 >= n_verts || i1 >= n_verts || i2 >= n_verts {
            continue;
        }
        let a = mesh.positions[i0];
        let b = mesh.positions[i1];
        let c = mesh.positions[i2];
        let sx_lo =
            ((a[0].min(b[0]).min(c[0]) as f64 * inv_h).floor() as i32 >> bin_shift).max(sub_x0);
        let sx_hi =
            ((a[0].max(b[0]).max(c[0]) as f64 * inv_h).ceil() as i32 >> bin_shift).min(sub_x1);
        let sy_lo =
            ((a[1].min(b[1]).min(c[1]) as f64 * inv_h).floor() as i32 >> bin_shift).max(sub_y0);
        let sy_hi =
            ((a[1].max(b[1]).max(c[1]) as f64 * inv_h).ceil() as i32 >> bin_shift).min(sub_y1);
        if sx_hi < sx_lo || sy_hi < sy_lo {
            continue;
        }
        let t_u32 = t_idx as u32;
        for sy in sy_lo..=sy_hi {
            let row = (sy - sub_y0) as usize * nx;
            for sx in sx_lo..=sx_hi {
                let cell = row + (sx - sub_x0) as usize;
                tri_ids[cursors[cell]] = t_u32;
                cursors[cell] += 1;
            }
        }
    }

    XyTriBins {
        grid: SubBinGrid {
            bin_shift,
            sub_x0,
            sub_y0,
            nx,
            ny,
        },
        offsets,
        tri_ids,
    }
}

#[derive(Default)]
struct ZColumnScratch {
    raw_hits: Vec<(f64, i8)>,
    hits: Vec<(f64, i8)>,
    spans: Vec<(i32, i32)>,
}

fn cast_z_column_spans(
    mesh: &TriangleMesh,
    bins: &XyTriBins,
    h: f64,
    gx: i32,
    gy: i32,
    scratch: &mut ZColumnScratch,
) {
    scratch.spans.clear();
    let sx = (gx >> bins.grid.bin_shift) - bins.grid.sub_x0;
    let sy = (gy >> bins.grid.bin_shift) - bins.grid.sub_y0;
    if sx < 0 || sy < 0 || (sx as usize) >= bins.grid.nx || (sy as usize) >= bins.grid.ny {
        return;
    }
    let bin = sy as usize * bins.grid.nx + sx as usize;
    let start = bins.offsets[bin];
    let end = bins.offsets[bin + 1];
    if start == end {
        return;
    }

    let rx = (gx as f64 + 1.37e-4) * h;
    let ry = (gy as f64 + 2.71e-4) * h;
    scratch.raw_hits.clear();

    for &t_u32 in &bins.tri_ids[start..end] {
        let t_idx = t_u32 as usize;
        let a = mesh.positions[mesh.indices[t_idx * 3] as usize];
        let b = mesh.positions[mesh.indices[t_idx * 3 + 1] as usize];
        let c = mesh.positions[mesh.indices[t_idx * 3 + 2] as usize];
        if let Some(hit) = ray_z_intersect_tri_f32(rx, ry, a, b, c) {
            scratch.raw_hits.push(hit);
        }
    }
    if scratch.raw_hits.len() < 2 {
        return;
    }
    scratch.raw_hits.sort_by(|a, b| a.0.total_cmp(&b.0));

    let merge_eps = 1e-5 * h;
    scratch.hits.clear();
    for &hit in &scratch.raw_hits {
        if let Some(&prev) = scratch.hits.last()
            && (hit.0 - prev.0).abs() < merge_eps
            && hit.1 == prev.1
        {
            continue;
        }
        scratch.hits.push(hit);
    }
    if scratch.hits.len() < 2 {
        return;
    }

    let inv_h = 1.0 / h;
    let mut depth = 0_i32;
    for idx in 0..(scratch.hits.len() - 1) {
        depth += scratch.hits[idx].1 as i32;
        if depth > 0 {
            let gz_lo = (scratch.hits[idx].0 * inv_h).ceil() as i32;
            let gz_hi = (scratch.hits[idx + 1].0 * inv_h).floor() as i32;
            if gz_lo <= gz_hi {
                scratch.spans.push((gz_lo, gz_hi));
            }
        }
    }
}

#[inline]
fn z_in_spans(gz: i32, spans: &[(i32, i32)]) -> bool {
    spans.iter().any(|&(lo, hi)| gz >= lo && gz <= hi)
}

struct SlabBrickEval<'a> {
    h: f64,
    bx: i32,
    by: i32,
    bz: i32,
    x_range: [i32; 2],
    y_range: [i32; 2],
    z_range: [i32; 2],
    frame_o: DVec3,
    frame_u: DVec3,
    frame_v: DVec3,
    frame_n: DVec3,
    slab_pad: f64,
    u_bounds: [f64; 2],
    v_bounds: [f64; 2],
    half_t32: f32,
    shape: SlabShape2D<'a>,
    poly_segs: Option<&'a [Seg2D]>,
    erase: bool,
    band_limit: f32,
}

#[inline]
fn eval_slab_at(ctx: &SlabBrickEval<'_>, px: f64, py: f64, pz: f64) -> Option<f32> {
    let rel = DVec3::new(px, py, pz) - ctx.frame_o;
    let d_z = rel.dot(ctx.frame_n).abs();
    if d_z > ctx.slab_pad {
        return None;
    }
    let u = rel.dot(ctx.frame_u);
    if u < ctx.u_bounds[0] || u > ctx.u_bounds[1] {
        return None;
    }
    let v = rel.dot(ctx.frame_v);
    if v < ctx.v_bounds[0] || v > ctx.v_bounds[1] {
        return None;
    }
    let s2 = match (&ctx.shape, ctx.poly_segs) {
        (
            SlabShape2D::Capsule {
                a_uv,
                b_uv,
                radius_mm,
            },
            _,
        ) => (dist_point_to_segment_2d(u, v, *a_uv, *b_uv) - *radius_mm) as f32,
        (_, Some(segs)) => point_to_polygon_sdf_2d(u, v, segs) as f32,
        _ => return None,
    };
    Some(rounded_cap_sdf(s2, d_z as f32, ctx.half_t32))
}

fn apply_slab_to_existing_brick(
    arr: &mut [f32; BRICK_VOXELS],
    ctx: &SlabBrickEval<'_>,
    dirty_gmin: &mut [i32; 3],
    dirty_gmax: &mut [i32; 3],
) -> bool {
    let mut changed = false;
    for gz in ctx.z_range[0]..=ctx.z_range[1] {
        let pz = gz as f64 * ctx.h;
        let lz = (gz - ctx.bz * 8) as usize;
        let z_base = lz * 64;
        for gy in ctx.y_range[0]..=ctx.y_range[1] {
            let py = gy as f64 * ctx.h;
            let ly = (gy - ctx.by * 8) as usize;
            let row_base = z_base + ly * BRICK_DIM;
            for gx in ctx.x_range[0]..=ctx.x_range[1] {
                let Some(slab) = eval_slab_at(ctx, gx as f64 * ctx.h, py, pz) else {
                    continue;
                };
                let lidx = row_base + (gx - ctx.bx * 8) as usize;
                let cur = arr[lidx];
                let next = if ctx.erase {
                    cur.max(-slab)
                } else {
                    cur.min(slab)
                };
                if (next - cur).abs() > 1e-6 {
                    arr[lidx] = next.clamp(-ctx.band_limit, ctx.band_limit);
                    changed = true;
                    dirty_gmin[0] = dirty_gmin[0].min(gx);
                    dirty_gmin[1] = dirty_gmin[1].min(gy);
                    dirty_gmin[2] = dirty_gmin[2].min(gz);
                    dirty_gmax[0] = dirty_gmax[0].max(gx);
                    dirty_gmax[1] = dirty_gmax[1].max(gy);
                    dirty_gmax[2] = dirty_gmax[2].max(gz);
                }
            }
        }
    }
    changed
}

fn apply_slab_to_uniform_brick(
    init_val: f32,
    ctx: &SlabBrickEval<'_>,
    dirty_gmin: &mut [i32; 3],
    dirty_gmax: &mut [i32; 3],
) -> Option<Box<[f32; BRICK_VOXELS]>> {
    let mut scratch: Option<Box<[f32; BRICK_VOXELS]>> = None;
    for gz in ctx.z_range[0]..=ctx.z_range[1] {
        let pz = gz as f64 * ctx.h;
        let lz = (gz - ctx.bz * 8) as usize;
        let z_base = lz * 64;
        for gy in ctx.y_range[0]..=ctx.y_range[1] {
            let py = gy as f64 * ctx.h;
            let ly = (gy - ctx.by * 8) as usize;
            let row_base = z_base + ly * BRICK_DIM;
            for gx in ctx.x_range[0]..=ctx.x_range[1] {
                let Some(slab) = eval_slab_at(ctx, gx as f64 * ctx.h, py, pz) else {
                    continue;
                };
                let next = if ctx.erase {
                    init_val.max(-slab)
                } else {
                    init_val.min(slab)
                };
                if (next - init_val).abs() > 1e-6 {
                    let lidx = row_base + (gx - ctx.bx * 8) as usize;
                    let arr = scratch.get_or_insert_with(|| Box::new([init_val; BRICK_VOXELS]));
                    arr[lidx] = next.clamp(-ctx.band_limit, ctx.band_limit);
                    dirty_gmin[0] = dirty_gmin[0].min(gx);
                    dirty_gmin[1] = dirty_gmin[1].min(gy);
                    dirty_gmin[2] = dirty_gmin[2].min(gz);
                    dirty_gmax[0] = dirty_gmax[0].max(gx);
                    dirty_gmax[1] = dirty_gmax[1].max(gy);
                    dirty_gmax[2] = dirty_gmax[2].max(gz);
                }
            }
        }
    }
    scratch
}

fn mark_interior_bricks_along_column(
    bricks: &mut BrickMap<BrickData>,
    bx: i32,
    by: i32,
    nb_sorted_zs: &[i32],
    spans: &[(i32, i32)],
) {
    for &(gz_lo, gz_hi) in spans {
        let bz_lo = gz_lo.div_euclid(8);
        let bz_hi = gz_hi.div_euclid(8);
        for bz in bz_lo..=bz_hi {
            if nb_sorted_zs.binary_search(&bz).is_ok() {
                continue;
            }
            let z_corner = bz * 8;
            if z_corner >= gz_lo && z_corner <= gz_hi {
                bricks.entry([bx, by, bz]).or_insert(BrickData::SolidInside);
            }
        }
    }
}

#[inline]
fn ray_z_intersect_tri_f32(
    rx: f64,
    ry: f64,
    a: [f32; 3],
    b: [f32; 3],
    c: [f32; 3],
) -> Option<(f64, i8)> {
    let ax = a[0] as f64;
    let ay = a[1] as f64;
    let bx = b[0] as f64;
    let by = b[1] as f64;
    let cx = c[0] as f64;
    let cy = c[1] as f64;

    let v0x = cx - ax;
    let v0y = cy - ay;
    let v1x = bx - ax;
    let v1y = by - ay;
    let v2x = rx - ax;
    let v2y = ry - ay;

    let denom = v0x * v1y - v1x * v0y;
    if denom.abs() < 1e-12 {
        return None;
    }
    let inv = 1.0 / denom;
    let u = (v2x * v1y - v1x * v2y) * inv;
    let v = (v0x * v2y - v2x * v0y) * inv;
    if u >= 0.0 && v >= 0.0 && (u + v) <= 1.0 {
        let w = 1.0 - u - v;
        let dir = if denom > 0.0 { 1 } else { -1 };
        Some((w * a[2] as f64 + v * b[2] as f64 + u * c[2] as f64, dir))
    } else {
        None
    }
}

#[inline]
pub fn project_to_trilinear_zero(
    vals: &[f32; 8],
    u: &mut f64,
    v: &mut f64,
    w: &mut f64,
) -> [f32; 3] {
    let c000 = vals[0] as f64;
    let c100 = vals[1] as f64;
    let c010 = vals[2] as f64;
    let c110 = vals[3] as f64;
    let c001 = vals[4] as f64;
    let c101 = vals[5] as f64;
    let c011 = vals[6] as f64;
    let c111 = vals[7] as f64;

    let mut out_normal = [0.0_f32, 0.0, 1.0];
    for step in 0..3 {
        let om_v = 1.0 - *v;
        let om_w = 1.0 - *w;

        let c00 = c000 + (c100 - c000) * *u;
        let c10 = c010 + (c110 - c010) * *u;
        let c01 = c001 + (c101 - c001) * *u;
        let c11 = c011 + (c111 - c011) * *u;

        let c0 = c00 + (c10 - c00) * *v;
        let c1 = c01 + (c11 - c01) * *v;
        let f = c0 + (c1 - c0) * *w;

        let gx = ((c100 - c000) * om_v + (c110 - c010) * *v) * om_w
            + ((c101 - c001) * om_v + (c111 - c011) * *v) * *w;
        let gy = (c10 - c00) * om_w + (c11 - c01) * *w;
        let gz = c1 - c0;

        let g2 = gx * gx + gy * gy + gz * gz;
        if g2 < 1e-10 {
            break;
        }
        let g_len = g2.sqrt();
        let inv_g = 1.0 / g_len;
        out_normal = [
            (gx * inv_g) as f32,
            (gy * inv_g) as f32,
            (gz * inv_g) as f32,
        ];
        if step == 2 {
            break;
        }
        let shift = (-f * inv_g).clamp(-0.35, 0.35);
        *u = (*u + shift * (gx * inv_g)).clamp(0.01, 0.99);
        *v = (*v + shift * (gy * inv_g)).clamp(0.01, 0.99);
        *w = (*w + shift * (gz * inv_g)).clamp(0.01, 0.99);
    }
    out_normal
}

#[inline]
pub fn rounded_cap_sdf(s2: f32, d_z: f32, half_dz: f32) -> f32 {
    if s2 < -half_dz && d_z < half_dz {
        (d_z - half_dz).max(s2)
    } else {
        let a = (s2 + half_dz).max(0.0);
        (a * a + d_z * d_z).sqrt() - half_dz
    }
}

fn slab_lps_aabb(
    frame: &PlaneFrame,
    cu_min: f64,
    cu_max: f64,
    cv_min: f64,
    cv_max: f64,
    pad: f64,
) -> ([f64; 3], [f64; 3]) {
    let frame_o = DVec3::from(frame.origin_lps);
    let frame_u = DVec3::from(frame.u_axis);
    let frame_v = DVec3::from(frame.v_axis);
    let frame_n = DVec3::from(frame.normal);
    let mut out_min = [f64::INFINITY; 3];
    let mut out_max = [f64::NEG_INFINITY; 3];
    for &u in &[cu_min - pad, cu_max + pad] {
        for &v in &[cv_min - pad, cv_max + pad] {
            for &w in &[-pad, pad] {
                let pt = (frame_o + frame_u * u + frame_v * v + frame_n * w).to_array();
                for axis in 0..3 {
                    out_min[axis] = out_min[axis].min(pt[axis]);
                    out_max[axis] = out_max[axis].max(pt[axis]);
                }
            }
        }
    }
    (out_min, out_max)
}

fn compute_bbox_f64(positions: &[[f32; 3]]) -> Option<([f64; 3], [f64; 3])> {
    if positions.is_empty() {
        return None;
    }
    let mut bmin = [f64::INFINITY; 3];
    let mut bmax = [f64::NEG_INFINITY; 3];
    for &p in positions {
        for axis in 0..3 {
            let v = p[axis] as f64;
            bmin[axis] = bmin[axis].min(v);
            bmax[axis] = bmax[axis].max(v);
        }
    }
    Some((bmin, bmax))
}

fn split_components_by_aabb(
    mesh: &TriangleMesh,
    box_min: [f64; 3],
    box_max: [f64; 3],
) -> (TriangleMesh, UntouchedPart) {
    let n_verts = mesh.positions.len();
    if n_verts == 0 || mesh.indices.len() < 3 {
        return (TriangleMesh::default(), UntouchedPart::default());
    }
    let has_normals = mesh.normals.len() == n_verts;

    let mut parent: Vec<usize> = (0..n_verts).collect();
    let find = |parent: &mut Vec<usize>, mut x: usize| -> usize {
        while parent[x] != x {
            let grand = parent[parent[x]];
            parent[x] = grand;
            x = grand;
        }
        x
    };

    for tri in mesh.indices.chunks_exact(3) {
        let a = tri[0] as usize;
        let b = tri[1] as usize;
        let c = tri[2] as usize;
        if a >= n_verts || b >= n_verts || c >= n_verts {
            continue;
        }
        let ra = find(&mut parent, a);
        let rb = find(&mut parent, b);
        if ra != rb {
            parent[rb] = ra;
        }
        let rc = find(&mut parent, c);
        if ra != rc {
            parent[rc] = ra;
        }
    }

    let mut comp_min = vec![[f64::INFINITY; 3]; n_verts];
    let mut comp_max = vec![[f64::NEG_INFINITY; 3]; n_verts];
    for i in 0..n_verts {
        let r = find(&mut parent, i);
        let p = mesh.positions[i];
        for axis in 0..3 {
            comp_min[r][axis] = comp_min[r][axis].min(p[axis] as f64);
            comp_max[r][axis] = comp_max[r][axis].max(p[axis] as f64);
        }
    }

    let mut comp_active = vec![false; n_verts];
    for r in 0..n_verts {
        if parent[r] == r && comp_min[r][0].is_finite() {
            comp_active[r] = (0..3).all(|axis| {
                comp_min[r][axis] <= box_max[axis] && comp_max[r][axis] >= box_min[axis]
            });
        }
    }

    let mut active_remap = vec![u32::MAX; n_verts];
    let mut keep_remap = vec![u32::MAX; n_verts];
    let mut active_pos = Vec::new();
    let mut active_norm = Vec::new();
    let mut active_idx = Vec::new();
    let mut keep_pos = Vec::new();
    let mut keep_norm = Vec::new();
    let mut keep_idx = Vec::new();
    let mut keep_vol6 = 0.0_f64;
    let mut keep_area = 0.0_f64;

    for tri in mesh.indices.chunks_exact(3) {
        let a = tri[0] as usize;
        let b = tri[1] as usize;
        let c = tri[2] as usize;
        if a >= n_verts || b >= n_verts || c >= n_verts {
            continue;
        }
        let r = find(&mut parent, a);
        if comp_active[r] {
            for &v in &[a, b, c] {
                if active_remap[v] == u32::MAX {
                    active_remap[v] = active_pos.len() as u32;
                    active_pos.push(mesh.positions[v]);
                    if has_normals {
                        active_norm.push(mesh.normals[v]);
                    }
                }
                active_idx.push(active_remap[v]);
            }
        } else {
            for &v in &[a, b, c] {
                if keep_remap[v] == u32::MAX {
                    keep_remap[v] = keep_pos.len() as u32;
                    keep_pos.push(mesh.positions[v]);
                    if has_normals {
                        keep_norm.push(mesh.normals[v]);
                    }
                }
                keep_idx.push(keep_remap[v]);
            }
            let p0 = DVec3::new(
                mesh.positions[a][0] as f64,
                mesh.positions[a][1] as f64,
                mesh.positions[a][2] as f64,
            );
            let p1 = DVec3::new(
                mesh.positions[b][0] as f64,
                mesh.positions[b][1] as f64,
                mesh.positions[b][2] as f64,
            );
            let p2 = DVec3::new(
                mesh.positions[c][0] as f64,
                mesh.positions[c][1] as f64,
                mesh.positions[c][2] as f64,
            );
            keep_vol6 += p0.dot(p1.cross(p2));
            keep_area += 0.5 * (p1 - p0).cross(p2 - p0).length();
        }
    }

    let active_mesh = if active_pos.is_empty() || active_idx.len() < 3 {
        TriangleMesh::default()
    } else if has_normals {
        TriangleMesh {
            positions: active_pos,
            normals: active_norm,
            indices: active_idx,
        }
    } else {
        TriangleMesh::new(active_pos, active_idx)
    };
    let untouched = if keep_pos.is_empty() || keep_idx.len() < 3 {
        UntouchedPart::default()
    } else {
        let mut keep_mesh = if has_normals {
            TriangleMesh {
                positions: keep_pos,
                normals: keep_norm,
                indices: keep_idx,
            }
        } else {
            TriangleMesh::new(keep_pos, keep_idx)
        };
        let _ = &mut keep_mesh;
        let bbox = compute_bbox_f64(&keep_mesh.positions);
        UntouchedPart {
            positions: keep_mesh.positions,
            normals: keep_mesh.normals,
            indices: keep_mesh.indices,
            bbox,
            signed_vol6_mm3: keep_vol6,
            area_mm2: keep_area,
        }
    };
    (active_mesh, untouched)
}

fn fill_dist_bricks_fast(
    mesh: &TriangleMesh,
    h: f64,
    band_cells: i32,
    init_dist_sq: f32,
) -> BrickMap<Box<[f32; BRICK_VOXELS]>> {
    let inv_h = 1.0 / h;
    let h32 = h as f32;
    let n_verts = mesh.positions.len();

    let mut bmin = [i32::MAX; 3];
    let mut bmax = [i32::MIN; 3];
    for &p in &mesh.positions {
        for axis in 0..3 {
            let g0 = ((p[axis] as f64 * inv_h).floor() as i32) - band_cells;
            let g1 = ((p[axis] as f64 * inv_h).ceil() as i32) + band_cells;
            bmin[axis] = bmin[axis].min(g0.div_euclid(8));
            bmax[axis] = bmax[axis].max(g1.div_euclid(8));
        }
    }
    if bmin[0] > bmax[0] || bmin[1] > bmax[1] || bmin[2] > bmax[2] {
        return BrickMap::default();
    }

    let nx = (bmax[0] - bmin[0] + 1) as usize;
    let ny = (bmax[1] - bmin[1] + 1) as usize;
    let nz = (bmax[2] - bmin[2] + 1) as usize;
    let lut_len = nx.saturating_mul(ny).saturating_mul(nz);
    if lut_len == 0 || lut_len > 32_768 {
        return fill_dist_bricks_map(mesh, h, band_cells, init_dist_sq, None);
    }

    let mut lut = vec![u32::MAX; lut_len];
    let mut pool: Vec<Box<[f32; BRICK_VOXELS]>> = Vec::new();
    let mut pool_keys: Vec<[i32; 3]> = Vec::new();
    let xy = nx * ny;

    for tri in mesh.indices.chunks_exact(3) {
        let i0 = tri[0] as usize;
        let i1 = tri[1] as usize;
        let i2 = tri[2] as usize;
        if i0 >= n_verts || i1 >= n_verts || i2 >= n_verts {
            continue;
        }
        let a = Vec3::from(mesh.positions[i0]);
        let b = Vec3::from(mesh.positions[i1]);
        let c = Vec3::from(mesh.positions[i2]);

        let cross = (b - a).cross(c - a);
        let cross_len = cross.length();
        let has_normal = cross_len > 1e-6;
        let unit_n = if has_normal {
            cross / cross_len
        } else {
            Vec3::ZERO
        };

        let gx_lo = ((a.x.min(b.x).min(c.x) as f64 * inv_h).floor() as i32) - band_cells;
        let gx_hi = ((a.x.max(b.x).max(c.x) as f64 * inv_h).ceil() as i32) + band_cells;
        let gy_lo = ((a.y.min(b.y).min(c.y) as f64 * inv_h).floor() as i32) - band_cells;
        let gy_hi = ((a.y.max(b.y).max(c.y) as f64 * inv_h).ceil() as i32) + band_cells;
        let gz_lo = ((a.z.min(b.z).min(c.z) as f64 * inv_h).floor() as i32) - band_cells;
        let gz_hi = ((a.z.max(b.z).max(c.z) as f64 * inv_h).ceil() as i32) + band_cells;

        let bx_lo = gx_lo.div_euclid(8).max(bmin[0]);
        let bx_hi = gx_hi.div_euclid(8).min(bmax[0]);
        let by_lo = gy_lo.div_euclid(8).max(bmin[1]);
        let by_hi = gy_hi.div_euclid(8).min(bmax[1]);
        let bz_lo = gz_lo.div_euclid(8).max(bmin[2]);
        let bz_hi = gz_hi.div_euclid(8).min(bmax[2]);

        for bz in bz_lo..=bz_hi {
            let z0 = (bz * 8).max(gz_lo);
            let z1 = (bz * 8 + 7).min(gz_hi);
            let z_lut = (bz - bmin[2]) as usize * xy;
            for by in by_lo..=by_hi {
                let y0 = (by * 8).max(gy_lo);
                let y1 = (by * 8 + 7).min(gy_hi);
                let y_lut = z_lut + (by - bmin[1]) as usize * nx;
                for bx in bx_lo..=bx_hi {
                    let x0 = (bx * 8).max(gx_lo);
                    let x1 = (bx * 8 + 7).min(gx_hi);
                    let l_idx = y_lut + (bx - bmin[0]) as usize;
                    let slot = if lut[l_idx] == u32::MAX {
                        let id = pool.len() as u32;
                        lut[l_idx] = id;
                        pool.push(Box::new([init_dist_sq; BRICK_VOXELS]));
                        pool_keys.push([bx, by, bz]);
                        id as usize
                    } else {
                        lut[l_idx] as usize
                    };
                    let d_arr = &mut pool[slot];

                    for gz in z0..=z1 {
                        let lz = (gz - bz * 8) as usize;
                        let pz = gz as f32 * h32;
                        let z_base = lz * 64;
                        for gy in y0..=y1 {
                            let ly = (gy - by * 8) as usize;
                            let py = gy as f32 * h32;
                            let row_base = z_base + ly * BRICK_DIM;
                            for gx in x0..=x1 {
                                let lx = (gx - bx * 8) as usize;
                                let idx = row_base + lx;
                                let best = d_arr[idx];
                                let px = gx as f32 * h32;
                                let p = Vec3::new(px, py, pz);
                                if has_normal {
                                    let dp = (p - a).dot(unit_n);
                                    if dp * dp >= best {
                                        continue;
                                    }
                                }
                                let (_, d2) = point_to_triangle_closest_f32(p, a, b, c);
                                if d2 < best {
                                    d_arr[idx] = d2;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    let mut dist_bricks: BrickMap<Box<[f32; BRICK_VOXELS]>> =
        BrickMap::with_capacity_and_hasher(pool.len(), Default::default());
    for (key, arr) in pool_keys.into_iter().zip(pool) {
        dist_bricks.insert(key, arr);
    }
    dist_bricks
}

fn fill_dist_bricks_map(
    mesh: &TriangleMesh,
    h: f64,
    band_cells: i32,
    init_dist_sq: f32,
    mut closest_map: Option<&mut BrickMap<Box<[ClosestEntry; BRICK_VOXELS]>>>,
) -> BrickMap<Box<[f32; BRICK_VOXELS]>> {
    let inv_h = 1.0 / h;
    let h32 = h as f32;
    let n_verts = mesh.positions.len();
    let mut dist_bricks: BrickMap<Box<[f32; BRICK_VOXELS]>> = BrickMap::default();

    for tri in mesh.indices.chunks_exact(3) {
        let i0 = tri[0] as usize;
        let i1 = tri[1] as usize;
        let i2 = tri[2] as usize;
        if i0 >= n_verts || i1 >= n_verts || i2 >= n_verts {
            continue;
        }
        let a = Vec3::from(mesh.positions[i0]);
        let b = Vec3::from(mesh.positions[i1]);
        let c = Vec3::from(mesh.positions[i2]);

        let cross = (b - a).cross(c - a);
        let cross_len = cross.length();
        let has_normal = cross_len > 1e-6;
        let unit_n = if has_normal {
            cross / cross_len
        } else {
            Vec3::ZERO
        };

        let gx_lo = ((a.x.min(b.x).min(c.x) as f64 * inv_h).floor() as i32) - band_cells;
        let gx_hi = ((a.x.max(b.x).max(c.x) as f64 * inv_h).ceil() as i32) + band_cells;
        let gy_lo = ((a.y.min(b.y).min(c.y) as f64 * inv_h).floor() as i32) - band_cells;
        let gy_hi = ((a.y.max(b.y).max(c.y) as f64 * inv_h).ceil() as i32) + band_cells;
        let gz_lo = ((a.z.min(b.z).min(c.z) as f64 * inv_h).floor() as i32) - band_cells;
        let gz_hi = ((a.z.max(b.z).max(c.z) as f64 * inv_h).ceil() as i32) + band_cells;

        let bx_lo = gx_lo.div_euclid(8);
        let bx_hi = gx_hi.div_euclid(8);
        let by_lo = gy_lo.div_euclid(8);
        let by_hi = gy_hi.div_euclid(8);
        let bz_lo = gz_lo.div_euclid(8);
        let bz_hi = gz_hi.div_euclid(8);

        for bz in bz_lo..=bz_hi {
            let z0 = (bz * 8).max(gz_lo);
            let z1 = (bz * 8 + 7).min(gz_hi);
            for by in by_lo..=by_hi {
                let y0 = (by * 8).max(gy_lo);
                let y1 = (by * 8 + 7).min(gy_hi);
                for bx in bx_lo..=bx_hi {
                    let x0 = (bx * 8).max(gx_lo);
                    let x1 = (bx * 8 + 7).min(gx_hi);
                    let key = [bx, by, bz];
                    let d_arr = dist_bricks
                        .entry(key)
                        .or_insert_with(|| Box::new([init_dist_sq; BRICK_VOXELS]));
                    let mut c_arr = closest_map.as_deref_mut().map(|cm| {
                        cm.entry(key)
                            .or_insert_with(|| Box::new([ClosestEntry::default(); BRICK_VOXELS]))
                    });

                    for gz in z0..=z1 {
                        let lz = (gz - bz * 8) as usize;
                        let pz = gz as f32 * h32;
                        let z_base = lz * 64;
                        for gy in y0..=y1 {
                            let ly = (gy - by * 8) as usize;
                            let py = gy as f32 * h32;
                            let row_base = z_base + ly * BRICK_DIM;
                            for gx in x0..=x1 {
                                let lx = (gx - bx * 8) as usize;
                                let idx = row_base + lx;
                                let best = d_arr[idx];
                                let px = gx as f32 * h32;
                                let p = Vec3::new(px, py, pz);
                                if has_normal {
                                    let dp = (p - a).dot(unit_n);
                                    if dp * dp >= best {
                                        continue;
                                    }
                                }
                                let (cpt, d2) = point_to_triangle_closest_f32(p, a, b, c);
                                if d2 < best {
                                    d_arr[idx] = d2;
                                    if let Some(ref mut carr) = c_arr {
                                        carr[idx] = ClosestEntry {
                                            dist_sq: d2,
                                            pt: cpt.to_array(),
                                            valid: true,
                                        };
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    dist_bricks
}

#[inline]
fn dist_point_to_segment_2d(px: f64, py: f64, a: [f64; 2], b: [f64; 2]) -> f64 {
    let abx = b[0] - a[0];
    let aby = b[1] - a[1];
    let ab2 = abx * abx + aby * aby;
    let t = if ab2 > 1e-18 {
        (((px - a[0]) * abx + (py - a[1]) * aby) / ab2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let dx = px - (a[0] + t * abx);
    let dy = py - (a[1] + t * aby);
    (dx * dx + dy * dy).sqrt()
}

fn build_polygon_segs(poly: &[[f64; 2]]) -> Vec<Seg2D> {
    let n = poly.len();
    let mut segs = Vec::with_capacity(n);
    for idx in 0..n {
        let a = poly[idx];
        let b = poly[(idx + 1) % n];
        segs.push(Seg2D {
            ax: a[0],
            ay: a[1],
            bx: b[0],
            by: b[1],
            min_x: a[0].min(b[0]),
            max_x: a[0].max(b[0]),
            min_y: a[1].min(b[1]),
            max_y: a[1].max(b[1]),
        });
    }
    segs
}

fn point_to_polygon_sdf_2d(px: f64, py: f64, segs: &[Seg2D]) -> f64 {
    let scan_y = py + 1e-6;
    let mut inside = false;
    for seg in segs {
        if (seg.ay <= scan_y && seg.by > scan_y) || (seg.by <= scan_y && seg.ay > scan_y) {
            let t = (scan_y - seg.ay) / (seg.by - seg.ay);
            let x_cross = seg.ax + t * (seg.bx - seg.ax);
            if x_cross <= px {
                inside = !inside;
            }
        }
    }
    let dist = min_dist_to_segments_2d(px, py, segs);
    if inside { -dist } else { dist }
}

fn min_dist_to_segments_2d(px: f64, py: f64, segs: &[Seg2D]) -> f64 {
    let mut best_d2 = f64::INFINITY;
    for seg in segs {
        let dx_box = if px < seg.min_x {
            seg.min_x - px
        } else if px > seg.max_x {
            px - seg.max_x
        } else {
            0.0
        };
        let dy_box = if py < seg.min_y {
            seg.min_y - py
        } else if py > seg.max_y {
            py - seg.max_y
        } else {
            0.0
        };
        if dx_box * dx_box + dy_box * dy_box >= best_d2 {
            continue;
        }
        let abx = seg.bx - seg.ax;
        let aby = seg.by - seg.ay;
        let ab2 = abx * abx + aby * aby;
        let t = if ab2 > 1e-18 {
            (((px - seg.ax) * abx + (py - seg.ay) * aby) / ab2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let cx = seg.ax + t * abx;
        let cy = seg.ay + t * aby;
        let dx = px - cx;
        let dy = py - cy;
        let d2 = dx * dx + dy * dy;
        if d2 < best_d2 {
            best_d2 = d2;
        }
    }
    best_d2.sqrt()
}

/// Computes signed distance scanline helper reused by contour-to-mesh conversion.
pub fn compute_slice_sdf_2d_raw(
    polys: &[Vec<[f64; 2]>],
    u0: f64,
    v0: f64,
    h: f64,
    lx: usize,
    ly: usize,
) -> Vec<f32> {
    let mut segs: Vec<Seg2D> = Vec::new();
    for poly in polys {
        let n = poly.len();
        for idx in 0..n {
            let a = poly[idx];
            let b = poly[(idx + 1) % n];
            segs.push(Seg2D {
                ax: a[0],
                ay: a[1],
                bx: b[0],
                by: b[1],
                min_x: a[0].min(b[0]),
                max_x: a[0].max(b[0]),
                min_y: a[1].min(b[1]),
                max_y: a[1].max(b[1]),
            });
        }
    }

    let mut out = vec![0.0_f32; lx * ly];
    let mut crossings = Vec::new();
    for iy in 0..ly {
        let py = v0 + iy as f64 * h;
        let scan_y = py + 1e-6;
        crossings.clear();
        for seg in &segs {
            if (seg.ay <= scan_y && seg.by > scan_y) || (seg.by <= scan_y && seg.ay > scan_y) {
                let t = (scan_y - seg.ay) / (seg.by - seg.ay);
                crossings.push(seg.ax + t * (seg.bx - seg.ax));
            }
        }
        crossings.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));

        let row_base = iy * lx;
        let mut cross_cursor = 0usize;
        let mut inside = false;
        for ix in 0..lx {
            let px = u0 + ix as f64 * h;
            while cross_cursor < crossings.len() && crossings[cross_cursor] <= px {
                inside = !inside;
                cross_cursor += 1;
            }
            let dist = min_dist_to_segments_2d(px, py, &segs);
            out[row_base + ix] = if inside { -dist as f32 } else { dist as f32 };
        }
    }
    out
}

#[inline]
fn point_to_triangle_closest_f32(p: Vec3, a: Vec3, b: Vec3, c: Vec3) -> (Vec3, f32) {
    let ab = b - a;
    let ac = c - a;
    let ap = p - a;
    let d1 = ab.dot(ap);
    let d2 = ac.dot(ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return (a, ap.length_squared());
    }

    let bp = p - b;
    let d3 = ab.dot(bp);
    let d4 = ac.dot(bp);
    if d3 >= 0.0 && d4 <= d3 {
        return (b, bp.length_squared());
    }

    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        let q = a + ab * v;
        return (q, q.distance_squared(p));
    }

    let cp = p - c;
    let d5 = ab.dot(cp);
    let d6 = ac.dot(cp);
    if d6 >= 0.0 && d5 <= d6 {
        return (c, cp.length_squared());
    }

    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        let q = a + ac * w;
        return (q, q.distance_squared(p));
    }

    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        let q = b + (c - b) * w;
        return (q, q.distance_squared(p));
    }

    let sum = va + vb + vc;
    if sum.abs() < 1e-12 {
        let da = ap.length_squared();
        let db = bp.length_squared();
        let dc = cp.length_squared();
        return if da <= db && da <= dc {
            (a, da)
        } else if db <= dc {
            (b, db)
        } else {
            (c, dc)
        };
    }
    let denom = 1.0 / sum;
    let v = vb * denom;
    let w = vc * denom;
    let q = a + ab * v + ac * w;
    (q, q.distance_squared(p))
}
