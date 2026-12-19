use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};

use glam::{DVec3, Vec3};
use med_core::{ImageVolume, PlaneFrame, Result, SlicePlane, VolumeGeometry};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::contour::{ContourPolygon, ContourSet};
use crate::convert::sdf_mesh::{edt_3d_squared, smooth_sdf_3d};
use crate::convert::slice_2d::{extract_loops_2d_masked, prune_collinear};
use crate::mesh::TriangleMesh;
use crate::types::BooleanOp;
use crate::voxel::VoxelMask;

/// Finest adaptive octree voxel cell size in world millimeters (`L2 = 0.4 mm`, `L1 = 0.8 mm`, `L0 = 1.6 mm`).
pub const BASE_CELL_MM: f64 = 0.4;
const ADAPTIVE_BAND_LIMIT: f32 = 4.8;
const NUM_LEVELS: usize = 3;
const BRICK_DIM: usize = 8;
const BRICK_VOXELS: usize = BRICK_DIM * BRICK_DIM * BRICK_DIM;
const APRON_DIM: usize = BRICK_DIM + 2;
const APRON_VOXELS: usize = APRON_DIM * APRON_DIM * APRON_DIM;
const TILE_DIM: usize = BRICK_DIM + 1;
const TILE_VOXELS: usize = TILE_DIM * TILE_DIM * TILE_DIM;
const STENCIL_DIM: usize = BRICK_DIM + 3;
const STENCIL_VOXELS: usize = STENCIL_DIM * STENCIL_DIM * STENCIL_DIM;

#[inline]
const fn level_cell_units(level: u8) -> i32 {
    1_i32 << (2 - level as u32)
}

#[inline]
const fn level_brick_units(level: u8) -> i32 {
    8_i32 << (2 - level as u32)
}

#[inline]
const fn level_shift(level: u8) -> u32 {
    5 - level as u32
}

#[inline]
const fn level_cell_mm(level: u8) -> f64 {
    BASE_CELL_MM * (level_cell_units(level) as f64)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct OctreeKey {
    level: u8,
    coord: [i32; 3],
}

impl OctreeKey {
    #[inline]
    const fn new(level: u8, coord: [i32; 3]) -> Self {
        Self { level, coord }
    }
}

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
}

#[derive(Debug, Clone, PartialEq)]
enum BrickData {
    SolidInside,
    NarrowBand(Box<[f32; BRICK_VOXELS]>),
}

#[derive(Debug, Clone)]
struct BrickVertChunk {
    positions: Vec<[f32; 3]>,
    normals: Vec<[f32; 3]>,
    qef_sharp_flags: Vec<bool>,
    cell_to_local: Box<[u16; BRICK_VOXELS]>,
}

#[derive(Debug, Clone, Default)]
struct BrickQuadChunk {
    internal_tris: Vec<[u16; 3]>,
    neighbor_keys: Vec<OctreeKey>,
    boundary_tris: Vec<[(u8, u16); 3]>,
    signed_vol6_mm3: f64,
    area_mm2: f64,
}

/// Fast non-cryptographic multiplicative hasher for integer brick coordinates.
#[derive(Default)]
struct CoordHasher(u64);

impl Hasher for CoordHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0 ^ (self.0 >> 32)
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let (chunks, rem) = bytes.as_chunks::<4>();
        for &c in chunks {
            let word = u32::from_ne_bytes(c) as u64;
            self.0 = (self.0 ^ word).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
        for &b in rem {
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

/// Persistent world-LPS 3-level 2:1 balanced adaptive octree SDF (`0.4 / 0.8 / 1.6 mm`) with lazy Dual Contouring.
#[derive(Debug, Clone)]
pub struct SparseSdfGrid {
    pub band_limit: f32,
    bricks: [BrickMap<BrickData>; NUM_LEVELS],
    brick_verts: BTreeMap<OctreeKey, BrickVertChunk>,
    brick_quads: BTreeMap<OctreeKey, BrickQuadChunk>,
    last_dirty_bricks: BTreeSet<OctreeKey>,
    pending_mesh_dirty: Vec<GridBox>,
    full_mesh_dirty: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct SparseBrickCounts {
    pub narrow_band_bricks: usize,
    pub solid_inside_bricks: usize,
}

/// Classification of a sparse brick or macro-tile for 2D/3D SDF debug visualization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SdfDebugBoxKind {
    MacroTile,
    SolidInside,
    NarrowBandL0,
    NarrowBandL1,
    NarrowBandL2,
    DirtyRecent,
}

/// World-LPS axis-aligned bounding box of a sparse SDF brick or macro-tile.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SdfDebugBox {
    pub min_lps: [f32; 3],
    pub max_lps: [f32; 3],
    pub kind: SdfDebugBoxKind,
}

/// Sampled outward normal needle from Hermite Dual Contouring / Surface Nets extraction.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SdfDebugNormalSample {
    pub origin_lps: [f32; 3],
    pub tip_lps: [f32; 3],
    pub is_qef_sharp: bool,
}

/// Immutable debug snapshot of an ROI's adaptive octree brick shell, levels, and QEF normals.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SdfDebugSnapshot {
    pub spacing_mm: f64,
    pub narrow_band_bricks: usize,
    pub solid_inside_bricks: usize,
    pub l0_bricks: usize,
    pub l1_bricks: usize,
    pub l2_bricks: usize,
    pub dirty_bricks: usize,
    pub qef_sharp_verts: usize,
    pub boxes: Vec<SdfDebugBox>,
    pub normals: Vec<SdfDebugNormalSample>,
}

#[derive(Clone, Copy)]
struct CacheSlot<'a> {
    key: OctreeKey,
    gmin: [i32; 3],
    gmax: [i32; 3],
    data: Option<&'a BrickData>,
    valid: bool,
}

impl<'a> CacheSlot<'a> {
    #[inline]
    const fn empty() -> Self {
        Self {
            key: OctreeKey::new(0, [i32::MAX; 3]),
            gmin: [0; 3],
            gmax: [0; 3],
            data: None,
            valid: false,
        }
    }
}

struct OctreeAccessor<'a> {
    bricks: &'a [BrickMap<BrickData>; NUM_LEVELS],
    band_limit: f32,
    slot0: CacheSlot<'a>,
    slot1: CacheSlot<'a>,
}

impl<'a> OctreeAccessor<'a> {
    #[inline]
    fn new(bricks: &'a [BrickMap<BrickData>; NUM_LEVELS], band_limit: f32) -> Self {
        Self {
            bricks,
            band_limit,
            slot0: CacheSlot::empty(),
            slot1: CacheSlot::empty(),
        }
    }

    #[inline]
    fn leaf_slot_at_fine(&mut self, gx: i32, gy: i32, gz: i32) -> CacheSlot<'a> {
        let s0 = self.slot0;
        if s0.valid
            && gx >= s0.gmin[0]
            && gx < s0.gmax[0]
            && gy >= s0.gmin[1]
            && gy < s0.gmax[1]
            && gz >= s0.gmin[2]
            && gz < s0.gmax[2]
        {
            return s0;
        }
        let s1 = self.slot1;
        if s1.valid
            && gx >= s1.gmin[0]
            && gx < s1.gmax[0]
            && gy >= s1.gmin[1]
            && gy < s1.gmax[1]
            && gz >= s1.gmin[2]
            && gz < s1.gmax[2]
        {
            return s1;
        }

        let slot = if !self.bricks[2].is_empty()
            && let Some(d) = self.bricks[2].get(&[gx >> 3, gy >> 3, gz >> 3])
        {
            let k2 = [gx >> 3, gy >> 3, gz >> 3];
            CacheSlot {
                key: OctreeKey::new(2, k2),
                gmin: [k2[0] * 8, k2[1] * 8, k2[2] * 8],
                gmax: [k2[0] * 8 + 8, k2[1] * 8 + 8, k2[2] * 8 + 8],
                data: Some(d),
                valid: true,
            }
        } else if !self.bricks[1].is_empty()
            && let Some(d) = self.bricks[1].get(&[gx >> 4, gy >> 4, gz >> 4])
        {
            let k1 = [gx >> 4, gy >> 4, gz >> 4];
            CacheSlot {
                key: OctreeKey::new(1, k1),
                gmin: [k1[0] * 16, k1[1] * 16, k1[2] * 16],
                gmax: [k1[0] * 16 + 16, k1[1] * 16 + 16, k1[2] * 16 + 16],
                data: Some(d),
                valid: true,
            }
        } else if !self.bricks[0].is_empty()
            && let Some(d) = self.bricks[0].get(&[gx >> 5, gy >> 5, gz >> 5])
        {
            let k0 = [gx >> 5, gy >> 5, gz >> 5];
            CacheSlot {
                key: OctreeKey::new(0, k0),
                gmin: [k0[0] * 32, k0[1] * 32, k0[2] * 32],
                gmax: [k0[0] * 32 + 32, k0[1] * 32 + 32, k0[2] * 32 + 32],
                data: Some(d),
                valid: true,
            }
        } else {
            let (shift, span) = if !self.bricks[2].is_empty() {
                (3_u32, 8_i32)
            } else if !self.bricks[1].is_empty() {
                (4_u32, 16_i32)
            } else {
                (5_u32, 32_i32)
            };
            let g0x = (gx >> shift) << shift;
            let g0y = (gy >> shift) << shift;
            let g0z = (gz >> shift) << shift;
            CacheSlot {
                key: OctreeKey::new(0, [0; 3]),
                gmin: [g0x, g0y, g0z],
                gmax: [g0x + span, g0y + span, g0z + span],
                data: None,
                valid: true,
            }
        };

        self.slot1 = self.slot0;
        self.slot0 = slot;
        slot
    }

    #[inline]
    fn leaf_at_fine(&mut self, gx: i32, gy: i32, gz: i32) -> Option<(OctreeKey, &'a BrickData)> {
        let s = self.leaf_slot_at_fine(gx, gy, gz);
        s.data.map(|d| (s.key, d))
    }

    #[inline]
    fn sample_raw_corner(&mut self, gx: i32, gy: i32, gz: i32) -> f32 {
        match self.leaf_at_fine(gx, gy, gz) {
            Some((key, BrickData::NarrowBand(arr))) => {
                let s = level_cell_units(key.level);
                let bs = 8 * s;
                let lx = ((gx - key.coord[0] * bs) / s).clamp(0, 7) as usize;
                let ly = ((gy - key.coord[1] * bs) / s).clamp(0, 7) as usize;
                let lz = ((gz - key.coord[2] * bs) / s).clamp(0, 7) as usize;
                arr[lx + ly * BRICK_DIM + lz * 64]
            }
            Some((_, BrickData::SolidInside)) => -self.band_limit,
            None => self.band_limit,
        }
    }

    #[inline]
    fn sample_at_fine(&mut self, gx: i32, gy: i32, gz: i32) -> f32 {
        let Some((key, data)) = self.leaf_at_fine(gx, gy, gz) else {
            return self.band_limit;
        };
        match data {
            BrickData::SolidInside => -self.band_limit,
            BrickData::NarrowBand(arr) => {
                let s = level_cell_units(key.level);
                if s == 1 {
                    let lx = (gx & 7) as usize;
                    let ly = (gy & 7) as usize;
                    let lz = (gz & 7) as usize;
                    return arr[lx + ly * BRICK_DIM + lz * 64];
                }
                let bs = 8 * s;
                let rx = gx - key.coord[0] * bs;
                let ry = gy - key.coord[1] * bs;
                let rz = gz - key.coord[2] * bs;
                let mask = s - 1;
                let mx = rx & mask;
                let my = ry & mask;
                let mz = rz & mask;
                if mx == 0 && my == 0 && mz == 0 {
                    let lx = (rx / s) as usize;
                    let ly = (ry / s) as usize;
                    let lz = (rz / s) as usize;
                    return arr[lx + ly * BRICK_DIM + lz * 64];
                }
                let gx0 = gx - mx;
                let gy0 = gy - my;
                let gz0 = gz - mz;
                let inv_s = 1.0_f32 / (s as f32);
                let tx = mx as f32 * inv_s;
                let ty = my as f32 * inv_s;
                let tz = mz as f32 * inv_s;

                let mut acc = 0.0_f32;
                let wx = [1.0 - tx, tx];
                let wy = [1.0 - ty, ty];
                let wz = [1.0 - tz, tz];
                for (dz, &wz_v) in wz.iter().enumerate() {
                    if wz_v == 0.0 {
                        continue;
                    }
                    let gzc = gz0 + (dz as i32) * s;
                    for (dy, &wy_v) in wy.iter().enumerate() {
                        if wy_v == 0.0 {
                            continue;
                        }
                        let w_yz = wy_v * wz_v;
                        let gyc = gy0 + (dy as i32) * s;
                        for (dx, &wx_v) in wx.iter().enumerate() {
                            if wx_v == 0.0 {
                                continue;
                            }
                            let gxc = gx0 + (dx as i32) * s;
                            acc += (wx_v * w_yz) * self.sample_raw_corner(gxc, gyc, gzc);
                        }
                    }
                }
                acc
            }
        }
    }

    #[inline]
    fn sample_trilinear_lps(&mut self, p_lps: [f64; 3]) -> f32 {
        let inv_base = 1.0 / BASE_CELL_MM;
        let fx = p_lps[0] * inv_base;
        let fy = p_lps[1] * inv_base;
        let fz = p_lps[2] * inv_base;
        if !fx.is_finite() || !fy.is_finite() || !fz.is_finite() {
            return self.band_limit;
        }
        self.sample_trilinear_fine(fx, fy, fz)
    }

    #[inline]
    fn sample_trilinear_fine(&mut self, fx: f64, fy: f64, fz: f64) -> f32 {
        let gx0 = fx.floor() as i32;
        let gy0 = fy.floor() as i32;
        let gz0 = fz.floor() as i32;
        let slot = self.leaf_slot_at_fine(gx0, gy0, gz0);
        match slot.data {
            None => {
                if gx0 + 1 < slot.gmax[0] && gy0 + 1 < slot.gmax[1] && gz0 + 1 < slot.gmax[2] {
                    return self.band_limit;
                }
            }
            Some(BrickData::SolidInside) => {
                if gx0 + 1 < slot.gmax[0] && gy0 + 1 < slot.gmax[1] && gz0 + 1 < slot.gmax[2] {
                    return -self.band_limit;
                }
            }
            Some(BrickData::NarrowBand(arr)) => {
                const INV_S: [f64; 3] = [0.25, 0.5, 1.0];
                let level = slot.key.level;
                let shift = 2 - level as u32;
                let s = 1_i32 << shift;
                let inv_s = INV_S[level as usize];
                let ix = ((gx0 - slot.gmin[0]) >> shift) as usize;
                let iy = ((gy0 - slot.gmin[1]) >> shift) as usize;
                let iz = ((gz0 - slot.gmin[2]) >> shift) as usize;
                let cx0 = slot.gmin[0] + (ix as i32) * s;
                let cy0 = slot.gmin[1] + (iy as i32) * s;
                let cz0 = slot.gmin[2] + (iz as i32) * s;
                let tx = ((fx - cx0 as f64) * inv_s) as f32;
                let ty = ((fy - cy0 as f64) * inv_s) as f32;
                let tz = ((fz - cz0 as f64) * inv_s) as f32;
                if ix < 7 && iy < 7 && iz < 7 {
                    let idx = ix + iy * BRICK_DIM + iz * 64;
                    let c000 = arr[idx];
                    let c100 = arr[idx + 1];
                    let c010 = arr[idx + BRICK_DIM];
                    let c110 = arr[idx + BRICK_DIM + 1];
                    let c001 = arr[idx + 64];
                    let c101 = arr[idx + 64 + 1];
                    let c011 = arr[idx + 64 + BRICK_DIM];
                    let c111 = arr[idx + 64 + BRICK_DIM + 1];
                    let c00 = c000 + (c100 - c000) * tx;
                    let c10 = c010 + (c110 - c010) * tx;
                    let c01 = c001 + (c101 - c001) * tx;
                    let c11 = c011 + (c111 - c011) * tx;
                    let c0 = c00 + (c10 - c00) * ty;
                    let c1 = c01 + (c11 - c01) * ty;
                    return c0 + (c1 - c0) * tz;
                }
                let mut c = [0.0_f32; 8];
                for dz in 0..2_usize {
                    let jz = iz + dz;
                    let gzc = cz0 + (dz as i32) * s;
                    for dy in 0..2_usize {
                        let jy = iy + dy;
                        let gyc = cy0 + (dy as i32) * s;
                        for dx in 0..2_usize {
                            let jx = ix + dx;
                            let gxc = cx0 + (dx as i32) * s;
                            let slot_idx = dx + dy * 2 + dz * 4;
                            c[slot_idx] = if jx < 8 && jy < 8 && jz < 8 {
                                arr[jx + jy * BRICK_DIM + jz * 64]
                            } else {
                                self.sample_at_fine(gxc, gyc, gzc)
                            };
                        }
                    }
                }
                let c00 = c[0] + (c[1] - c[0]) * tx;
                let c10 = c[2] + (c[3] - c[2]) * tx;
                let c01 = c[4] + (c[5] - c[4]) * tx;
                let c11 = c[6] + (c[7] - c[6]) * tx;
                let c0 = c00 + (c10 - c00) * ty;
                let c1 = c01 + (c11 - c01) * ty;
                return c0 + (c1 - c0) * tz;
            }
        }
        let tx = (fx - gx0 as f64) as f32;
        let ty = (fy - gy0 as f64) as f32;
        let tz = (fz - gz0 as f64) as f32;

        let c000 = self.sample_at_fine(gx0, gy0, gz0);
        let c100 = self.sample_at_fine(gx0 + 1, gy0, gz0);
        let c010 = self.sample_at_fine(gx0, gy0 + 1, gz0);
        let c110 = self.sample_at_fine(gx0 + 1, gy0 + 1, gz0);
        let c001 = self.sample_at_fine(gx0, gy0, gz0 + 1);
        let c101 = self.sample_at_fine(gx0 + 1, gy0, gz0 + 1);
        let c011 = self.sample_at_fine(gx0, gy0 + 1, gz0 + 1);
        let c111 = self.sample_at_fine(gx0 + 1, gy0 + 1, gz0 + 1);

        let c00 = c000 + (c100 - c000) * tx;
        let c10 = c010 + (c110 - c010) * tx;
        let c01 = c001 + (c101 - c001) * tx;
        let c11 = c011 + (c111 - c011) * tx;
        let c0 = c00 + (c10 - c00) * ty;
        let c1 = c01 + (c11 - c01) * ty;
        c0 + (c1 - c0) * tz
    }

    #[inline]
    fn has_coarser_at(&mut self, gx: i32, gy: i32, gz: i32, my_level: u8) -> bool {
        self.leaf_at_fine(gx, gy, gz)
            .is_some_and(|(k, _)| k.level < my_level)
    }
}

type GridBox = ([i32; 3], [i32; 3]);

struct DirtyEditRegion {
    bounds: GridBox,
    boxes: Vec<GridBox>,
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

impl SparseSdfGrid {
    /// Creates an empty 3-level adaptive octree SDF grid (`0.4 / 0.8 / 1.6 mm`).
    pub fn empty() -> Self {
        Self {
            band_limit: ADAPTIVE_BAND_LIMIT,
            bricks: [
                BrickMap::default(),
                BrickMap::default(),
                BrickMap::default(),
            ],
            brick_verts: BTreeMap::new(),
            brick_quads: BTreeMap::new(),
            last_dirty_bricks: BTreeSet::new(),
            pending_mesh_dirty: Vec::new(),
            full_mesh_dirty: false,
        }
    }

    /// Returns counts of materialized narrow-band and compact solid-inside bricks across all levels.
    pub fn brick_counts(&self) -> SparseBrickCounts {
        let mut narrow_band_bricks = 0usize;
        let mut solid_inside_bricks = 0usize;
        for level_map in &self.bricks {
            for b in level_map.values() {
                match b {
                    BrickData::NarrowBand(_) => narrow_band_bricks += 1,
                    BrickData::SolidInside => solid_inside_bricks += 1,
                }
            }
        }
        SparseBrickCounts {
            narrow_band_bricks,
            solid_inside_bricks,
        }
    }

    /// Builds a 3-level 2:1 balanced adaptive octree SDF grid from a closed `TriangleMesh` with lazy meshing.
    pub fn from_mesh(mesh: &TriangleMesh) -> Self {
        Self::from_mesh_internal(mesh, false)
    }

    fn from_mesh_internal(mesh: &TriangleMesh, build_surface: bool) -> Self {
        let mut grid = Self::empty();
        if mesh.is_empty() {
            return grid;
        }

        let min_ext = mesh.bounding_box_lps().map_or(0.0, |(mn, mx)| {
            (mx[0] - mn[0]).min(mx[1] - mn[1]).min(mx[2] - mn[2]) as f64
        });
        let xy_bins = build_xy_tri_bins(mesh, BASE_CELL_MM);
        let l0_dots = grid.populate_level_from_mesh(mesh, &xy_bins, 0, None, true);

        let mut l1_targets: HashSet<[i32; 3]> = HashSet::new();
        for (&coord, bdata) in &grid.bricks[0] {
            if !matches!(bdata, BrickData::NarrowBand(_)) {
                continue;
            }
            let md = l0_dots.get(&coord).copied().unwrap_or(1.0);
            if min_ext < 42.0 || md < 0.96 {
                for dz in 0..2 {
                    for dy in 0..2 {
                        for dx in 0..2 {
                            l1_targets.insert([
                                coord[0] * 2 + dx,
                                coord[1] * 2 + dy,
                                coord[2] * 2 + dz,
                            ]);
                        }
                    }
                }
            }
        }
        if !l1_targets.is_empty() {
            let mut l0_parents: HashSet<[i32; 3]> = HashSet::new();
            for &c1 in &l1_targets {
                l0_parents.insert([
                    c1[0].div_euclid(2),
                    c1[1].div_euclid(2),
                    c1[2].div_euclid(2),
                ]);
            }
            for p0 in l0_parents {
                grid.bricks[0].remove(&p0);
            }
            let l1_dots =
                grid.populate_level_from_mesh(mesh, &xy_bins, 1, Some(&l1_targets), false);

            let mut l2_targets: HashSet<[i32; 3]> = HashSet::new();
            for (&coord, bdata) in &grid.bricks[1] {
                if !matches!(bdata, BrickData::NarrowBand(_)) {
                    continue;
                }
                let md = l1_dots.get(&coord).copied().unwrap_or(1.0);
                if min_ext < 16.0 || md < 0.82 {
                    for dz in 0..2 {
                        for dy in 0..2 {
                            for dx in 0..2 {
                                l2_targets.insert([
                                    coord[0] * 2 + dx,
                                    coord[1] * 2 + dy,
                                    coord[2] * 2 + dz,
                                ]);
                            }
                        }
                    }
                }
            }
            if !l2_targets.is_empty() {
                let mut l1_parents: HashSet<[i32; 3]> = HashSet::new();
                for &c2 in &l2_targets {
                    l1_parents.insert([
                        c2[0].div_euclid(2),
                        c2[1].div_euclid(2),
                        c2[2].div_euclid(2),
                    ]);
                }
                for p1 in l1_parents {
                    grid.bricks[1].remove(&p1);
                }
                grid.populate_level_from_mesh(mesh, &xy_bins, 2, Some(&l2_targets), false);
            }
        }

        let balance_l1 = grid.collect_unbalanced_l0_children();
        if !balance_l1.is_empty() {
            let mut l0_split: HashSet<[i32; 3]> = HashSet::new();
            let mut nb_l1: HashSet<[i32; 3]> = HashSet::new();
            let mut solid_l1: Vec<[i32; 3]> = Vec::new();
            for (p0, c1, was_solid) in balance_l1 {
                l0_split.insert(p0);
                if was_solid {
                    solid_l1.push(c1);
                } else {
                    nb_l1.insert(c1);
                }
            }
            for p0 in l0_split {
                grid.bricks[0].remove(&p0);
            }
            for c1 in solid_l1 {
                grid.bricks[1].insert(c1, BrickData::SolidInside);
            }
            if !nb_l1.is_empty() {
                grid.populate_level_from_mesh(mesh, &xy_bins, 1, Some(&nb_l1), false);
            }
        }

        let _ = grid.ensure_halo_and_balance(None, None);
        grid.enforce_all_seams();
        if build_surface {
            grid.rebuild_all_surface_bricks();
        } else {
            grid.full_mesh_dirty = !grid.is_empty();
        }
        grid
    }

    fn populate_level_from_mesh(
        &mut self,
        mesh: &TriangleMesh,
        xy_bins: &XyTriBins,
        level: u8,
        filter_coords: Option<&HashSet<[i32; 3]>>,
        mark_interior: bool,
    ) -> BrickMap<f32> {
        let s = level_cell_units(level);
        let bs = level_brick_units(level);
        let h = level_cell_mm(level);
        let h32 = h as f32;
        let init_dist_sq = (2.25 * h32).powi(2);
        let band_limit = self.band_limit;

        let (mut dist_bricks, min_dots) =
            fill_dist_bricks_at_level(mesh, level, filter_coords, true);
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
                            let gy = by * bs + (ly as i32) * s;
                            for lx in 0..BRICK_DIM {
                                let gx = bx * bs + (lx as i32) * s;
                                cast_z_column_spans(
                                    mesh,
                                    xy_bins,
                                    BASE_CELL_MM,
                                    gx,
                                    gy,
                                    &mut scratch,
                                );

                                for (bz, arr) in &mut col_bricks {
                                    for lz in 0..BRICK_DIM {
                                        let gz = *bz * bs + (lz as i32) * s;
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

                                if mark_interior && lx == 0 && ly == 0 && !scratch.spans.is_empty()
                                {
                                    mark_interior_bricks_along_column(
                                        &mut self.bricks[level as usize],
                                        level,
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
                            self.bricks[level as usize].insert(key, BrickData::NarrowBand(arr));
                            compact_brick(&mut self.bricks[level as usize], key, band_limit);
                        }
                    } else if mark_interior {
                        let gx = bx * bs;
                        let gy = by * bs;
                        cast_z_column_spans(mesh, xy_bins, BASE_CELL_MM, gx, gy, &mut scratch);
                        if !scratch.spans.is_empty() {
                            mark_interior_bricks_along_column(
                                &mut self.bricks[level as usize],
                                level,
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
        if let Some(filter) = filter_coords {
            let mut missing_by_xy: XyBrickMap<Vec<i32>> = XyBrickMap::default();
            for &[bx, by, bz] in filter {
                if !self.bricks[level as usize].contains_key(&[bx, by, bz]) {
                    missing_by_xy.entry([bx, by]).or_default().push(bz);
                }
            }
            if !missing_by_xy.is_empty() {
                let mut scratch = ZColumnScratch::default();
                for ([bx, by], bzs) in missing_by_xy {
                    let gx_mid = bx * bs + 4 * s;
                    let gy_mid = by * bs + 4 * s;
                    cast_z_column_spans(mesh, xy_bins, BASE_CELL_MM, gx_mid, gy_mid, &mut scratch);
                    if !scratch.spans.is_empty() {
                        for bz in bzs {
                            let gz_mid = bz * bs + 4 * s;
                            if z_in_spans(gz_mid, &scratch.spans) {
                                self.bricks[level as usize]
                                    .insert([bx, by, bz], BrickData::SolidInside);
                            }
                        }
                    }
                }
            }
        }
        min_dots
    }

    fn collect_unbalanced_l0_children(&self) -> Vec<([i32; 3], [i32; 3], bool)> {
        let mut split_l0: HashSet<[i32; 3]> = HashSet::new();
        for &b2 in self.bricks[2].keys() {
            let x0 = (b2[0] * 8 - 1) >> 5;
            let x1 = (b2[0] * 8 + 8) >> 5;
            let y0 = (b2[1] * 8 - 1) >> 5;
            let y1 = (b2[1] * 8 + 8) >> 5;
            let z0 = (b2[2] * 8 - 1) >> 5;
            let z1 = (b2[2] * 8 + 8) >> 5;
            for lz in z0..=z1 {
                for ly in y0..=y1 {
                    for lx in x0..=x1 {
                        let c0 = [lx, ly, lz];
                        if self.bricks[0].contains_key(&c0) {
                            split_l0.insert(c0);
                        }
                    }
                }
            }
        }
        let mut out = Vec::with_capacity(split_l0.len() * 8);
        for p0 in split_l0 {
            let was_solid = matches!(self.bricks[0].get(&p0), Some(BrickData::SolidInside));
            for dz in 0..2 {
                for dy in 0..2 {
                    for dx in 0..2 {
                        out.push((
                            p0,
                            [p0[0] * 2 + dx, p0[1] * 2 + dy, p0[2] * 2 + dz],
                            was_solid,
                        ));
                    }
                }
            }
        }
        out
    }

    fn has_finer_descendant(&self, level: u8, coord: [i32; 3]) -> bool {
        if level == 2 {
            return false;
        }
        let has_next = !self.bricks[level as usize + 1].is_empty();
        let has_l2 = level == 0 && !self.bricks[2].is_empty();
        if !has_next && !has_l2 {
            return false;
        }
        let c1_lo = [coord[0] * 2, coord[1] * 2, coord[2] * 2];
        for dz in 0..2 {
            for dy in 0..2 {
                for dx in 0..2 {
                    let c1 = [c1_lo[0] + dx, c1_lo[1] + dy, c1_lo[2] + dz];
                    if has_next && self.bricks[level as usize + 1].contains_key(&c1) {
                        return true;
                    }
                    if has_l2 {
                        let c2_lo = [c1[0] * 2, c1[1] * 2, c1[2] * 2];
                        for kz in 0..2 {
                            for ky in 0..2 {
                                for kx in 0..2 {
                                    if self.bricks[2].contains_key(&[
                                        c2_lo[0] + kx,
                                        c2_lo[1] + ky,
                                        c2_lo[2] + kz,
                                    ]) {
                                        return true;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        false
    }

    fn has_coarser_ancestor(&self, level: u8, coord: [i32; 3]) -> bool {
        if level >= 1
            && !self.bricks[level as usize - 1].is_empty()
            && self.bricks[level as usize - 1].contains_key(&[
                coord[0].div_euclid(2),
                coord[1].div_euclid(2),
                coord[2].div_euclid(2),
            ])
        {
            return true;
        }
        if level == 2
            && !self.bricks[0].is_empty()
            && self.bricks[0].contains_key(&[
                coord[0].div_euclid(4),
                coord[1].div_euclid(4),
                coord[2].div_euclid(4),
            ])
        {
            return true;
        }
        false
    }

    fn split_brick_trilinear(&mut self, level: u8, coord: [i32; 3]) {
        if level >= 2 {
            return;
        }
        let Some(existing) = self.bricks[level as usize].get(&coord).cloned() else {
            return;
        };
        if matches!(existing, BrickData::SolidInside) {
            self.bricks[level as usize].remove(&coord);
            let old_key = OctreeKey::new(level, coord);
            self.brick_verts.remove(&old_key);
            self.brick_quads.remove(&old_key);
            for dz in 0..2 {
                for dy in 0..2 {
                    for dx in 0..2 {
                        let child = [coord[0] * 2 + dx, coord[1] * 2 + dy, coord[2] * 2 + dz];
                        self.bricks[level as usize + 1].insert(child, BrickData::SolidInside);
                    }
                }
            }
            return;
        }

        let mut tile = [0.0_f32; TILE_VOXELS];
        let s = level_cell_units(level);
        let bs = 8 * s;
        let g0 = [coord[0] * bs, coord[1] * bs, coord[2] * bs];
        {
            let mut accessor = OctreeAccessor::new(&self.bricks, self.band_limit);
            for lz in 0..TILE_DIM {
                let gz = g0[2] + (lz as i32) * s;
                let z_tile = lz * 81;
                for ly in 0..TILE_DIM {
                    let gy = g0[1] + (ly as i32) * s;
                    let row = z_tile + ly * TILE_DIM;
                    for lx in 0..TILE_DIM {
                        let gx = g0[0] + (lx as i32) * s;
                        tile[row + lx] = accessor.sample_at_fine(gx, gy, gz);
                    }
                }
            }
        }

        self.bricks[level as usize].remove(&coord);
        let old_key = OctreeKey::new(level, coord);
        self.brick_verts.remove(&old_key);
        self.brick_quads.remove(&old_key);

        let next_lvl = level as usize + 1;
        let bl = self.band_limit;
        for cz in 0..2_usize {
            for cy in 0..2_usize {
                for cx in 0..2_usize {
                    let mut arr = Box::new([bl; BRICK_VOXELS]);
                    for lz in 0..BRICK_DIM {
                        let iz = cz * 8 + lz;
                        let z0 = iz >> 1;
                        let fz = ((iz & 1) as f32) * 0.5;
                        for ly in 0..BRICK_DIM {
                            let iy = cy * 8 + ly;
                            let y0 = iy >> 1;
                            let fy = ((iy & 1) as f32) * 0.5;
                            let row_base = lz * 64 + ly * BRICK_DIM;
                            for lx in 0..BRICK_DIM {
                                let ix = cx * 8 + lx;
                                let x0 = ix >> 1;
                                let fx = ((ix & 1) as f32) * 0.5;
                                let idx000 = z0 * 81 + y0 * TILE_DIM + x0;
                                let v000 = tile[idx000];
                                let v100 = tile[idx000 + 1];
                                let v010 = tile[idx000 + TILE_DIM];
                                let v110 = tile[idx000 + TILE_DIM + 1];
                                let v001 = tile[idx000 + 81];
                                let v101 = tile[idx000 + 81 + 1];
                                let v011 = tile[idx000 + 81 + TILE_DIM];
                                let v111 = tile[idx000 + 81 + TILE_DIM + 1];
                                let c00 = v000 + (v100 - v000) * fx;
                                let c10 = v010 + (v110 - v010) * fx;
                                let c01 = v001 + (v101 - v001) * fx;
                                let c11 = v011 + (v111 - v011) * fx;
                                let c0 = c00 + (c10 - c00) * fy;
                                let c1 = c01 + (c11 - c01) * fy;
                                arr[row_base + lx] = (c0 + (c1 - c0) * fz).clamp(-bl, bl);
                            }
                        }
                    }
                    let child = [
                        coord[0] * 2 + cx as i32,
                        coord[1] * 2 + cy as i32,
                        coord[2] * 2 + cz as i32,
                    ];
                    self.bricks[next_lvl].insert(child, BrickData::NarrowBand(arr));
                    compact_brick(&mut self.bricks[next_lvl], child, bl);
                }
            }
        }
    }

    fn enforce_balance_2_to_1_trilinear(
        &mut self,
        mut out_boxes: Option<&mut Vec<GridBox>>,
    ) -> Option<GridBox> {
        let mut to_split: Vec<[i32; 3]> = Vec::new();
        for &b2 in self.bricks[2].keys() {
            let x0 = (b2[0] * 8 - 1) >> 5;
            let x1 = (b2[0] * 8 + 8) >> 5;
            let y0 = (b2[1] * 8 - 1) >> 5;
            let y1 = (b2[1] * 8 + 8) >> 5;
            let z0 = (b2[2] * 8 - 1) >> 5;
            let z1 = (b2[2] * 8 + 8) >> 5;
            for lz in z0..=z1 {
                for ly in y0..=y1 {
                    for lx in x0..=x1 {
                        let c0 = [lx, ly, lz];
                        if self.bricks[0].contains_key(&c0) && !to_split.contains(&c0) {
                            to_split.push(c0);
                        }
                    }
                }
            }
        }
        if to_split.is_empty() {
            return None;
        }
        let mut gmin = [i32::MAX; 3];
        let mut gmax = [i32::MIN; 3];
        for c0 in to_split {
            let b0 = [c0[0] * 32, c0[1] * 32, c0[2] * 32];
            let b1 = [b0[0] + 31, b0[1] + 31, b0[2] + 31];
            for a in 0..3 {
                gmin[a] = gmin[a].min(b0[a]);
                gmax[a] = gmax[a].max(b1[a]);
            }
            if let Some(boxes) = out_boxes.as_deref_mut() {
                boxes.push((b0, b1));
            }
            self.split_brick_trilinear(0, c0);
        }
        Some((gmin, gmax))
    }

    fn ensure_halo_and_balance(
        &mut self,
        bounds_opt: Option<GridBox>,
        mut out_boxes: Option<&mut Vec<GridBox>>,
    ) -> Option<GridBox> {
        let mut cur_bounds = bounds_opt;
        let mut acc_min = [i32::MAX; 3];
        let mut acc_max = [i32::MIN; 3];
        let mut any = false;
        let union = |min_a: &mut [i32; 3], max_a: &mut [i32; 3], b: GridBox| {
            for a in 0..3 {
                min_a[a] = min_a[a].min(b.0[a]);
                max_a[a] = max_a[a].max(b.1[a]);
            }
        };
        for _ in 0..3 {
            if let Some(hb) = self.ensure_surface_halo(cur_bounds, out_boxes.as_deref_mut()) {
                any = true;
                union(&mut acc_min, &mut acc_max, hb);
                if let Some(ref mut cb) = cur_bounds {
                    union(&mut cb.0, &mut cb.1, hb);
                }
            }
            if let Some(bb) = self.enforce_balance_2_to_1_trilinear(out_boxes.as_deref_mut()) {
                any = true;
                union(&mut acc_min, &mut acc_max, bb);
                if let Some(ref mut cb) = cur_bounds {
                    union(&mut cb.0, &mut cb.1, bb);
                }
            } else {
                break;
            }
        }
        any.then_some((acc_min, acc_max))
    }

    fn ensure_surface_halo(
        &mut self,
        bounds_opt: Option<GridBox>,
        mut out_boxes: Option<&mut Vec<GridBox>>,
    ) -> Option<GridBox> {
        let mut probes: Vec<(u8, [i32; 3])> = Vec::new();
        for level in 0..NUM_LEVELS as u8 {
            let s = level_cell_units(level);
            let bs = 8 * s;
            for (&coord, data) in &self.bricks[level as usize] {
                let g0 = [coord[0] * bs, coord[1] * bs, coord[2] * bs];
                if let Some((bmin, bmax)) = bounds_opt
                    && (g0[0] + bs - 1 < bmin[0]
                        || g0[0] > bmax[0]
                        || g0[1] + bs - 1 < bmin[1]
                        || g0[1] > bmax[1]
                        || g0[2] + bs - 1 < bmin[2]
                        || g0[2] > bmax[2])
                {
                    continue;
                }
                let (has_neg_x0, has_neg_y0, has_neg_z0) = match data {
                    BrickData::SolidInside => (true, true, true),
                    BrickData::NarrowBand(arr) => {
                        let mut nx = false;
                        let mut ny = false;
                        let mut nz = false;
                        for lz in 0..BRICK_DIM {
                            let z_off = lz * 64;
                            for ly in 0..BRICK_DIM {
                                let row = z_off + ly * BRICK_DIM;
                                for lx in 0..BRICK_DIM {
                                    if arr[row + lx] < 0.0 {
                                        if lx == 0 {
                                            nx = true;
                                        }
                                        if ly == 0 {
                                            ny = true;
                                        }
                                        if lz == 0 {
                                            nz = true;
                                        }
                                    }
                                }
                            }
                        }
                        (nx, ny, nz)
                    }
                };
                if !has_neg_x0 && !has_neg_y0 && !has_neg_z0 {
                    continue;
                }
                let covered = |nc: [i32; 3]| {
                    self.bricks[level as usize].contains_key(&nc)
                        || self.has_coarser_ancestor(level, nc)
                };
                if has_neg_x0 && !covered([coord[0] - 1, coord[1], coord[2]]) {
                    for lz in 0..BRICK_DIM {
                        for ly in 0..BRICK_DIM {
                            let neg = match data {
                                BrickData::SolidInside => true,
                                BrickData::NarrowBand(arr) => arr[ly * BRICK_DIM + lz * 64] < 0.0,
                            };
                            if neg {
                                probes.push((
                                    level,
                                    [g0[0] - 1, g0[1] + (ly as i32) * s, g0[2] + (lz as i32) * s],
                                ));
                            }
                        }
                    }
                }
                if has_neg_y0 && !covered([coord[0], coord[1] - 1, coord[2]]) {
                    for lz in 0..BRICK_DIM {
                        for lx in 0..BRICK_DIM {
                            let neg = match data {
                                BrickData::SolidInside => true,
                                BrickData::NarrowBand(arr) => arr[lx + lz * 64] < 0.0,
                            };
                            if neg {
                                probes.push((
                                    level,
                                    [g0[0] + (lx as i32) * s, g0[1] - 1, g0[2] + (lz as i32) * s],
                                ));
                            }
                        }
                    }
                }
                if has_neg_z0 && !covered([coord[0], coord[1], coord[2] - 1]) {
                    for ly in 0..BRICK_DIM {
                        for lx in 0..BRICK_DIM {
                            let neg = match data {
                                BrickData::SolidInside => true,
                                BrickData::NarrowBand(arr) => arr[lx + ly * BRICK_DIM] < 0.0,
                            };
                            if neg {
                                probes.push((
                                    level,
                                    [g0[0] + (lx as i32) * s, g0[1] + (ly as i32) * s, g0[2] - 1],
                                ));
                            }
                        }
                    }
                }
                if !covered([coord[0] - 1, coord[1] - 1, coord[2]]) {
                    for lz in 0..BRICK_DIM {
                        let neg = match data {
                            BrickData::SolidInside => true,
                            BrickData::NarrowBand(arr) => arr[lz * 64] < 0.0,
                        };
                        if neg {
                            probes.push((level, [g0[0] - 1, g0[1] - 1, g0[2] + (lz as i32) * s]));
                        }
                    }
                }
                if !covered([coord[0], coord[1] - 1, coord[2] - 1]) {
                    for lx in 0..BRICK_DIM {
                        let neg = match data {
                            BrickData::SolidInside => true,
                            BrickData::NarrowBand(arr) => arr[lx] < 0.0,
                        };
                        if neg {
                            probes.push((level, [g0[0] + (lx as i32) * s, g0[1] - 1, g0[2] - 1]));
                        }
                    }
                }
                if !covered([coord[0] - 1, coord[1], coord[2] - 1]) {
                    for ly in 0..BRICK_DIM {
                        let neg = match data {
                            BrickData::SolidInside => true,
                            BrickData::NarrowBand(arr) => arr[ly * BRICK_DIM] < 0.0,
                        };
                        if neg {
                            probes.push((level, [g0[0] - 1, g0[1] + (ly as i32) * s, g0[2] - 1]));
                        }
                    }
                }
                if !covered([coord[0] - 1, coord[1] - 1, coord[2] - 1]) {
                    let neg_c = match data {
                        BrickData::SolidInside => true,
                        BrickData::NarrowBand(arr) => arr[0] < 0.0,
                    };
                    if neg_c {
                        probes.push((level, [g0[0] - 1, g0[1] - 1, g0[2] - 1]));
                    }
                }
            }
        }

        if probes.is_empty() {
            return None;
        }
        let uncovered: Vec<(u8, [i32; 3])> = {
            let mut acc = OctreeAccessor::new(&self.bricks, self.band_limit);
            probes
                .into_iter()
                .filter(|&(_, p)| acc.leaf_at_fine(p[0], p[1], p[2]).is_none())
                .collect()
        };
        if uncovered.is_empty() {
            return None;
        }

        let halo_val = self.band_limit - 0.05;
        let mut hmin = [i32::MAX; 3];
        let mut hmax = [i32::MIN; 3];
        let mut added = false;
        for (req_lvl, p) in uncovered {
            for hl in req_lvl..=(NUM_LEVELS as u8 - 1) {
                let sh = level_shift(hl);
                let hc = [p[0] >> sh, p[1] >> sh, p[2] >> sh];
                if !self.has_finer_descendant(hl, hc)
                    && !self.has_coarser_ancestor(hl, hc)
                    && !self.bricks[hl as usize].contains_key(&hc)
                {
                    self.bricks[hl as usize].insert(
                        hc,
                        BrickData::NarrowBand(Box::new([halo_val; BRICK_VOXELS])),
                    );
                    let bs = level_brick_units(hl);
                    let b0 = [hc[0] * bs, hc[1] * bs, hc[2] * bs];
                    let b1 = [b0[0] + bs - 1, b0[1] + bs - 1, b0[2] + bs - 1];
                    for a in 0..3 {
                        hmin[a] = hmin[a].min(b0[a]);
                        hmax[a] = hmax[a].max(b1[a]);
                    }
                    if let Some(boxes) = out_boxes.as_deref_mut() {
                        boxes.push((b0, b1));
                    }
                    added = true;
                    break;
                }
            }
        }
        added.then_some((hmin, hmax))
    }

    fn enforce_all_seams(&mut self) {
        let mut fine_keys = Vec::new();
        for level in 1..NUM_LEVELS as u8 {
            for &coord in self.bricks[level as usize].keys() {
                fine_keys.push(OctreeKey::new(level, coord));
            }
        }
        let _ = self.enforce_seam_consistency(&fine_keys, None);
    }

    fn enforce_seam_consistency(
        &mut self,
        fine_keys: &[OctreeKey],
        mut out_boxes: Option<&mut Vec<GridBox>>,
    ) -> Option<GridBox> {
        if self.bricks[0].is_empty() && self.bricks[1].is_empty() {
            return None;
        }
        let mut smin = [i32::MAX; 3];
        let mut smax = [i32::MIN; 3];
        let mut any_changed = false;
        for &key in fine_keys {
            if key.level == 0
                || (key.level == 1 && self.bricks[0].is_empty())
                || (key.level == 2 && self.bricks[1].is_empty() && self.bricks[0].is_empty())
            {
                continue;
            }
            let s = level_cell_units(key.level);
            let bs = 8 * s;
            let g0 = [key.coord[0] * bs, key.coord[1] * bs, key.coord[2] * bs];

            let (cx, cy, cz, cxy, cyz, czx, face_x, face_y, face_z) = {
                let mut acc = OctreeAccessor::new(&self.bricks, self.band_limit);
                let cx = acc.has_coarser_at(g0[0] - 1, g0[1], g0[2], key.level);
                let cy = acc.has_coarser_at(g0[0], g0[1] - 1, g0[2], key.level);
                let cz = acc.has_coarser_at(g0[0], g0[1], g0[2] - 1, key.level);
                let cxy = cx || cy || acc.has_coarser_at(g0[0] - 1, g0[1] - 1, g0[2], key.level);
                let cyz = cy || cz || acc.has_coarser_at(g0[0], g0[1] - 1, g0[2] - 1, key.level);
                let czx = cz || cx || acc.has_coarser_at(g0[0] - 1, g0[1], g0[2] - 1, key.level);
                if !(cx || cy || cz || cxy || cyz || czx) {
                    continue;
                }

                let mut fx = [0.0_f32; 81];
                let mut fy = [0.0_f32; 81];
                let mut fz = [0.0_f32; 81];
                if cx || cxy || czx {
                    for b in (0..=8).step_by(2) {
                        for a in (0..=8).step_by(2) {
                            fx[b * 9 + a] = acc.sample_at_fine(
                                g0[0],
                                g0[1] + (a as i32) * s,
                                g0[2] + (b as i32) * s,
                            );
                        }
                    }
                }
                if cy || cxy || cyz {
                    for b in (0..=8).step_by(2) {
                        for a in (0..=8).step_by(2) {
                            fy[b * 9 + a] = acc.sample_at_fine(
                                g0[0] + (a as i32) * s,
                                g0[1],
                                g0[2] + (b as i32) * s,
                            );
                        }
                    }
                }
                if cz || cyz || czx {
                    for b in (0..=8).step_by(2) {
                        for a in (0..=8).step_by(2) {
                            fz[b * 9 + a] = acc.sample_at_fine(
                                g0[0] + (a as i32) * s,
                                g0[1] + (b as i32) * s,
                                g0[2],
                            );
                        }
                    }
                }
                (cx, cy, cz, cxy, cyz, czx, fx, fy, fz)
            };

            let Some(BrickData::NarrowBand(arr)) =
                self.bricks[key.level as usize].get_mut(&key.coord)
            else {
                continue;
            };
            let bl = self.band_limit;
            let interp_face = |f: &[f32; 81], a: usize, b: usize| -> f32 {
                match (a & 1 == 1, b & 1 == 1) {
                    (true, false) => 0.5 * (f[b * 9 + (a - 1)] + f[b * 9 + (a + 1)]),
                    (false, true) => 0.5 * (f[(b - 1) * 9 + a] + f[(b + 1) * 9 + a]),
                    (true, true) => {
                        0.25 * (f[(b - 1) * 9 + (a - 1)]
                            + f[(b - 1) * 9 + (a + 1)]
                            + f[(b + 1) * 9 + (a - 1)]
                            + f[(b + 1) * 9 + (a + 1)])
                    }
                    (false, false) => f[b * 9 + a],
                }
            };

            let mut brick_changed = false;
            if cx {
                for lz in 0..8 {
                    for ly in 0..8 {
                        if (ly & 1 == 1) || (lz & 1 == 1) {
                            let idx = ly * BRICK_DIM + lz * 64;
                            let nv = interp_face(&face_x, ly, lz).clamp(-bl, bl);
                            if (nv - arr[idx]).abs() > 1e-6 {
                                arr[idx] = nv;
                                brick_changed = true;
                            }
                        }
                    }
                }
            }
            if cy {
                for lz in 0..8 {
                    for lx in 0..8 {
                        if (lx & 1 == 1) || (lz & 1 == 1) {
                            let idx = lx + lz * 64;
                            let nv = interp_face(&face_y, lx, lz).clamp(-bl, bl);
                            if (nv - arr[idx]).abs() > 1e-6 {
                                arr[idx] = nv;
                                brick_changed = true;
                            }
                        }
                    }
                }
            }
            if cz {
                for ly in 0..8 {
                    for lx in 0..8 {
                        if (lx & 1 == 1) || (ly & 1 == 1) {
                            let idx = lx + ly * BRICK_DIM;
                            let nv = interp_face(&face_z, lx, ly).clamp(-bl, bl);
                            if (nv - arr[idx]).abs() > 1e-6 {
                                arr[idx] = nv;
                                brick_changed = true;
                            }
                        }
                    }
                }
            }
            if cxy && !cx && !cy {
                for lz in (1..8).step_by(2) {
                    let idx = lz * 64;
                    let nv = interp_face(&face_x, 0, lz).clamp(-bl, bl);
                    if (nv - arr[idx]).abs() > 1e-6 {
                        arr[idx] = nv;
                        brick_changed = true;
                    }
                }
            }
            if cyz && !cy && !cz {
                for lx in (1..8).step_by(2) {
                    let nv = interp_face(&face_y, lx, 0).clamp(-bl, bl);
                    if (nv - arr[lx]).abs() > 1e-6 {
                        arr[lx] = nv;
                        brick_changed = true;
                    }
                }
            }
            if czx && !cz && !cx {
                for ly in (1..8).step_by(2) {
                    let idx = ly * BRICK_DIM;
                    let nv = interp_face(&face_z, 0, ly).clamp(-bl, bl);
                    if (nv - arr[idx]).abs() > 1e-6 {
                        arr[idx] = nv;
                        brick_changed = true;
                    }
                }
            }
            if brick_changed {
                any_changed = true;
                let b1 = [g0[0] + bs - 1, g0[1] + bs - 1, g0[2] + bs - 1];
                for a in 0..3 {
                    smin[a] = smin[a].min(g0[a]);
                    smax[a] = smax[a].max(b1[a]);
                }
                if let Some(boxes) = out_boxes.as_deref_mut() {
                    boxes.push((g0, b1));
                }
            }
        }
        any_changed.then_some((smin, smax))
    }

    fn fill_tile_and_stencil(
        &self,
        key: OctreeKey,
        tile: &mut [f32; TILE_VOXELS],
        stencil: &mut [f32; STENCIL_VOXELS],
    ) -> (bool, bool) {
        let s = level_cell_units(key.level);
        let bs = 8 * s;
        let g0 = [key.coord[0] * bs, key.coord[1] * bs, key.coord[2] * bs];
        let mut accessor = OctreeAccessor::new(&self.bricks, self.band_limit);
        let mut has_neg = false;
        let mut has_pos = false;

        match self.bricks[key.level as usize].get(&key.coord) {
            Some(BrickData::SolidInside) => {
                let neg_lim = -self.band_limit;
                for lz in 0..BRICK_DIM {
                    let t_zoff = lz * 81;
                    for ly in 0..BRICK_DIM {
                        let dst = t_zoff + ly * TILE_DIM;
                        tile[dst..dst + BRICK_DIM].fill(neg_lim);
                    }
                }
                has_neg = true;
            }
            Some(BrickData::NarrowBand(arr)) => {
                for lz in 0..BRICK_DIM {
                    let s_zoff = lz * 64;
                    let t_zoff = lz * 81;
                    for ly in 0..BRICK_DIM {
                        let src = s_zoff + ly * BRICK_DIM;
                        let dst = t_zoff + ly * TILE_DIM;
                        for lx in 0..BRICK_DIM {
                            let v = arr[src + lx];
                            if v < 0.0 {
                                has_neg = true;
                            } else {
                                has_pos = true;
                            }
                            tile[dst + lx] = v;
                        }
                    }
                }
            }
            None => {
                let pos_lim = self.band_limit;
                for lz in 0..BRICK_DIM {
                    let t_zoff = lz * 81;
                    for ly in 0..BRICK_DIM {
                        let dst = t_zoff + ly * TILE_DIM;
                        tile[dst..dst + BRICK_DIM].fill(pos_lim);
                    }
                }
                has_pos = true;
            }
        }

        for tz in 0..TILE_DIM {
            let gz = g0[2] + (tz as i32) * s;
            let t_zoff = tz * 81;
            for ty in 0..TILE_DIM {
                let gy = g0[1] + (ty as i32) * s;
                let t_row = t_zoff + ty * TILE_DIM;
                let tx_start = if tz < BRICK_DIM && ty < BRICK_DIM {
                    BRICK_DIM
                } else {
                    0
                };
                for tx in tx_start..TILE_DIM {
                    let gx = g0[0] + (tx as i32) * s;
                    let v = accessor.sample_at_fine(gx, gy, gz);
                    if v < 0.0 {
                        has_neg = true;
                    } else {
                        has_pos = true;
                    }
                    tile[t_row + tx] = v;
                }
            }
        }

        if !has_neg || !has_pos {
            return (has_neg, has_pos);
        }

        for tz in 0..TILE_DIM {
            let sz_off = (tz + 1) * STENCIL_DIM * STENCIL_DIM;
            let tz_off = tz * 81;
            for ty in 0..TILE_DIM {
                let src = tz_off + ty * TILE_DIM;
                let dst = sz_off + (ty + 1) * STENCIL_DIM + 1;
                stencil[dst..dst + TILE_DIM].copy_from_slice(&tile[src..src + TILE_DIM]);
            }
        }

        for sz in 0..STENCIL_DIM {
            let gz = g0[2] + (sz as i32 - 1) * s;
            let sz_off = sz * STENCIL_DIM * STENCIL_DIM;
            let on_z_border = sz == 0 || sz == STENCIL_DIM - 1;
            for sy in 0..STENCIL_DIM {
                let gy = g0[1] + (sy as i32 - 1) * s;
                let s_row = sz_off + sy * STENCIL_DIM;
                if on_z_border || sy == 0 || sy == STENCIL_DIM - 1 {
                    for sx in 0..STENCIL_DIM {
                        let gx = g0[0] + (sx as i32 - 1) * s;
                        stencil[s_row + sx] = accessor.sample_at_fine(gx, gy, gz);
                    }
                } else {
                    stencil[s_row] = accessor.sample_at_fine(g0[0] - s, gy, gz);
                    stencil[s_row + STENCIL_DIM - 1] =
                        accessor.sample_at_fine(g0[0] + (STENCIL_DIM as i32 - 2) * s, gy, gz);
                }
            }
        }
        (has_neg, has_pos)
    }

    fn rebuild_all_surface_bricks(&mut self) {
        self.brick_verts.clear();
        self.brick_quads.clear();
        let mut all_keys = Vec::new();
        for level in 0..NUM_LEVELS as u8 {
            for &coord in self.bricks[level as usize].keys() {
                all_keys.push(OctreeKey::new(level, coord));
            }
        }
        let mut tile = [0.0_f32; TILE_VOXELS];
        let mut stencil = [0.0_f32; STENCIL_VOXELS];
        for &k in &all_keys {
            self.rebuild_vert_brick(k, &mut tile, &mut stencil);
        }
        for &k in &all_keys {
            self.rebuild_quad_brick(k);
        }
        self.prune_empty_halo_bricks(&all_keys);
    }

    fn rebuild_dirty_surface_bricks(&mut self, dirty_boxes: &[GridBox]) {
        if dirty_boxes.is_empty() {
            return;
        }
        let mut d_union_min = [i32::MAX; 3];
        let mut d_union_max = [i32::MIN; 3];
        for &(d_min, d_max) in dirty_boxes {
            for a in 0..3 {
                d_union_min[a] = d_union_min[a].min(d_min[a]);
                d_union_max[a] = d_union_max[a].max(d_max[a]);
            }
        }
        let mut vert_targets = Vec::new();
        for level in 0..NUM_LEVELS as u8 {
            let bs = level_brick_units(level);
            for &coord in self.bricks[level as usize].keys() {
                let g0 = [coord[0] * bs, coord[1] * bs, coord[2] * bs];
                if !(0..3).all(|a| g0[a] + bs + 4 >= d_union_min[a] && g0[a] - 4 <= d_union_max[a])
                {
                    continue;
                }
                let overlaps = dirty_boxes.iter().any(|&(d_min, d_max)| {
                    (0..3).all(|a| g0[a] + bs + 4 >= d_min[a] && g0[a] - 4 <= d_max[a])
                });
                if overlaps {
                    vert_targets.push(OctreeKey::new(level, coord));
                }
            }
        }
        if vert_targets.is_empty() {
            return;
        }

        let mut tile = [0.0_f32; TILE_VOXELS];
        let mut stencil = [0.0_f32; STENCIL_VOXELS];
        let mut vboxes: Vec<GridBox> = Vec::with_capacity(vert_targets.len());
        let mut v_union_min = [i32::MAX; 3];
        let mut v_union_max = [i32::MIN; 3];
        for &k in &vert_targets {
            if self.rebuild_vert_brick(k, &mut tile, &mut stencil) {
                let bs = level_brick_units(k.level);
                let vmin = [k.coord[0] * bs, k.coord[1] * bs, k.coord[2] * bs];
                let vmax = [vmin[0] + bs, vmin[1] + bs, vmin[2] + bs];
                for a in 0..3 {
                    v_union_min[a] = v_union_min[a].min(vmin[a]);
                    v_union_max[a] = v_union_max[a].max(vmax[a]);
                }
                vboxes.push((vmin, vmax));
            }
        }
        if vboxes.is_empty() {
            self.prune_empty_halo_bricks(&vert_targets);
            return;
        }

        let mut quad_targets = Vec::new();
        for level in 0..NUM_LEVELS as u8 {
            let bs = level_brick_units(level);
            for &coord in self.bricks[level as usize].keys() {
                let g0 = [coord[0] * bs, coord[1] * bs, coord[2] * bs];
                if !(0..3).all(|a| g0[a] - 1 < v_union_max[a] && g0[a] + bs >= v_union_min[a]) {
                    continue;
                }
                let overlaps = vboxes.iter().any(|&(vmin, vmax)| {
                    (0..3).all(|a| g0[a] - 1 < vmax[a] && g0[a] + bs >= vmin[a])
                });
                if overlaps {
                    quad_targets.push(OctreeKey::new(level, coord));
                }
            }
        }
        for k in quad_targets {
            self.rebuild_quad_brick(k);
        }
        self.prune_empty_halo_bricks(&vert_targets);
    }

    fn prune_empty_halo_bricks(&mut self, candidates: &[OctreeKey]) {
        let outside_thresh = self.band_limit - 0.1;
        for &k in candidates {
            if self.brick_verts.contains_key(&k) {
                continue;
            }
            let drop = matches!(
                self.bricks[k.level as usize].get(&k.coord),
                Some(BrickData::NarrowBand(arr)) if arr.iter().all(|&v| v >= outside_thresh)
            );
            if drop {
                self.bricks[k.level as usize].remove(&k.coord);
                self.brick_quads.remove(&k);
            }
        }
    }

    fn rebuild_vert_brick(
        &mut self,
        key: OctreeKey,
        tile: &mut [f32; TILE_VOXELS],
        stencil: &mut [f32; STENCIL_VOXELS],
    ) -> bool {
        let had_verts = self.brick_verts.contains_key(&key);
        let (has_neg, has_pos) = self.fill_tile_and_stencil(key, tile, stencil);
        if !has_neg || !has_pos {
            self.brick_verts.remove(&key);
            return had_verts;
        }

        let h = level_cell_mm(key.level);
        let gx_base = (key.coord[0] * 8) as f64;
        let gy_base = (key.coord[1] * 8) as f64;
        let gz_base = (key.coord[2] * 8) as f64;

        let mut positions = Vec::new();
        let mut normals = Vec::new();
        let mut qef_sharp_flags = Vec::new();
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

                    let mut cross_pts = [[0.0_f64; 3]; 12];
                    let mut cross_norms = [[0.0_f64; 3]; 12];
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
                            let px = ax + t * (bx - ax);
                            let py = ay + t * (by - ay);
                            let pz = az + t * (bz - az);

                            let na = corner_stencil_grad(stencil, lx, ly, lz, ca);
                            let nb = corner_stencil_grad(stencil, lx, ly, lz, cb);
                            let nx = na[0] + t * (nb[0] - na[0]);
                            let ny = na[1] + t * (nb[1] - na[1]);
                            let nz = na[2] + t * (nb[2] - na[2]);
                            let n_len = (nx * nx + ny * ny + nz * nz).sqrt();
                            let unit_n = if n_len > 1e-8 {
                                [nx / n_len, ny / n_len, nz / n_len]
                            } else {
                                na
                            };

                            cross_pts[crossings] = [px, py, pz];
                            cross_norms[crossings] = unit_n;
                            sum[0] += px;
                            sum[1] += py;
                            sum[2] += pz;
                            crossings += 1;
                        }
                    }
                    if crossings == 0 {
                        continue;
                    }

                    let mut cell_min_dot = 1.0_f64;
                    for i in 0..crossings {
                        let ni = cross_norms[i];
                        for nj in &cross_norms[(i + 1)..crossings] {
                            let dot = ni[0] * nj[0] + ni[1] * nj[1] + ni[2] * nj[2];
                            if dot < cell_min_dot {
                                cell_min_dot = dot;
                            }
                        }
                    }

                    let inv = 1.0 / crossings as f64;
                    let mut u = sum[0] * inv;
                    let mut v = sum[1] * inv;
                    let mut w = sum[2] * inv;
                    let mut is_qef_sharp = false;

                    let norm = if cell_min_dot < 0.94 {
                        let (q_pos, delta_len, q_norm) = solve_hermite_qef_svd(
                            &cross_pts[..crossings],
                            &cross_norms[..crossings],
                            [u, v, w],
                        );
                        u = q_pos[0];
                        v = q_pos[1];
                        w = q_pos[2];
                        is_qef_sharp = delta_len > 0.04;
                        if let Some(qn) = q_norm {
                            qn
                        } else {
                            let mut tu = u;
                            let mut tv = v;
                            let mut tw = w;
                            project_to_trilinear_zero(&vals, &mut tu, &mut tv, &mut tw)
                        }
                    } else {
                        project_to_trilinear_zero(&vals, &mut u, &mut v, &mut w)
                    };

                    let pos = [
                        ((gx_base + lx as f64 + u) * h) as f32,
                        ((gy_base + ly as f64 + v) * h) as f32,
                        ((gz_base + lz as f64 + w) * h) as f32,
                    ];
                    let local_id = positions.len() as u16;
                    positions.push(pos);
                    normals.push(norm);
                    qef_sharp_flags.push(is_qef_sharp);
                    cell_to_local[c_row + lx] = local_id;
                }
            }
        }

        if positions.is_empty() {
            self.brick_verts.remove(&key);
            had_verts
        } else {
            self.brick_verts.insert(
                key,
                BrickVertChunk {
                    positions,
                    normals,
                    qef_sharp_flags,
                    cell_to_local,
                },
            );
            true
        }
    }

    fn rebuild_quad_brick(&mut self, key: OctreeKey) {
        let Some(v_self) = self.brick_verts.get(&key) else {
            self.brick_quads.remove(&key);
            return;
        };

        let mut accessor = OctreeAccessor::new(&self.bricks, self.band_limit);
        let s = level_cell_units(key.level);
        let hs = s >> 1;
        let bs = 8 * s;
        let g0 = [key.coord[0] * bs, key.coord[1] * bs, key.coord[2] * bs];

        let mut internal_tris = Vec::new();
        let mut neighbor_keys: Vec<OctreeKey> = vec![key];
        let mut boundary_tris = Vec::new();
        let mut signed_vol6_mm3 = 0.0_f64;
        let mut area_mm2 = 0.0_f64;

        let leaf_level_at = |acc: &mut OctreeAccessor<'_>, gx: i32, gy: i32, gz: i32| -> u8 {
            acc.leaf_at_fine(gx, gy, gz).map_or(0, |(k, _)| k.level)
        };

        let mut emit_minimal_edge =
            |acc: &mut OctreeAccessor<'_>,
             p0: [i32; 3],
             p1: [i32; 3],
             dual_cells: [[i32; 3]; 4]| {
                let s0 = acc.sample_at_fine(p0[0], p0[1], p0[2]) < 0.0;
                let s1 = acc.sample_at_fine(p1[0], p1[1], p1[2]) < 0.0;
                if s0 == s1 {
                    return;
                }

                let mut verts = [(key, 0u16); 4];
                for (i, c) in dual_cells.iter().enumerate() {
                    let Some((nb_key, _)) = acc.leaf_at_fine(c[0], c[1], c[2]) else {
                        return;
                    };
                    let Some(chunk) = self.brick_verts.get(&nb_key) else {
                        return;
                    };
                    let ns = level_cell_units(nb_key.level);
                    let nbs = 8 * ns;
                    let nlx = ((c[0] - nb_key.coord[0] * nbs) / ns).clamp(0, 7) as usize;
                    let nly = ((c[1] - nb_key.coord[1] * nbs) / ns).clamp(0, 7) as usize;
                    let nlz = ((c[2] - nb_key.coord[2] * nbs) / ns).clamp(0, 7) as usize;
                    let lid = chunk.cell_to_local[nlx + nly * BRICK_DIM + nlz * 64];
                    if lid == u16::MAX {
                        return;
                    }
                    verts[i] = (nb_key, lid);
                }

                let mut uniq = [(key, 0u16); 4];
                let mut ulen = 0usize;
                for v in verts {
                    if ulen == 0 || uniq[ulen - 1] != v {
                        uniq[ulen] = v;
                        ulen += 1;
                    }
                }
                if ulen > 1 && uniq[ulen - 1] == uniq[0] {
                    ulen -= 1;
                }
                if ulen < 3 {
                    return;
                }

                let tris_buf: [[(OctreeKey, u16); 3]; 2];
                let tri_count = if ulen == 3 {
                    tris_buf = [
                        if !s0 {
                            [uniq[0], uniq[2], uniq[1]]
                        } else {
                            [uniq[0], uniq[1], uniq[2]]
                        },
                        [uniq[0], uniq[1], uniq[2]],
                    ];
                    1
                } else if !s0 {
                    tris_buf = [[uniq[0], uniq[2], uniq[1]], [uniq[0], uniq[3], uniq[2]]];
                    2
                } else {
                    tris_buf = [[uniq[0], uniq[1], uniq[2]], [uniq[0], uniq[2], uniq[3]]];
                    2
                };

                for t in &tris_buf[..tri_count] {
                    if let (Some(c0), Some(c1), Some(c2)) = (
                        self.brick_verts.get(&t[0].0),
                        self.brick_verts.get(&t[1].0),
                        self.brick_verts.get(&t[2].0),
                    ) && let (Some(&p0w), Some(&p1w), Some(&p2w)) = (
                        c0.positions.get(t[0].1 as usize),
                        c1.positions.get(t[1].1 as usize),
                        c2.positions.get(t[2].1 as usize),
                    ) {
                        let v0 = DVec3::new(p0w[0] as f64, p0w[1] as f64, p0w[2] as f64);
                        let v1 = DVec3::new(p1w[0] as f64, p1w[1] as f64, p1w[2] as f64);
                        let v2 = DVec3::new(p2w[0] as f64, p2w[1] as f64, p2w[2] as f64);
                        signed_vol6_mm3 += v0.dot(v1.cross(v2));
                        area_mm2 += 0.5 * (v1 - v0).cross(v2 - v0).length();
                    }

                    if t[0].0 == key && t[1].0 == key && t[2].0 == key {
                        internal_tris.push([t[0].1, t[1].1, t[2].1]);
                    } else {
                        let mut codes = [(0u8, 0u16); 3];
                        for (slot, &(nk, vid)) in codes.iter_mut().zip(t.iter()) {
                            let idx = if let Some(pos) = neighbor_keys.iter().position(|&k| k == nk)
                            {
                                pos as u8
                            } else {
                                let pos = neighbor_keys.len() as u8;
                                neighbor_keys.push(nk);
                                pos
                            };
                            *slot = (idx, vid);
                        }
                        boundary_tris.push(codes);
                    }
                }
            };

        for lz in 0..BRICK_DIM {
            let gz = g0[2] + (lz as i32) * s;
            for ly in 0..BRICK_DIM {
                let gy = g0[1] + (ly as i32) * s;
                for lx in 0..BRICK_DIM {
                    if v_self.cell_to_local[lx + ly * BRICK_DIM + lz * 64] == u16::MAX {
                        continue;
                    }
                    let gx = g0[0] + (lx as i32) * s;

                    let x_max_l = key
                        .level
                        .max(leaf_level_at(&mut accessor, gx, gy - 1, gz - 1))
                        .max(leaf_level_at(&mut accessor, gx, gy, gz - 1))
                        .max(leaf_level_at(&mut accessor, gx, gy - 1, gz));
                    if x_max_l <= key.level {
                        emit_minimal_edge(
                            &mut accessor,
                            [gx, gy, gz],
                            [gx + s, gy, gz],
                            [
                                [gx, gy - 1, gz - 1],
                                [gx, gy, gz - 1],
                                [gx, gy, gz],
                                [gx, gy - 1, gz],
                            ],
                        );
                    } else {
                        emit_minimal_edge(
                            &mut accessor,
                            [gx, gy, gz],
                            [gx + hs, gy, gz],
                            [
                                [gx, gy - 1, gz - 1],
                                [gx, gy, gz - 1],
                                [gx, gy, gz],
                                [gx, gy - 1, gz],
                            ],
                        );
                        emit_minimal_edge(
                            &mut accessor,
                            [gx + hs, gy, gz],
                            [gx + s, gy, gz],
                            [
                                [gx + hs, gy - 1, gz - 1],
                                [gx + hs, gy, gz - 1],
                                [gx + hs, gy, gz],
                                [gx + hs, gy - 1, gz],
                            ],
                        );
                    }

                    let y_max_l = key
                        .level
                        .max(leaf_level_at(&mut accessor, gx - 1, gy, gz - 1))
                        .max(leaf_level_at(&mut accessor, gx - 1, gy, gz))
                        .max(leaf_level_at(&mut accessor, gx, gy, gz - 1));
                    if y_max_l <= key.level {
                        emit_minimal_edge(
                            &mut accessor,
                            [gx, gy, gz],
                            [gx, gy + s, gz],
                            [
                                [gx - 1, gy, gz - 1],
                                [gx - 1, gy, gz],
                                [gx, gy, gz],
                                [gx, gy, gz - 1],
                            ],
                        );
                    } else {
                        emit_minimal_edge(
                            &mut accessor,
                            [gx, gy, gz],
                            [gx, gy + hs, gz],
                            [
                                [gx - 1, gy, gz - 1],
                                [gx - 1, gy, gz],
                                [gx, gy, gz],
                                [gx, gy, gz - 1],
                            ],
                        );
                        emit_minimal_edge(
                            &mut accessor,
                            [gx, gy + hs, gz],
                            [gx, gy + s, gz],
                            [
                                [gx - 1, gy + hs, gz - 1],
                                [gx - 1, gy + hs, gz],
                                [gx, gy + hs, gz],
                                [gx, gy + hs, gz - 1],
                            ],
                        );
                    }

                    let z_max_l = key
                        .level
                        .max(leaf_level_at(&mut accessor, gx - 1, gy - 1, gz))
                        .max(leaf_level_at(&mut accessor, gx, gy - 1, gz))
                        .max(leaf_level_at(&mut accessor, gx - 1, gy, gz));
                    if z_max_l <= key.level {
                        emit_minimal_edge(
                            &mut accessor,
                            [gx, gy, gz],
                            [gx, gy, gz + s],
                            [
                                [gx - 1, gy - 1, gz],
                                [gx, gy - 1, gz],
                                [gx, gy, gz],
                                [gx - 1, gy, gz],
                            ],
                        );
                    } else {
                        emit_minimal_edge(
                            &mut accessor,
                            [gx, gy, gz],
                            [gx, gy, gz + hs],
                            [
                                [gx - 1, gy - 1, gz],
                                [gx, gy - 1, gz],
                                [gx, gy, gz],
                                [gx - 1, gy, gz],
                            ],
                        );
                        emit_minimal_edge(
                            &mut accessor,
                            [gx, gy, gz + hs],
                            [gx, gy, gz + s],
                            [
                                [gx - 1, gy - 1, gz + hs],
                                [gx, gy - 1, gz + hs],
                                [gx, gy, gz + hs],
                                [gx - 1, gy, gz + hs],
                            ],
                        );
                    }

                    if hs > 0 && leaf_level_at(&mut accessor, gx - 1, gy, gz) > key.level {
                        for gz_e in [gz, gz + hs] {
                            emit_minimal_edge(
                                &mut accessor,
                                [gx, gy + hs, gz_e],
                                [gx, gy + hs, gz_e + hs],
                                [
                                    [gx - 1, gy + hs - 1, gz_e],
                                    [gx, gy + hs - 1, gz_e],
                                    [gx, gy + hs, gz_e],
                                    [gx - 1, gy + hs, gz_e],
                                ],
                            );
                        }
                        for gy_e in [gy, gy + hs] {
                            emit_minimal_edge(
                                &mut accessor,
                                [gx, gy_e, gz + hs],
                                [gx, gy_e + hs, gz + hs],
                                [
                                    [gx - 1, gy_e, gz + hs - 1],
                                    [gx - 1, gy_e, gz + hs],
                                    [gx, gy_e, gz + hs],
                                    [gx, gy_e, gz + hs - 1],
                                ],
                            );
                        }
                    }

                    if hs > 0 && leaf_level_at(&mut accessor, gx, gy - 1, gz) > key.level {
                        for gz_e in [gz, gz + hs] {
                            emit_minimal_edge(
                                &mut accessor,
                                [gx + hs, gy, gz_e],
                                [gx + hs, gy, gz_e + hs],
                                [
                                    [gx + hs - 1, gy - 1, gz_e],
                                    [gx + hs, gy - 1, gz_e],
                                    [gx + hs, gy, gz_e],
                                    [gx + hs - 1, gy, gz_e],
                                ],
                            );
                        }
                        for gx_e in [gx, gx + hs] {
                            emit_minimal_edge(
                                &mut accessor,
                                [gx_e, gy, gz + hs],
                                [gx_e + hs, gy, gz + hs],
                                [
                                    [gx_e, gy - 1, gz + hs - 1],
                                    [gx_e, gy, gz + hs - 1],
                                    [gx_e, gy, gz + hs],
                                    [gx_e, gy - 1, gz + hs],
                                ],
                            );
                        }
                    }

                    if hs > 0 && leaf_level_at(&mut accessor, gx, gy, gz - 1) > key.level {
                        for gy_e in [gy, gy + hs] {
                            emit_minimal_edge(
                                &mut accessor,
                                [gx + hs, gy_e, gz],
                                [gx + hs, gy_e + hs, gz],
                                [
                                    [gx + hs - 1, gy_e, gz - 1],
                                    [gx + hs - 1, gy_e, gz],
                                    [gx + hs, gy_e, gz],
                                    [gx + hs, gy_e, gz - 1],
                                ],
                            );
                        }
                        for gx_e in [gx, gx + hs] {
                            emit_minimal_edge(
                                &mut accessor,
                                [gx_e, gy + hs, gz],
                                [gx_e + hs, gy + hs, gz],
                                [
                                    [gx_e, gy + hs - 1, gz - 1],
                                    [gx_e, gy + hs, gz - 1],
                                    [gx_e, gy + hs, gz],
                                    [gx_e, gy + hs - 1, gz],
                                ],
                            );
                        }
                    }
                }
            }
        }

        if internal_tris.is_empty() && boundary_tris.is_empty() {
            self.brick_quads.remove(&key);
        } else {
            self.brick_quads.insert(
                key,
                BrickQuadChunk {
                    internal_tris,
                    neighbor_keys,
                    boundary_tris,
                    signed_vol6_mm3,
                    area_mm2,
                },
            );
        }
    }

    /// Returns `(volume_cc, triangle_count, surface_area_cm2)` directly from cached octree chunks.
    pub fn cached_metrics(&self) -> (f64, usize, f64) {
        let mut vol6 = 0.0_f64;
        let mut area_mm2 = 0.0_f64;
        let mut tris = 0usize;
        for qc in self.brick_quads.values() {
            vol6 += qc.signed_vol6_mm3;
            area_mm2 += qc.area_mm2;
            tris += qc.internal_tris.len() + qc.boundary_tris.len();
        }
        ((vol6 / 6.0).abs() / 1000.0, tris, area_mm2 / 100.0)
    }

    /// Flattens cached per-brick Dual Contouring chunks into a `TriangleMesh`.
    pub fn extract_mesh(&self) -> TriangleMesh {
        let mut total_verts = 0usize;
        let mut brick_bases: HashMap<OctreeKey, u32> =
            HashMap::with_capacity(self.brick_verts.len());
        for (&b, vc) in &self.brick_verts {
            brick_bases.insert(b, total_verts as u32);
            total_verts += vc.positions.len();
        }
        if total_verts == 0 {
            return TriangleMesh::default();
        }

        let mut total_indices = 0usize;
        for qc in self.brick_quads.values() {
            total_indices += (qc.internal_tris.len() + qc.boundary_tris.len()) * 3;
        }

        let mut positions = Vec::with_capacity(total_verts);
        let mut normals = Vec::with_capacity(total_verts);
        let mut indices = Vec::with_capacity(total_indices);

        for vc in self.brick_verts.values() {
            positions.extend_from_slice(&vc.positions);
            normals.extend_from_slice(&vc.normals);
        }

        for (&key, qc) in &self.brick_quads {
            let Some(&base_self) = brick_bases.get(&key) else {
                continue;
            };
            for &[a, vb, c] in &qc.internal_tris {
                indices.push(base_self + a as u32);
                indices.push(base_self + vb as u32);
                indices.push(base_self + c as u32);
            }
            if !qc.boundary_tris.is_empty() {
                let mut nb_bases: Vec<u32> = Vec::with_capacity(qc.neighbor_keys.len());
                for nk in &qc.neighbor_keys {
                    nb_bases.push(brick_bases.get(nk).copied().unwrap_or(u32::MAX));
                }
                for &[(ca, ia), (cb, ib), (cc, ic)] in &qc.boundary_tris {
                    let ba = nb_bases.get(ca as usize).copied().unwrap_or(u32::MAX);
                    let bb = nb_bases.get(cb as usize).copied().unwrap_or(u32::MAX);
                    let bc = nb_bases.get(cc as usize).copied().unwrap_or(u32::MAX);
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

    /// Samples the signed distance (mm, `< 0` inside) at an arbitrary LPS coordinate.
    pub fn sample_lps(&self, p_lps: [f64; 3]) -> f32 {
        let inv_base = 1.0 / BASE_CELL_MM;
        let gx = (p_lps[0] * inv_base).round() as i32;
        let gy = (p_lps[1] * inv_base).round() as i32;
        let gz = (p_lps[2] * inv_base).round() as i32;
        let mut accessor = OctreeAccessor::new(&self.bricks, self.band_limit);
        accessor.sample_at_fine(gx, gy, gz)
    }

    fn finalize_dirty_edit(&mut self, region: DirtyEditRegion) {
        let mut rebuild_min = region.bounds.0;
        let mut rebuild_max = region.bounds.1;
        let mut dirty_boxes = region.boxes;
        if let Some((hb_min, hb_max)) =
            self.ensure_halo_and_balance(Some((rebuild_min, rebuild_max)), Some(&mut dirty_boxes))
        {
            for a in 0..3 {
                rebuild_min[a] = rebuild_min[a].min(hb_min[a]);
                rebuild_max[a] = rebuild_max[a].max(hb_max[a]);
            }
        }
        let collect_fine_in = |grid: &Self, bmin: [i32; 3], bmax: [i32; 3]| -> Vec<OctreeKey> {
            let mut keys = Vec::new();
            for level in 1..NUM_LEVELS as u8 {
                let bs = level_brick_units(level);
                for &coord in grid.bricks[level as usize].keys() {
                    let g0 = [coord[0] * bs, coord[1] * bs, coord[2] * bs];
                    if (0..3).all(|a| g0[a] + bs + 16 >= bmin[a] && g0[a] - 16 <= bmax[a]) {
                        keys.push(OctreeKey::new(level, coord));
                    }
                }
            }
            keys
        };
        let fine_keys = collect_fine_in(self, rebuild_min, rebuild_max);
        if let Some((sb_min, sb_max)) =
            self.enforce_seam_consistency(&fine_keys, Some(&mut dirty_boxes))
        {
            for a in 0..3 {
                rebuild_min[a] = rebuild_min[a].min(sb_min[a]);
                rebuild_max[a] = rebuild_max[a].max(sb_max[a]);
            }
        }
        let red_keys = self.collect_narrow_band_in_boxes(&dirty_boxes, 8);
        let red_boxes = self.redistance_bricks(&red_keys, 2);
        dirty_boxes.extend(red_boxes);
        for &(rmin, rmax) in &dirty_boxes {
            for a in 0..3 {
                rebuild_min[a] = rebuild_min[a].min(rmin[a]);
                rebuild_max[a] = rebuild_max[a].max(rmax[a]);
            }
        }
        let fine_keys_after = collect_fine_in(self, rebuild_min, rebuild_max);
        let _ = self.enforce_seam_consistency(&fine_keys_after, Some(&mut dirty_boxes));
        if self.pending_mesh_dirty.len() + dirty_boxes.len() > 512 {
            self.pending_mesh_dirty.clear();
            self.full_mesh_dirty = true;
        } else {
            self.pending_mesh_dirty.extend(dirty_boxes);
        }
    }

    fn split_coarse_bricks_in_aabb(
        &mut self,
        target_level: u8,
        fg_lo: [i32; 3],
        fg_hi: [i32; 3],
        dirty_fg_min: &mut [i32; 3],
        dirty_fg_max: &mut [i32; 3],
        dirty_boxes: &mut Vec<([i32; 3], [i32; 3])>,
    ) -> bool {
        let mut split_any = false;
        for coarse_lvl in 0..target_level {
            let sh = level_shift(coarse_lvl);
            let bs = level_brick_units(coarse_lvl);
            let bx0 = (fg_lo[0] - bs) >> sh;
            let bx1 = (fg_hi[0] + bs) >> sh;
            let by0 = (fg_lo[1] - bs) >> sh;
            let by1 = (fg_hi[1] + bs) >> sh;
            let bz0 = (fg_lo[2] - bs) >> sh;
            let bz1 = (fg_hi[2] + bs) >> sh;
            let mut split_coords = Vec::new();
            for bz in bz0..=bz1 {
                for by in by0..=by1 {
                    for bx in bx0..=bx1 {
                        let c = [bx, by, bz];
                        if self.bricks[coarse_lvl as usize].contains_key(&c) {
                            let c0 = [bx * bs, by * bs, bz * bs];
                            let c1 = [c0[0] + bs - 1, c0[1] + bs - 1, c0[2] + bs - 1];
                            if (0..3).all(|a| c1[a] >= fg_lo[a] && c0[a] <= fg_hi[a]) {
                                split_coords.push(c);
                            }
                        }
                    }
                }
            }
            for c in split_coords {
                self.split_brick_trilinear(coarse_lvl, c);
                split_any = true;
                let b0 = [c[0] * bs, c[1] * bs, c[2] * bs];
                let b1 = [b0[0] + bs - 1, b0[1] + bs - 1, b0[2] + bs - 1];
                dirty_boxes.push((b0, b1));
                for a in 0..3 {
                    dirty_fg_min[a] = dirty_fg_min[a].min(b0[a]);
                    dirty_fg_max[a] = dirty_fg_max[a].max(b1[a]);
                }
            }
        }
        split_any
    }

    fn apply_slab(&mut self, input: &ObliqueSlabCsgInput<'_>, bounds: SlabBoundsUv) {
        if let Some(region) = self.apply_slab_bricks(input, bounds) {
            self.finalize_dirty_edit(region);
        }
    }

    /// Unions (`erase = false`) or subtracts (`erase = true`) a 3D spherical capsule along `(a_lps, b_lps)`.
    pub fn apply_sphere_capsule_3d(
        &mut self,
        a_lps: [f64; 3],
        b_lps: [f64; 3],
        radius_mm: f64,
        erase: bool,
    ) {
        if let Some(region) = self.apply_sphere_capsule_bricks(a_lps, b_lps, radius_mm, erase) {
            self.finalize_dirty_edit(region);
        }
    }

    fn apply_sphere_capsule_bricks(
        &mut self,
        a_lps: [f64; 3],
        b_lps: [f64; 3],
        radius_mm: f64,
        erase: bool,
    ) -> Option<DirtyEditRegion> {
        if radius_mm <= 0.1 {
            return None;
        }
        let target_level: u8 = if radius_mm <= 6.0 {
            2
        } else if radius_mm <= 11.5 {
            1
        } else {
            0
        };
        let inv_base = 1.0 / BASE_CELL_MM;
        let pad = 2.5 * level_cell_mm(target_level);
        let reach = radius_mm + pad;
        let mut fg_lo = [0_i32; 3];
        let mut fg_hi = [0_i32; 3];
        for axis in 0..3 {
            let mn = a_lps[axis].min(b_lps[axis]) - reach;
            let mx = a_lps[axis].max(b_lps[axis]) + reach;
            fg_lo[axis] = (mn * inv_base).floor() as i32;
            fg_hi[axis] = (mx * inv_base).ceil() as i32;
        }

        let mut dirty_fg_min = [i32::MAX; 3];
        let mut dirty_fg_max = [i32::MIN; 3];
        let mut dirty_boxes = Vec::new();
        let mut any_changed = self.split_coarse_bricks_in_aabb(
            target_level,
            fg_lo,
            fg_hi,
            &mut dirty_fg_min,
            &mut dirty_fg_max,
            &mut dirty_boxes,
        );
        let mut dirty_keys = BTreeSet::new();
        let a_v = DVec3::from(a_lps);
        let b_v = DVec3::from(b_lps);
        let band_limit = self.band_limit;
        let inner_limit = radius_mm - band_limit as f64;

        for level in target_level..NUM_LEVELS as u8 {
            let s = level_cell_units(level);
            let bs = level_brick_units(level);
            let sh = level_shift(level);
            let h_lvl = level_cell_mm(level);
            let bx_lo = fg_lo[0] >> sh;
            let bx_hi = fg_hi[0] >> sh;
            let by_lo = fg_lo[1] >> sh;
            let by_hi = fg_hi[1] >> sh;
            let bz_lo = fg_lo[2] >> sh;
            let bz_hi = fg_hi[2] >> sh;
            let brick_half_diag = 3.5 * h_lvl * 1.732_050_8 + 0.5 * h_lvl;

            for bz in bz_lo..=bz_hi {
                for by in by_lo..=by_hi {
                    for bx in bx_lo..=bx_hi {
                        let coord = [bx, by, bz];
                        let okey = OctreeKey::new(level, coord);
                        let existing_state = match self.bricks[level as usize].get(&coord) {
                            Some(BrickData::SolidInside) => Some(true),
                            Some(BrickData::NarrowBand(_)) => Some(false),
                            None => None,
                        };
                        match existing_state {
                            Some(true) if !erase => continue,
                            Some(_) => {}
                            None => {
                                let parent_subdivided = level > target_level && {
                                    let p = [
                                        coord[0].div_euclid(2),
                                        coord[1].div_euclid(2),
                                        coord[2].div_euclid(2),
                                    ];
                                    self.has_finer_descendant(level - 1, p)
                                };
                                if erase
                                    || (level != target_level && !parent_subdivided)
                                    || self.has_finer_descendant(level, coord)
                                    || self.has_coarser_ancestor(level, coord)
                                {
                                    continue;
                                }
                            }
                        }

                        let brick_center = DVec3::new(
                            (bx as f64 * 8.0 + 3.5) * h_lvl,
                            (by as f64 * 8.0 + 3.5) * h_lvl,
                            (bz as f64 * 8.0 + 3.5) * h_lvl,
                        );
                        let dist_c = dist_point_to_segment_3d(brick_center, a_v, b_v);
                        if dist_c > reach + brick_half_diag {
                            continue;
                        }
                        let g0 = [bx * bs, by * bs, bz * bs];
                        let b1 = [g0[0] + bs - 1, g0[1] + bs - 1, g0[2] + bs - 1];
                        if inner_limit > 0.0 && dist_c + brick_half_diag <= inner_limit {
                            if !erase {
                                if existing_state != Some(true) {
                                    self.bricks[level as usize]
                                        .insert(coord, BrickData::SolidInside);
                                    self.brick_verts.remove(&okey);
                                    self.brick_quads.remove(&okey);
                                    dirty_boxes.push((g0, b1));
                                    for a in 0..3 {
                                        dirty_fg_min[a] = dirty_fg_min[a].min(g0[a]);
                                        dirty_fg_max[a] = dirty_fg_max[a].max(b1[a]);
                                    }
                                    any_changed = true;
                                }
                                continue;
                            }
                            if existing_state.is_some() {
                                self.bricks[level as usize].remove(&coord);
                                self.brick_verts.remove(&okey);
                                self.brick_quads.remove(&okey);
                                dirty_boxes.push((g0, b1));
                                for a in 0..3 {
                                    dirty_fg_min[a] = dirty_fg_min[a].min(g0[a]);
                                    dirty_fg_max[a] = dirty_fg_max[a].max(b1[a]);
                                }
                                any_changed = true;
                            }
                            continue;
                        }

                        let lx0 = ((fg_lo[0] - bx * bs).div_euclid(s)).clamp(0, 7) as usize;
                        let lx1 = ((fg_hi[0] - bx * bs).div_euclid(s)).clamp(0, 7) as usize;
                        let ly0 = ((fg_lo[1] - by * bs).div_euclid(s)).clamp(0, 7) as usize;
                        let ly1 = ((fg_hi[1] - by * bs).div_euclid(s)).clamp(0, 7) as usize;
                        let lz0 = ((fg_lo[2] - bz * bs).div_euclid(s)).clamp(0, 7) as usize;
                        let lz1 = ((fg_hi[2] - bz * bs).div_euclid(s)).clamp(0, 7) as usize;
                        let ctx = SphereCapsuleBrickEval {
                            s,
                            g0,
                            lx_range: [lx0, lx1],
                            ly_range: [ly0, ly1],
                            lz_range: [lz0, lz1],
                            a_v,
                            b_v,
                            radius_mm,
                            reach,
                            erase,
                            band_limit,
                        };

                        if existing_state == Some(false) {
                            let mut changed = false;
                            if let Some(BrickData::NarrowBand(arr)) =
                                self.bricks[level as usize].get_mut(&coord)
                            {
                                changed = apply_sphere_to_existing_brick(
                                    arr,
                                    &ctx,
                                    &mut dirty_fg_min,
                                    &mut dirty_fg_max,
                                );
                            }
                            if changed {
                                any_changed = true;
                                dirty_boxes.push((g0, b1));
                                dirty_keys.insert(okey);
                                compact_brick(&mut self.bricks[level as usize], coord, band_limit);
                                if !self.bricks[level as usize].contains_key(&coord) {
                                    self.brick_verts.remove(&okey);
                                    self.brick_quads.remove(&okey);
                                }
                            }
                        } else {
                            let init_val = if existing_state == Some(true) {
                                -band_limit
                            } else {
                                band_limit
                            };
                            if let Some(arr) = apply_sphere_to_uniform_brick(
                                init_val,
                                &ctx,
                                &mut dirty_fg_min,
                                &mut dirty_fg_max,
                            ) {
                                any_changed = true;
                                dirty_boxes.push((g0, b1));
                                dirty_keys.insert(okey);
                                self.bricks[level as usize]
                                    .insert(coord, BrickData::NarrowBand(arr));
                                compact_brick(&mut self.bricks[level as usize], coord, band_limit);
                                if !self.bricks[level as usize].contains_key(&coord) {
                                    self.brick_verts.remove(&okey);
                                    self.brick_quads.remove(&okey);
                                }
                            }
                        }
                    }
                }
            }
        }

        if any_changed {
            self.last_dirty_bricks = dirty_keys;
            Some(DirtyEditRegion {
                bounds: (dirty_fg_min, dirty_fg_max),
                boxes: dirty_boxes,
            })
        } else {
            None
        }
    }

    fn apply_slab_bricks(
        &mut self,
        input: &ObliqueSlabCsgInput<'_>,
        bounds: SlabBoundsUv,
    ) -> Option<DirtyEditRegion> {
        let target_level: u8 = match input.shape {
            SlabShape2D::Capsule { radius_mm, .. } => {
                if radius_mm <= 6.5 {
                    2
                } else if radius_mm <= 18.0 {
                    1
                } else {
                    0
                }
            }
            SlabShape2D::Polygon(_) => {
                let span = (bounds.cu_max - bounds.cu_min).min(bounds.cv_max - bounds.cv_min);
                if span <= 14.0 { 2 } else { 1 }
            }
        };

        let inv_base = 1.0 / BASE_CELL_MM;
        let slab_pad = bounds.half_t + 2.5 * level_cell_mm(target_level);
        let (slab_min, slab_max) = slab_lps_aabb(
            input.frame,
            bounds.cu_min,
            bounds.cu_max,
            bounds.cv_min,
            bounds.cv_max,
            slab_pad,
        );

        let fg_lo = [
            (slab_min[0] * inv_base).floor() as i32,
            (slab_min[1] * inv_base).floor() as i32,
            (slab_min[2] * inv_base).floor() as i32,
        ];
        let fg_hi = [
            (slab_max[0] * inv_base).ceil() as i32,
            (slab_max[1] * inv_base).ceil() as i32,
            (slab_max[2] * inv_base).ceil() as i32,
        ];

        let mut dirty_fg_min = [i32::MAX; 3];
        let mut dirty_fg_max = [i32::MIN; 3];
        let mut dirty_boxes = Vec::new();
        let mut dirty_keys = BTreeSet::new();
        let mut any_changed = self.split_coarse_bricks_in_aabb(
            target_level,
            fg_lo,
            fg_hi,
            &mut dirty_fg_min,
            &mut dirty_fg_max,
            &mut dirty_boxes,
        );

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

        for level in target_level..NUM_LEVELS as u8 {
            let s = level_cell_units(level);
            let bs = level_brick_units(level);
            let sh = level_shift(level);
            let h_lvl = level_cell_mm(level);
            let bx_lo = fg_lo[0] >> sh;
            let bx_hi = fg_hi[0] >> sh;
            let by_lo = fg_lo[1] >> sh;
            let by_hi = fg_hi[1] >> sh;
            let bz_lo = fg_lo[2] >> sh;
            let bz_hi = fg_hi[2] >> sh;
            let brick_half_diag = 3.5 * h_lvl * 1.732_050_8 + 0.5 * h_lvl;

            for bz in bz_lo..=bz_hi {
                for by in by_lo..=by_hi {
                    for bx in bx_lo..=bx_hi {
                        let coord = [bx, by, bz];
                        let okey = OctreeKey::new(level, coord);

                        let existing_state = match self.bricks[level as usize].get(&coord) {
                            Some(BrickData::SolidInside) => Some(true),
                            Some(BrickData::NarrowBand(_)) => Some(false),
                            None => None,
                        };
                        match existing_state {
                            Some(true) if !erase => continue,
                            Some(_) => {}
                            None => {
                                let parent_subdivided = level > target_level && {
                                    let p = [
                                        coord[0].div_euclid(2),
                                        coord[1].div_euclid(2),
                                        coord[2].div_euclid(2),
                                    ];
                                    self.has_finer_descendant(level - 1, p)
                                };
                                if erase
                                    || (level != target_level && !parent_subdivided)
                                    || self.has_finer_descendant(level, coord)
                                    || self.has_coarser_ancestor(level, coord)
                                {
                                    continue;
                                }
                            }
                        }

                        let brick_center = DVec3::new(
                            (bx as f64 * 8.0 + 3.5) * h_lvl,
                            (by as f64 * 8.0 + 3.5) * h_lvl,
                            (bz as f64 * 8.0 + 3.5) * h_lvl,
                        );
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

                        let lx0 = ((fg_lo[0] - bx * bs).div_euclid(s)).clamp(0, 7) as usize;
                        let lx1 = ((fg_hi[0] - bx * bs).div_euclid(s)).clamp(0, 7) as usize;
                        let ly0 = ((fg_lo[1] - by * bs).div_euclid(s)).clamp(0, 7) as usize;
                        let ly1 = ((fg_hi[1] - by * bs).div_euclid(s)).clamp(0, 7) as usize;
                        let lz0 = ((fg_lo[2] - bz * bs).div_euclid(s)).clamp(0, 7) as usize;
                        let lz1 = ((fg_hi[2] - bz * bs).div_euclid(s)).clamp(0, 7) as usize;

                        let slab_ctx = SlabBrickEval {
                            s,
                            h: h_lvl,
                            g0: [bx * bs, by * bs, bz * bs],
                            lx_range: [lx0, lx1],
                            ly_range: [ly0, ly1],
                            lz_range: [lz0, lz1],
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

                        if existing_state == Some(false) {
                            let mut existing_changed = false;
                            if let Some(BrickData::NarrowBand(arr)) =
                                self.bricks[level as usize].get_mut(&coord)
                            {
                                existing_changed = apply_slab_to_existing_brick(
                                    arr,
                                    &slab_ctx,
                                    &mut dirty_fg_min,
                                    &mut dirty_fg_max,
                                );
                            }
                            if existing_changed {
                                any_changed = true;
                                let g0 = [bx * bs, by * bs, bz * bs];
                                dirty_boxes
                                    .push((g0, [g0[0] + bs - 1, g0[1] + bs - 1, g0[2] + bs - 1]));
                                dirty_keys.insert(okey);
                                compact_brick(&mut self.bricks[level as usize], coord, band_limit);
                            }
                        } else {
                            let init_val = if existing_state == Some(true) {
                                -band_limit
                            } else {
                                band_limit
                            };
                            if let Some(arr) = apply_slab_to_uniform_brick(
                                init_val,
                                &slab_ctx,
                                &mut dirty_fg_min,
                                &mut dirty_fg_max,
                            ) {
                                any_changed = true;
                                let g0 = [bx * bs, by * bs, bz * bs];
                                dirty_boxes
                                    .push((g0, [g0[0] + bs - 1, g0[1] + bs - 1, g0[2] + bs - 1]));
                                dirty_keys.insert(okey);
                                self.bricks[level as usize]
                                    .insert(coord, BrickData::NarrowBand(arr));
                                compact_brick(&mut self.bricks[level as usize], coord, band_limit);
                            }
                        }
                    }
                }
            }
        }

        if any_changed {
            self.last_dirty_bricks = dirty_keys;
            Some(DirtyEditRegion {
                bounds: (dirty_fg_min, dirty_fg_max),
                boxes: dirty_boxes,
            })
        } else {
            None
        }
    }

    fn coarsen_solid_inside_siblings(&mut self) -> bool {
        let mut changed = false;
        for fine_lvl in (1..NUM_LEVELS).rev() {
            let parent_candidates: BTreeSet<[i32; 3]> = self.bricks[fine_lvl]
                .iter()
                .filter_map(|(&c, d)| {
                    matches!(d, BrickData::SolidInside).then_some([
                        c[0].div_euclid(2),
                        c[1].div_euclid(2),
                        c[2].div_euclid(2),
                    ])
                })
                .collect();
            for p in parent_candidates {
                let mut all_solid = true;
                for dz in 0..2 {
                    for dy in 0..2 {
                        for dx in 0..2 {
                            let child = [p[0] * 2 + dx, p[1] * 2 + dy, p[2] * 2 + dz];
                            if !matches!(
                                self.bricks[fine_lvl].get(&child),
                                Some(BrickData::SolidInside)
                            ) {
                                all_solid = false;
                            }
                        }
                    }
                }
                if all_solid {
                    for dz in 0..2 {
                        for dy in 0..2 {
                            for dx in 0..2 {
                                self.bricks[fine_lvl].remove(&[
                                    p[0] * 2 + dx,
                                    p[1] * 2 + dy,
                                    p[2] * 2 + dz,
                                ]);
                            }
                        }
                    }
                    self.bricks[fine_lvl - 1].insert(p, BrickData::SolidInside);
                    changed = true;
                }
            }
        }
        changed
    }

    /// Applies OpenVDB-style volume-preserving mean-curvature flow smoothing across all octree leaf levels.
    pub fn apply_curvature_smooth(&mut self, iterations: usize) {
        let iters = iterations.clamp(1, 20);
        let band_limit = self.band_limit;
        let vol_target_cc = self.volume_cc();
        let approx_area_mm2 = self
            .cached_metrics()
            .2
            .mul_add(100.0, 0.0)
            .max((vol_target_cc * 1000.0).cbrt().powi(2) * 4.836)
            .max(1.0);

        let mut apron = [0.0_f32; APRON_VOXELS];
        let plane_stride = APRON_DIM * APRON_DIM;
        let mut touched_keys: Vec<OctreeKey> = Vec::new();
        for _ in 0..iters {
            let mut nb_keys: Vec<OctreeKey> = Vec::new();
            for level in 0..NUM_LEVELS as u8 {
                for (&coord, v) in &self.bricks[level as usize] {
                    if matches!(v, BrickData::NarrowBand(_)) {
                        nb_keys.push(OctreeKey::new(level, coord));
                    }
                }
            }
            if nb_keys.is_empty() {
                break;
            }

            let mut updated: Vec<(OctreeKey, Box<[f32; BRICK_VOXELS]>)> =
                Vec::with_capacity(nb_keys.len());
            {
                let mut accessor = OctreeAccessor::new(&self.bricks, band_limit);
                for &key in &nb_keys {
                    let Some(BrickData::NarrowBand(cur_arr)) =
                        self.bricks[key.level as usize].get(&key.coord)
                    else {
                        continue;
                    };
                    let h32 = level_cell_mm(key.level) as f32;
                    let smooth_band = (2.5 * h32).min(band_limit);
                    if cur_arr.iter().all(|&v| v.abs() > smooth_band) {
                        continue;
                    }
                    self.load_ghost_apron_10(key, cur_arr, &mut accessor, &mut apron);
                    let mut next_arr = cur_arr.clone();
                    for lz in 0..BRICK_DIM {
                        let a_z = (lz + 1) * plane_stride;
                        let row_z = lz * 64;
                        for ly in 0..BRICK_DIM {
                            let a_zy = a_z + (ly + 1) * APRON_DIM;
                            let row = row_z + ly * BRICK_DIM;
                            for lx in 0..BRICK_DIM {
                                let aidx = a_zy + lx + 1;
                                let lidx = row + lx;
                                let d = apron[aidx];
                                if d.abs() > smooth_band {
                                    continue;
                                }

                                let dxp = apron[aidx + 1];
                                let dxm = apron[aidx - 1];
                                let dyp = apron[aidx + APRON_DIM];
                                let dym = apron[aidx - APRON_DIM];
                                let dzp = apron[aidx + plane_stride];
                                let dzm = apron[aidx - plane_stride];

                                let lap = dxp + dxm + dyp + dym + dzp + dzm - 6.0 * d;
                                let gx_d = 0.5 * (dxp - dxm);
                                let gy_d = 0.5 * (dyp - dym);
                                let gz_d = 0.5 * (dzp - dzm);
                                let g_len = (gx_d * gx_d + gy_d * gy_d + gz_d * gz_d).sqrt();
                                if g_len > 1e-4 {
                                    let weight = (1.0 - d.abs() / smooth_band).max(0.0);
                                    let step = (0.10 * lap).clamp(-0.30 * h32, 0.30 * h32);
                                    next_arr[lidx] =
                                        (d + weight * step).clamp(-band_limit, band_limit);
                                }
                            }
                        }
                    }
                    updated.push((key, next_arr));
                }
            }

            self.last_dirty_bricks.clear();
            touched_keys.clear();
            for (key, arr) in updated {
                self.bricks[key.level as usize].insert(key.coord, BrickData::NarrowBand(arr));
                self.last_dirty_bricks.insert(key);
                touched_keys.push(key);
            }
            let vol_after_cc = self.volume_cc();
            let delta_mm3 = (vol_target_cc - vol_after_cc) * 1000.0;
            let max_shift = 0.30 * level_cell_mm(1);
            let shift = (delta_mm3 / approx_area_mm2).clamp(-max_shift, max_shift) as f32;
            if shift.abs() > 1e-5 {
                for level in 0..NUM_LEVELS as u8 {
                    let nb_restore: Vec<[i32; 3]> = self.bricks[level as usize]
                        .iter()
                        .filter_map(|(&k, v)| matches!(v, BrickData::NarrowBand(_)).then_some(k))
                        .collect();
                    for coord in nb_restore {
                        if let Some(BrickData::NarrowBand(arr)) =
                            self.bricks[level as usize].get_mut(&coord)
                        {
                            for val in arr.iter_mut() {
                                *val = (*val - shift).clamp(-band_limit, band_limit);
                            }
                        }
                        compact_brick(&mut self.bricks[level as usize], coord, band_limit);
                    }
                }
            } else {
                for &key in &touched_keys {
                    compact_brick(&mut self.bricks[key.level as usize], key.coord, band_limit);
                }
            }
            let _ = self.ensure_halo_and_balance(None, None);
            self.enforce_all_seams();
        }
        let _ = self.redistance_bricks(&touched_keys, 1);
        self.enforce_all_seams();
        self.brick_verts.clear();
        self.brick_quads.clear();
        self.pending_mesh_dirty.clear();
        self.full_mesh_dirty = !self.is_empty();
    }

    /// Generates an inspectable 3D/2D debug snapshot of adaptive octree macro-tiles, levels `L0/L1/L2`,
    /// interior bricks, dirty edit bricks, and QEF/Hermite normal needles.
    pub fn debug_snapshot(&self) -> SdfDebugSnapshot {
        let counts = self.brick_counts();
        let macro_span = 32.0 * level_cell_mm(0) as f32;

        let mut macro_coords: BTreeSet<[i32; 3]> = BTreeSet::new();
        let mut boxes = Vec::with_capacity(
            self.bricks[0].len() + self.bricks[1].len() + self.bricks[2].len() + 16,
        );
        let mut l0_bricks = 0usize;
        let mut l1_bricks = 0usize;
        let mut l2_bricks = 0usize;
        let mut finest_level = 0u8;

        for level in 0..NUM_LEVELS as u8 {
            let brick_span = 8.0 * level_cell_mm(level) as f32;
            let sh_to_macro = 6 - level as i32;
            for (&b, data) in &self.bricks[level as usize] {
                if !self.bricks[level as usize].is_empty() && level > finest_level {
                    finest_level = level;
                }
                macro_coords.insert([
                    (b[0] * 8) >> sh_to_macro,
                    (b[1] * 8) >> sh_to_macro,
                    (b[2] * 8) >> sh_to_macro,
                ]);
                let min_lps = [
                    b[0] as f32 * brick_span,
                    b[1] as f32 * brick_span,
                    b[2] as f32 * brick_span,
                ];
                let max_lps = [
                    min_lps[0] + brick_span,
                    min_lps[1] + brick_span,
                    min_lps[2] + brick_span,
                ];
                let key = OctreeKey::new(level, b);
                let kind = match data {
                    BrickData::SolidInside => SdfDebugBoxKind::SolidInside,
                    BrickData::NarrowBand(_) => {
                        match level {
                            0 => l0_bricks += 1,
                            1 => l1_bricks += 1,
                            _ => l2_bricks += 1,
                        }
                        if self.last_dirty_bricks.contains(&key) {
                            SdfDebugBoxKind::DirtyRecent
                        } else {
                            match level {
                                2 => SdfDebugBoxKind::NarrowBandL2,
                                1 => SdfDebugBoxKind::NarrowBandL1,
                                _ => SdfDebugBoxKind::NarrowBandL0,
                            }
                        }
                    }
                };
                boxes.push(SdfDebugBox {
                    min_lps,
                    max_lps,
                    kind,
                });
            }
        }

        for m in macro_coords {
            let min_lps = [
                m[0] as f32 * macro_span,
                m[1] as f32 * macro_span,
                m[2] as f32 * macro_span,
            ];
            let max_lps = [
                min_lps[0] + macro_span,
                min_lps[1] + macro_span,
                min_lps[2] + macro_span,
            ];
            boxes.push(SdfDebugBox {
                min_lps,
                max_lps,
                kind: SdfDebugBoxKind::MacroTile,
            });
        }

        let spacing_mm = level_cell_mm(finest_level);
        let needle_len = (spacing_mm as f32 * 2.2).max(1.2);
        let mut qef_sharp_verts = 0usize;
        let mut sharp_samples = Vec::new();
        let mut regular_samples = Vec::new();

        for vc in self.brick_verts.values() {
            for ((&p, &n), &is_sharp) in vc
                .positions
                .iter()
                .zip(vc.normals.iter())
                .zip(vc.qef_sharp_flags.iter())
            {
                let tip = [
                    p[0] + n[0] * needle_len,
                    p[1] + n[1] * needle_len,
                    p[2] + n[2] * needle_len,
                ];
                let sample = SdfDebugNormalSample {
                    origin_lps: p,
                    tip_lps: tip,
                    is_qef_sharp: is_sharp,
                };
                if is_sharp {
                    qef_sharp_verts += 1;
                    sharp_samples.push(sample);
                } else {
                    regular_samples.push(sample);
                }
            }
        }

        let mut normals = Vec::with_capacity(600);
        let sharp_step = (sharp_samples.len() / 300).max(1);
        for s in sharp_samples.into_iter().step_by(sharp_step).take(300) {
            normals.push(s);
        }
        let rem = 600usize.saturating_sub(normals.len());
        if let Some(q) = regular_samples.len().checked_div(rem) {
            let reg_step = q.max(1);
            for s in regular_samples.into_iter().step_by(reg_step).take(rem) {
                normals.push(s);
            }
        }

        SdfDebugSnapshot {
            spacing_mm,
            narrow_band_bricks: counts.narrow_band_bricks,
            solid_inside_bricks: counts.solid_inside_bricks,
            l0_bricks,
            l1_bricks,
            l2_bricks,
            dirty_bricks: self.last_dirty_bricks.len(),
            qef_sharp_verts,
            boxes,
            normals,
        }
    }

    fn ancestor_data(&self, level: u8, coord: [i32; 3]) -> Option<&BrickData> {
        for anc_lvl in (0..level).rev() {
            let step = 1_i32 << (level - anc_lvl);
            let anc_coord = [
                coord[0].div_euclid(step),
                coord[1].div_euclid(step),
                coord[2].div_euclid(step),
            ];
            if let Some(d) = self.bricks[anc_lvl as usize].get(&anc_coord) {
                return Some(d);
            }
        }
        None
    }

    fn copy_subtree_into(&self, level: u8, coord: [i32; 3], out: &mut Self) {
        if let Some(d) = self.bricks[level as usize].get(&coord) {
            out.bricks[level as usize].insert(coord, d.clone());
            return;
        }
        if let Some(anc) = self.ancestor_data(level, coord) {
            match anc {
                BrickData::SolidInside => {
                    out.bricks[level as usize].insert(coord, BrickData::SolidInside);
                }
                BrickData::NarrowBand(_) => {
                    let s = level_cell_units(level);
                    let bs = 8 * s;
                    let g0 = [coord[0] * bs, coord[1] * bs, coord[2] * bs];
                    let mut acc = OctreeAccessor::new(&self.bricks, self.band_limit);
                    let mut arr = Box::new([out.band_limit; BRICK_VOXELS]);
                    for lz in 0..BRICK_DIM {
                        let gz = g0[2] + (lz as i32) * s;
                        for ly in 0..BRICK_DIM {
                            let gy = g0[1] + (ly as i32) * s;
                            let row = lz * 64 + ly * BRICK_DIM;
                            for lx in 0..BRICK_DIM {
                                let gx = g0[0] + (lx as i32) * s;
                                arr[row + lx] = acc
                                    .sample_at_fine(gx, gy, gz)
                                    .clamp(-out.band_limit, out.band_limit);
                            }
                        }
                    }
                    out.bricks[level as usize].insert(coord, BrickData::NarrowBand(arr));
                    compact_brick(&mut out.bricks[level as usize], coord, out.band_limit);
                }
            }
            return;
        }
        if level < 2 {
            for dz in 0..2 {
                for dy in 0..2 {
                    for dx in 0..2 {
                        self.copy_subtree_into(
                            level + 1,
                            [coord[0] * 2 + dx, coord[1] * 2 + dy, coord[2] * 2 + dz],
                            out,
                        );
                    }
                }
            }
        }
    }

    fn subtree_uniform_kind(&self, level: u8, coord: [i32; 3]) -> Option<bool> {
        if let Some(d) = self.bricks[level as usize].get(&coord) {
            return match d {
                BrickData::SolidInside => Some(true),
                BrickData::NarrowBand(_) => None,
            };
        }
        if let Some(anc) = self.ancestor_data(level, coord) {
            return match anc {
                BrickData::SolidInside => Some(true),
                BrickData::NarrowBand(_) => None,
            };
        }
        if self.has_finer_descendant(level, coord) {
            None
        } else {
            Some(false)
        }
    }

    /// Combines two adaptive sparse octree SDFs with union, intersection, or subtraction.
    pub fn boolean_with(&self, other: &Self, op: BooleanOp) -> Self {
        match (self.is_empty(), other.is_empty(), op) {
            (true, _, BooleanOp::Union) => {
                let mut out = other.clone();
                out.strip_transient_caches();
                return out;
            }
            (_, true, BooleanOp::Union | BooleanOp::Subtract) => {
                let mut out = self.clone();
                out.strip_transient_caches();
                return out;
            }
            (true, _, BooleanOp::Intersect | BooleanOp::Subtract)
            | (_, true, BooleanOp::Intersect) => return Self::empty(),
            _ => {}
        }

        let mut out = Self::empty();
        let mut l0_roots: BTreeSet<[i32; 3]> = BTreeSet::new();
        for level in 0..NUM_LEVELS {
            for &coord in self.bricks[level].keys().chain(other.bricks[level].keys()) {
                l0_roots.insert([
                    coord[0].div_euclid(1 << level),
                    coord[1].div_euclid(1 << level),
                    coord[2].div_euclid(1 << level),
                ]);
            }
        }
        for c0 in l0_roots {
            merge_boolean_cell(self, other, op, 0, c0, &mut out);
        }
        if out.prune_if_no_interior() {
            return out;
        }

        out.coarsen_solid_inside_siblings();
        let _ = out.ensure_halo_and_balance(None, None);
        out.enforce_all_seams();
        if !out.last_dirty_bricks.is_empty() {
            let dirty_boxes: Vec<GridBox> = out
                .last_dirty_bricks
                .iter()
                .map(|key| {
                    let bs = level_brick_units(key.level);
                    let g0 = [key.coord[0] * bs, key.coord[1] * bs, key.coord[2] * bs];
                    (g0, [g0[0] + bs - 1, g0[1] + bs - 1, g0[2] + bs - 1])
                })
                .collect();
            let red_keys = out.collect_narrow_band_in_boxes(&dirty_boxes, 8);
            let _ = out.redistance_bricks(&red_keys, 2);
            let bl = out.band_limit;
            for key in red_keys {
                compact_brick(&mut out.bricks[key.level as usize], key.coord, bl);
            }
        }
        if out.prune_if_no_interior() {
            return out;
        }
        out.enforce_all_seams();
        out.full_mesh_dirty = !out.is_empty();
        out.pending_mesh_dirty.clear();
        out
    }

    fn has_any_interior(&self) -> bool {
        self.bricks.iter().any(|level_map| {
            level_map.values().any(|data| match data {
                BrickData::SolidInside => true,
                BrickData::NarrowBand(arr) => arr.iter().any(|&v| v < 0.0),
            })
        })
    }

    fn prune_if_no_interior(&mut self) -> bool {
        if self.is_empty() || self.has_any_interior() {
            return false;
        }
        for brick_map in &mut self.bricks {
            brick_map.clear();
        }
        self.brick_verts.clear();
        self.brick_quads.clear();
        self.last_dirty_bricks.clear();
        self.pending_mesh_dirty.clear();
        self.full_mesh_dirty = false;
        true
    }

    /// Returns true if no bricks are stored in any octree level.
    pub fn is_empty(&self) -> bool {
        self.bricks.iter().all(|m| m.is_empty())
    }

    /// Returns true when the cached 3D Dual Contouring mesh matches the current SDF state.
    pub fn is_mesh_fresh(&self) -> bool {
        !self.full_mesh_dirty && self.pending_mesh_dirty.is_empty()
    }

    /// Returns true if any derived Dual Contouring mesh chunks are currently cached.
    pub fn has_mesh_cache(&self) -> bool {
        !self.brick_verts.is_empty() || !self.brick_quads.is_empty()
    }

    /// Clears transient Dual Contouring and dirty-history caches while preserving canonical SDF bricks.
    pub fn strip_transient_caches(&mut self) {
        self.brick_verts.clear();
        self.brick_quads.clear();
        self.last_dirty_bricks.clear();
        self.pending_mesh_dirty.clear();
        self.full_mesh_dirty = !self.is_empty();
    }

    /// Lazily updates dirty Dual Contouring bricks if stale and returns the 3D surface mesh.
    pub fn ensure_surface_mesh(&mut self) -> TriangleMesh {
        if self.full_mesh_dirty {
            self.rebuild_all_surface_bricks();
            self.full_mesh_dirty = false;
            self.pending_mesh_dirty.clear();
        } else if !self.pending_mesh_dirty.is_empty() {
            let dirty = std::mem::take(&mut self.pending_mesh_dirty);
            self.rebuild_dirty_surface_bricks(&dirty);
        }
        self.extract_mesh()
    }

    /// Computes physical volume in cubic centimeters directly from SDF bricks (or fresh cached mesh).
    pub fn volume_cc(&self) -> f64 {
        if self.is_empty() {
            return 0.0;
        }
        if self.is_mesh_fresh() && !self.brick_quads.is_empty() {
            return self.cached_metrics().0;
        }
        let mut any_interior = false;
        let mut vol_mm3 = 0.0_f64;
        for level in 0..NUM_LEVELS as u8 {
            let h = level_cell_mm(level);
            let h32 = h as f32;
            let cell_vol = h * h * h;
            let brick_vol = 512.0 * cell_vol;
            for data in self.bricks[level as usize].values() {
                match data {
                    BrickData::SolidInside => {
                        any_interior = true;
                        vol_mm3 += brick_vol;
                    }
                    BrickData::NarrowBand(arr) => {
                        for &v in arr.iter() {
                            if v < 0.0 {
                                any_interior = true;
                            }
                            let frac = (0.5_f32 - v / h32).clamp(0.0, 1.0);
                            vol_mm3 += (frac as f64) * cell_vol;
                        }
                    }
                }
            }
        }
        if any_interior { vol_mm3 / 1000.0 } else { 0.0 }
    }

    /// Continuous trilinear signed distance (mm, `< 0` inside) at an arbitrary LPS coordinate.
    pub fn sample_trilinear_lps(&self, p_lps: [f64; 3]) -> f32 {
        let mut accessor = OctreeAccessor::new(&self.bricks, self.band_limit);
        accessor.sample_trilinear_lps(p_lps)
    }

    /// Applies an oblique or orthogonal 2D capsule/polygon slab CSG union or subtraction.
    pub fn apply_slab_csg(&mut self, input: &ObliqueSlabCsgInput<'_>) {
        if let Some(bounds) = compute_slab_bounds(input) {
            self.apply_slab(input, bounds);
            if input.erase {
                let _ = self.prune_if_no_interior();
            }
        }
    }

    /// Applies a 3D spherical capsule push/carve nudge, auto-detecting direction from `a_lps` when `erase_override` is `None`.
    pub fn apply_nudge_3d(
        &mut self,
        a_lps: [f64; 3],
        b_lps: [f64; 3],
        radius_mm: f64,
        erase_override: Option<bool>,
    ) {
        if radius_mm <= 0.1 {
            return;
        }
        if self.is_empty() && erase_override == Some(true) {
            return;
        }
        let erase = erase_override.unwrap_or_else(|| self.sample_trilinear_lps(a_lps) >= 0.0);
        self.apply_sphere_capsule_3d(a_lps, b_lps, radius_mm, erase);
    }

    /// Applies continuous radial cosine displacement (`> 0` expands outward, `< 0` pulls inward) in 3D LPS space.
    pub fn apply_sculpt_3d(&mut self, center_lps: [f64; 3], radius_mm: f64, displacement_mm: f64) {
        if radius_mm <= 0.1 || displacement_mm.abs() <= 1e-4 || self.is_empty() {
            return;
        }
        let target_level: u8 = if radius_mm <= 6.0 {
            2
        } else if radius_mm <= 12.0 {
            1
        } else {
            0
        };
        let inv_base = 1.0 / BASE_CELL_MM;
        let reach = radius_mm + 2.5 * level_cell_mm(target_level);
        let fg_lo = [
            ((center_lps[0] - reach) * inv_base).floor() as i32,
            ((center_lps[1] - reach) * inv_base).floor() as i32,
            ((center_lps[2] - reach) * inv_base).floor() as i32,
        ];
        let fg_hi = [
            ((center_lps[0] + reach) * inv_base).ceil() as i32,
            ((center_lps[1] + reach) * inv_base).ceil() as i32,
            ((center_lps[2] + reach) * inv_base).ceil() as i32,
        ];

        let steps = ((displacement_mm.abs() / 1.5).ceil() as usize).clamp(1, 8);
        let step_disp = displacement_mm / steps as f64;
        let r_inv = 1.0 / radius_mm;
        let band_limit = self.band_limit;
        let center_v = DVec3::from(center_lps);

        for _ in 0..steps {
            let mut dirty_fg_min = [i32::MAX; 3];
            let mut dirty_fg_max = [i32::MIN; 3];
            let mut dirty_boxes = Vec::new();
            let _ = self.split_coarse_bricks_in_aabb(
                target_level,
                fg_lo,
                fg_hi,
                &mut dirty_fg_min,
                &mut dirty_fg_max,
                &mut dirty_boxes,
            );
            let mut dirty_keys = BTreeSet::new();
            for level in 0..NUM_LEVELS as u8 {
                let s = level_cell_units(level);
                let bs = level_brick_units(level);
                let h = level_cell_mm(level);
                let coords: Vec<[i32; 3]> = self.bricks[level as usize]
                    .iter()
                    .filter_map(|(&c, d)| {
                        if !matches!(d, BrickData::NarrowBand(_)) {
                            return None;
                        }
                        let g0 = [c[0] * bs, c[1] * bs, c[2] * bs];
                        let overlaps = (0..3).all(|a| g0[a] + bs > fg_lo[a] && g0[a] <= fg_hi[a]);
                        overlaps.then_some(c)
                    })
                    .collect();

                for coord in coords {
                    let g0 = [coord[0] * bs, coord[1] * bs, coord[2] * bs];
                    let Some(BrickData::NarrowBand(arr)) =
                        self.bricks[level as usize].get_mut(&coord)
                    else {
                        continue;
                    };
                    let mut touched = false;
                    for lz in 0..BRICK_DIM {
                        let pz = (g0[2] + (lz as i32) * s) as f64 * BASE_CELL_MM;
                        for ly in 0..BRICK_DIM {
                            let py = (g0[1] + (ly as i32) * s) as f64 * BASE_CELL_MM;
                            let row = lz * 64 + ly * BRICK_DIM;
                            for lx in 0..BRICK_DIM {
                                let px = (g0[0] + (lx as i32) * s) as f64 * BASE_CELL_MM;
                                let d = (DVec3::new(px, py, pz) - center_v).length();
                                if d >= radius_mm {
                                    continue;
                                }
                                let lidx = row + lx;
                                let cur = arr[lidx];
                                if cur.abs() >= band_limit - (0.25 * h as f32).min(0.2) {
                                    continue;
                                }
                                let w = 0.5 * (1.0 + (std::f64::consts::PI * d * r_inv).cos());
                                let delta = (step_disp * w) as f32;
                                let raw = (cur - delta).clamp(-band_limit, band_limit);
                                arr[lidx] = if raw.abs() < 1e-4 {
                                    if raw < 0.0 { -1e-4 } else { 1e-4 }
                                } else {
                                    raw
                                };
                                touched = true;
                            }
                        }
                    }
                    if touched {
                        let b1 = [g0[0] + bs - 1, g0[1] + bs - 1, g0[2] + bs - 1];
                        for a in 0..3 {
                            dirty_fg_min[a] = dirty_fg_min[a].min(g0[a]);
                            dirty_fg_max[a] = dirty_fg_max[a].max(b1[a]);
                        }
                        dirty_boxes.push((g0, b1));
                        dirty_keys.insert(OctreeKey::new(level, coord));
                    }
                }
            }
            if !dirty_keys.is_empty() {
                self.last_dirty_bricks = dirty_keys;
                self.finalize_dirty_edit(DirtyEditRegion {
                    bounds: (dirty_fg_min, dirty_fg_max),
                    boxes: dirty_boxes,
                });
            }
        }
    }

    /// Applies smooth directional 3D SDF warp/deformation around `center_lps` along `delta_lps`.
    pub fn apply_deform_3d(&mut self, center_lps: [f64; 3], radius_mm: f64, delta_lps: [f64; 3]) {
        if !radius_mm.is_finite()
            || radius_mm <= 0.1
            || !center_lps.iter().all(|v| v.is_finite())
            || !delta_lps.iter().all(|v| v.is_finite())
            || self.is_empty()
        {
            return;
        }
        let delta_v = DVec3::from(delta_lps);
        let delta_len = delta_v.length();
        if delta_len <= 1e-4 {
            return;
        }

        let target_level: u8 = if radius_mm <= 6.0 {
            2
        } else if radius_mm <= 12.0 {
            1
        } else {
            0
        };
        let max_step = (0.35 * radius_mm).clamp(0.2, 1.5);
        let steps = ((delta_len / max_step).ceil() as usize).clamp(1, 48);
        let step_delta = delta_v / (steps as f64);
        let inv_base = 1.0 / BASE_CELL_MM;
        let step_delta_fine = step_delta * inv_base;
        let r_inv = 1.0 / radius_mm;
        let radius_sq = radius_mm * radius_mm;
        let pad = 2.5 * level_cell_mm(target_level);
        let reach = radius_mm + pad;
        let center_start = DVec3::from(center_lps);
        let band_limit = self.band_limit;
        let shift_lo = [
            (-step_delta_fine.x).min(0.0).floor() as i32 - 2,
            (-step_delta_fine.y).min(0.0).floor() as i32 - 2,
            (-step_delta_fine.z).min(0.0).floor() as i32 - 2,
        ];
        let shift_hi = [
            (-step_delta_fine.x).max(0.0).ceil() as i32 + 2,
            (-step_delta_fine.y).max(0.0).ceil() as i32 + 2,
            (-step_delta_fine.z).max(0.0).ceil() as i32 + 2,
        ];
        let overlaps_any = |bmin: [i32; 3], bmax: [i32; 3], list: &[GridBox]| -> bool {
            list.iter().any(|&(lo, hi)| {
                bmax[0] >= lo[0]
                    && bmin[0] <= hi[0]
                    && bmax[1] >= lo[1]
                    && bmin[1] <= hi[1]
                    && bmax[2] >= lo[2]
                    && bmin[2] <= hi[2]
            })
        };

        for step_idx in 0..steps {
            let c_dst = center_start + step_delta * ((step_idx + 1) as f64);
            let fg_lo = [
                ((c_dst.x - reach) * inv_base).floor() as i32,
                ((c_dst.y - reach) * inv_base).floor() as i32,
                ((c_dst.z - reach) * inv_base).floor() as i32,
            ];
            let fg_hi = [
                ((c_dst.x + reach) * inv_base).ceil() as i32,
                ((c_dst.y + reach) * inv_base).ceil() as i32,
                ((c_dst.z + reach) * inv_base).ceil() as i32,
            ];
            let ext_lo = [
                fg_lo[0] + shift_lo[0] - 4,
                fg_lo[1] + shift_lo[1] - 4,
                fg_lo[2] + shift_lo[2] - 4,
            ];
            let ext_hi = [
                fg_hi[0] + shift_hi[0] + 4,
                fg_hi[1] + shift_hi[1] + 4,
                fg_hi[2] + shift_hi[2] + 4,
            ];

            let mut any_nb = false;
            'scan_nb: for level in 0..NUM_LEVELS as u8 {
                let bs = level_brick_units(level);
                for (&c, d) in &self.bricks[level as usize] {
                    if !matches!(d, BrickData::NarrowBand(_)) {
                        continue;
                    }
                    let g0 = [c[0] * bs, c[1] * bs, c[2] * bs];
                    let g1 = [g0[0] + bs - 1, g0[1] + bs - 1, g0[2] + bs - 1];
                    if g1[0] >= ext_lo[0]
                        && g0[0] <= ext_hi[0]
                        && g1[1] >= ext_lo[1]
                        && g0[1] <= ext_hi[1]
                        && g1[2] >= ext_lo[2]
                        && g0[2] <= ext_hi[2]
                    {
                        any_nb = true;
                        break 'scan_nb;
                    }
                }
            }
            if !any_nb {
                continue;
            }

            let mut dirty_fg_min = [i32::MAX; 3];
            let mut dirty_fg_max = [i32::MIN; 3];
            let mut dirty_boxes = Vec::new();
            let split_any = self.split_coarse_bricks_in_aabb(
                target_level,
                fg_lo,
                fg_hi,
                &mut dirty_fg_min,
                &mut dirty_fg_max,
                &mut dirty_boxes,
            );

            let mut nb_boxes: Vec<GridBox> = Vec::new();
            for level in 0..NUM_LEVELS as u8 {
                let bs = level_brick_units(level);
                for (&c, d) in &self.bricks[level as usize] {
                    if !matches!(d, BrickData::NarrowBand(_)) {
                        continue;
                    }
                    let g0 = [c[0] * bs, c[1] * bs, c[2] * bs];
                    let g1 = [g0[0] + bs - 1, g0[1] + bs - 1, g0[2] + bs - 1];
                    if g1[0] >= ext_lo[0]
                        && g0[0] <= ext_hi[0]
                        && g1[1] >= ext_lo[1]
                        && g0[1] <= ext_hi[1]
                        && g1[2] >= ext_lo[2]
                        && g0[2] <= ext_hi[2]
                    {
                        nb_boxes.push((g0, g1));
                    }
                }
            }

            let mut updated: Vec<(OctreeKey, Box<[f32; BRICK_VOXELS]>)> = Vec::new();
            {
                let mut accessor = OctreeAccessor::new(&self.bricks, band_limit);
                for level in target_level..NUM_LEVELS as u8 {
                    let s = level_cell_units(level);
                    let bs = level_brick_units(level);
                    let sh = level_shift(level);
                    let h_lvl = level_cell_mm(level);
                    let brick_half_diag = 3.5 * h_lvl * 1.732_050_8 + 0.5 * h_lvl;
                    let bx_lo = fg_lo[0] >> sh;
                    let bx_hi = fg_hi[0] >> sh;
                    let by_lo = fg_lo[1] >> sh;
                    let by_hi = fg_hi[1] >> sh;
                    let bz_lo = fg_lo[2] >> sh;
                    let bz_hi = fg_hi[2] >> sh;

                    for bz in bz_lo..=bz_hi {
                        for by in by_lo..=by_hi {
                            for bx in bx_lo..=bx_hi {
                                let coord = [bx, by, bz];
                                let brick_center = DVec3::new(
                                    (bx as f64 * 8.0 + 3.5) * h_lvl,
                                    (by as f64 * 8.0 + 3.5) * h_lvl,
                                    (bz as f64 * 8.0 + 3.5) * h_lvl,
                                );
                                if (brick_center - c_dst).length() > radius_mm + brick_half_diag {
                                    continue;
                                }

                                let g0 = [bx * bs, by * bs, bz * bs];
                                let sb_lo = [
                                    g0[0] + shift_lo[0],
                                    g0[1] + shift_lo[1],
                                    g0[2] + shift_lo[2],
                                ];
                                let sb_hi = [
                                    g0[0] + bs + shift_hi[0],
                                    g0[1] + bs + shift_hi[1],
                                    g0[2] + bs + shift_hi[2],
                                ];
                                let existing = self.bricks[level as usize].get(&coord);
                                match existing {
                                    Some(BrickData::NarrowBand(_)) => {}
                                    Some(BrickData::SolidInside) => {
                                        if !overlaps_any(sb_lo, sb_hi, &nb_boxes) {
                                            continue;
                                        }
                                    }
                                    None => {
                                        let parent_subdivided = level > target_level && {
                                            let p = [
                                                coord[0].div_euclid(2),
                                                coord[1].div_euclid(2),
                                                coord[2].div_euclid(2),
                                            ];
                                            self.has_finer_descendant(level - 1, p)
                                        };
                                        if (level != target_level && !parent_subdivided)
                                            || self.has_finer_descendant(level, coord)
                                            || self.has_coarser_ancestor(level, coord)
                                            || !overlaps_any(sb_lo, sb_hi, &nb_boxes)
                                        {
                                            continue;
                                        }
                                    }
                                }

                                let mut next_arr: Option<Box<[f32; BRICK_VOXELS]>> = None;
                                for lz in 0..BRICK_DIM {
                                    let gz = g0[2] + (lz as i32) * s;
                                    let fz = gz as f64;
                                    let dz_mm = fz * BASE_CELL_MM - c_dst.z;
                                    let dz_sq = dz_mm * dz_mm;
                                    if dz_sq >= radius_sq {
                                        continue;
                                    }
                                    let z_off = lz * 64;
                                    for ly in 0..BRICK_DIM {
                                        let gy = g0[1] + (ly as i32) * s;
                                        let fy = gy as f64;
                                        let dy_mm = fy * BASE_CELL_MM - c_dst.y;
                                        let dyz_sq = dz_sq + dy_mm * dy_mm;
                                        if dyz_sq >= radius_sq {
                                            continue;
                                        }
                                        let row = z_off + ly * BRICK_DIM;
                                        for lx in 0..BRICK_DIM {
                                            let gx = g0[0] + (lx as i32) * s;
                                            let fx = gx as f64;
                                            let dx_mm = fx * BASE_CELL_MM - c_dst.x;
                                            let d_sq = dyz_sq + dx_mm * dx_mm;
                                            if d_sq >= radius_sq {
                                                continue;
                                            }
                                            let d = d_sq.sqrt();
                                            let w = 0.5
                                                * (1.0 + (std::f64::consts::PI * d * r_inv).cos());
                                            let src_x = fx - w * step_delta_fine.x;
                                            let src_y = fy - w * step_delta_fine.y;
                                            let src_z = fz - w * step_delta_fine.z;
                                            let clamped = accessor
                                                .sample_trilinear_fine(src_x, src_y, src_z)
                                                .clamp(-band_limit, band_limit);
                                            let val = if clamped.abs() < 1e-4 {
                                                if clamped < 0.0 { -1e-4 } else { 1e-4 }
                                            } else {
                                                clamped
                                            };
                                            let lidx = row + lx;
                                            let old_val = match existing {
                                                Some(BrickData::NarrowBand(arr)) => arr[lidx],
                                                Some(BrickData::SolidInside) => -band_limit,
                                                None => band_limit,
                                            };
                                            if (val - old_val).abs() > 1e-5 {
                                                let buf =
                                                    next_arr.get_or_insert_with(
                                                        || match existing {
                                                            Some(BrickData::NarrowBand(arr)) => {
                                                                arr.clone()
                                                            }
                                                            Some(BrickData::SolidInside) => {
                                                                Box::new(
                                                                    [-band_limit; BRICK_VOXELS],
                                                                )
                                                            }
                                                            None => {
                                                                Box::new([band_limit; BRICK_VOXELS])
                                                            }
                                                        },
                                                    );
                                                buf[lidx] = val;
                                            }
                                        }
                                    }
                                }

                                if let Some(arr) = next_arr {
                                    updated.push((OctreeKey::new(level, coord), arr));
                                }
                            }
                        }
                    }
                }
            }

            if !updated.is_empty() || split_any {
                let mut dirty_keys = BTreeSet::new();
                for (key, arr) in updated {
                    let bs = level_brick_units(key.level);
                    let g0 = [key.coord[0] * bs, key.coord[1] * bs, key.coord[2] * bs];
                    let b1 = [g0[0] + bs - 1, g0[1] + bs - 1, g0[2] + bs - 1];
                    dirty_fg_min[0] = dirty_fg_min[0].min(g0[0]);
                    dirty_fg_min[1] = dirty_fg_min[1].min(g0[1]);
                    dirty_fg_min[2] = dirty_fg_min[2].min(g0[2]);
                    dirty_fg_max[0] = dirty_fg_max[0].max(b1[0]);
                    dirty_fg_max[1] = dirty_fg_max[1].max(b1[1]);
                    dirty_fg_max[2] = dirty_fg_max[2].max(b1[2]);
                    dirty_boxes.push((g0, b1));
                    dirty_keys.insert(key);
                    let map = &mut self.bricks[key.level as usize];
                    map.insert(key.coord, BrickData::NarrowBand(arr));
                    compact_brick(map, key.coord, band_limit);
                }
                self.last_dirty_bricks = dirty_keys;
                self.finalize_dirty_edit(DirtyEditRegion {
                    bounds: (dirty_fg_min, dirty_fg_max),
                    boxes: dirty_boxes,
                });
            }
        }
        let _ = self.prune_if_no_interior();
    }

    /// Expands (`> 0`) or erodes (`< 0`) the ROI isotropically in millimeters directly on the SDF.
    pub fn apply_margin_mm(&mut self, margin_mm: f64) {
        if margin_mm.abs() < 1e-4 || self.is_empty() {
            return;
        }
        let max_step = 2.4_f64;
        let steps = (margin_mm.abs() / max_step).ceil().max(1.0) as usize;
        let delta = (margin_mm / steps as f64) as f32;
        let band_limit = self.band_limit;

        let face_range = |d: i32| -> (usize, usize) {
            if d < 0 {
                (0, 0)
            } else if d > 0 {
                (7, 7)
            } else {
                (0, 7)
            }
        };

        for _ in 0..steps {
            let mut orig_nb: Vec<(u8, [i32; 3])> = Vec::new();
            for level in 0..NUM_LEVELS as u8 {
                for (&coord, data) in &self.bricks[level as usize] {
                    if matches!(data, BrickData::NarrowBand(_)) {
                        orig_nb.push((level, coord));
                    }
                }
            }
            if orig_nb.is_empty() {
                break;
            }

            if delta > 0.0 {
                let deep_in_thresh = -band_limit + delta + 0.05;
                let far_out_thresh = band_limit - 0.5;
                for &(level, coord) in &orig_nb {
                    let mut to_alloc = [[0_i32; 3]; 26];
                    let mut to_alloc_len = 0usize;
                    {
                        let Some(BrickData::NarrowBand(arr)) =
                            self.bricks[level as usize].get(&coord)
                        else {
                            continue;
                        };
                        for dz in -1_i32..=1 {
                            let (z0, z1) = face_range(dz);
                            for dy in -1_i32..=1 {
                                let (y0, y1) = face_range(dy);
                                for dx in -1_i32..=1 {
                                    if dx == 0 && dy == 0 && dz == 0 {
                                        continue;
                                    }
                                    let (x0, x1) = face_range(dx);
                                    let mut face_active = false;
                                    'face_pos: for lz in z0..=z1 {
                                        for ly in y0..=y1 {
                                            let row = lz * 64 + ly * BRICK_DIM;
                                            for lx in x0..=x1 {
                                                let v = arr[row + lx];
                                                if v < far_out_thresh && v > deep_in_thresh {
                                                    face_active = true;
                                                    break 'face_pos;
                                                }
                                            }
                                        }
                                    }
                                    if face_active {
                                        to_alloc[to_alloc_len] =
                                            [coord[0] + dx, coord[1] + dy, coord[2] + dz];
                                        to_alloc_len += 1;
                                    }
                                }
                            }
                        }
                    }
                    for &nc in &to_alloc[..to_alloc_len] {
                        if !self.bricks[level as usize].contains_key(&nc)
                            && !self.has_finer_descendant(level, nc)
                            && !self.has_coarser_ancestor(level, nc)
                        {
                            self.bricks[level as usize].insert(
                                nc,
                                BrickData::NarrowBand(Box::new([band_limit; BRICK_VOXELS])),
                            );
                        }
                    }
                }
            } else {
                let deep_in_thresh = -band_limit + 0.5;
                let far_out_thresh = band_limit + delta - 0.05;
                for &(level, coord) in &orig_nb {
                    let mut to_unpack = [[0_i32; 3]; 26];
                    let mut to_unpack_len = 0usize;
                    {
                        let Some(BrickData::NarrowBand(arr)) =
                            self.bricks[level as usize].get(&coord)
                        else {
                            continue;
                        };
                        for dz in -1_i32..=1 {
                            let (z0, z1) = face_range(dz);
                            for dy in -1_i32..=1 {
                                let (y0, y1) = face_range(dy);
                                for dx in -1_i32..=1 {
                                    if dx == 0 && dy == 0 && dz == 0 {
                                        continue;
                                    }
                                    let (x0, x1) = face_range(dx);
                                    let mut face_active = false;
                                    'face_neg: for lz in z0..=z1 {
                                        for ly in y0..=y1 {
                                            let row = lz * 64 + ly * BRICK_DIM;
                                            for lx in x0..=x1 {
                                                let v = arr[row + lx];
                                                if v > deep_in_thresh && v < far_out_thresh {
                                                    face_active = true;
                                                    break 'face_neg;
                                                }
                                            }
                                        }
                                    }
                                    if face_active {
                                        to_unpack[to_unpack_len] =
                                            [coord[0] + dx, coord[1] + dy, coord[2] + dz];
                                        to_unpack_len += 1;
                                    }
                                }
                            }
                        }
                    }
                    for &nc in &to_unpack[..to_unpack_len] {
                        if level > 0 {
                            for anc_lvl in 0..level {
                                let step = 1_i32 << (level - anc_lvl);
                                let anc_coord = [
                                    nc[0].div_euclid(step),
                                    nc[1].div_euclid(step),
                                    nc[2].div_euclid(step),
                                ];
                                if matches!(
                                    self.bricks[anc_lvl as usize].get(&anc_coord),
                                    Some(BrickData::SolidInside)
                                ) {
                                    self.split_brick_trilinear(anc_lvl, anc_coord);
                                }
                            }
                        }
                        if matches!(
                            self.bricks[level as usize].get(&nc),
                            Some(BrickData::SolidInside)
                        ) {
                            self.bricks[level as usize].insert(
                                nc,
                                BrickData::NarrowBand(Box::new([-band_limit; BRICK_VOXELS])),
                            );
                        }
                    }
                }
            }

            for &(level, coord) in &orig_nb {
                if let Some(BrickData::NarrowBand(arr)) =
                    self.bricks[level as usize].get_mut(&coord)
                {
                    for val in arr.iter_mut() {
                        let v = *val;
                        if delta > 0.0 && v >= band_limit - 1e-3 {
                            *val = band_limit;
                            continue;
                        }
                        if delta < 0.0 && v <= -band_limit + 1e-3 {
                            *val = -band_limit;
                            continue;
                        }
                        let shifted = (v - delta).clamp(-band_limit, band_limit);
                        *val = if shifted.abs() < 1e-4 {
                            if shifted < 0.0 { -1e-4 } else { 1e-4 }
                        } else {
                            shifted
                        };
                    }
                }
            }

            let mut min_h = level_cell_mm(0);
            for level in 0..NUM_LEVELS as u8 {
                if self.bricks[level as usize]
                    .values()
                    .any(|d| matches!(d, BrickData::NarrowBand(_)))
                {
                    min_h = min_h.min(level_cell_mm(level));
                }
            }
            let iters = ((delta.abs() as f64 / (0.48 * min_h)).ceil() as usize).clamp(3, 6);

            self.enforce_all_seams();
            self.redistance_all_narrow_band(iters);
            for brick_map in &mut self.bricks {
                let coords: Vec<[i32; 3]> = brick_map.keys().copied().collect();
                for coord in coords {
                    compact_brick(brick_map, coord, band_limit);
                }
            }
            let _ = self.coarsen_solid_inside_siblings();
            if self.prune_if_no_interior() {
                break;
            }
            let _ = self.ensure_halo_and_balance(None, None);
            self.enforce_all_seams();
        }

        self.brick_verts.clear();
        self.brick_quads.clear();
        self.pending_mesh_dirty.clear();
        self.full_mesh_dirty = !self.is_empty();
    }

    /// Prunes far-field bricks and coarsens smooth walls within `0.05 mm` error while respecting the 2:1 octree invariant.
    pub fn prune_and_coarsen(&mut self) -> bool {
        let mut changed = false;
        let band_limit = self.band_limit;
        for brick_map in &mut self.bricks {
            let coords: Vec<[i32; 3]> = brick_map.keys().copied().collect();
            for coord in coords {
                let before_nb = matches!(brick_map.get(&coord), Some(BrickData::NarrowBand(_)));
                if before_nb {
                    compact_brick(brick_map, coord, band_limit);
                    if !matches!(brick_map.get(&coord), Some(BrickData::NarrowBand(_))) {
                        changed = true;
                    }
                }
            }
        }
        if self.prune_if_no_interior() {
            return true;
        }

        if self.coarsen_solid_inside_siblings() {
            changed = true;
        }
        if self.coarsen_smooth_siblings(0.05) {
            changed = true;
        }
        if changed {
            let _ = self.ensure_halo_and_balance(None, None);
            self.enforce_all_seams();
            self.brick_verts.clear();
            self.brick_quads.clear();
            self.pending_mesh_dirty.clear();
            self.full_mesh_dirty = !self.is_empty();
        }
        changed
    }

    fn coarsen_smooth_siblings(&mut self, max_error_mm: f64) -> bool {
        let mut any_coarsened = false;
        let band_limit = self.band_limit;

        for fine_lvl in [2usize, 1usize] {
            let parent_lvl = (fine_lvl - 1) as u8;
            let s_p = level_cell_units(parent_lvl);
            let bs_p = level_brick_units(parent_lvl);
            let s_c = level_cell_units(fine_lvl as u8);
            let h_fine = level_cell_mm(fine_lvl as u8) as f32;
            let surface_band = 2.5 * h_fine;

            let parent_candidates: BTreeSet<[i32; 3]> = self.bricks[fine_lvl]
                .keys()
                .map(|c| [c[0].div_euclid(2), c[1].div_euclid(2), c[2].div_euclid(2)])
                .collect();

            for p in parent_candidates {
                if self.bricks[parent_lvl as usize].contains_key(&p) {
                    continue;
                }
                if fine_lvl == 1 {
                    let x0 = p[0] * 4 - 1;
                    let x1 = p[0] * 4 + 4;
                    let y0 = p[1] * 4 - 1;
                    let y1 = p[1] * 4 + 4;
                    let z0 = p[2] * 4 - 1;
                    let z1 = p[2] * 4 + 4;
                    let mut adj_l2 = false;
                    'l2_guard: for bz in z0..=z1 {
                        for by in y0..=y1 {
                            for bx in x0..=x1 {
                                if self.bricks[2].contains_key(&[bx, by, bz]) {
                                    adj_l2 = true;
                                    break 'l2_guard;
                                }
                            }
                        }
                    }
                    if adj_l2 {
                        continue;
                    }
                }

                let mut has_finer_child_descendant = false;
                if fine_lvl == 1 {
                    for dz in 0..2 {
                        for dy in 0..2 {
                            for dx in 0..2 {
                                let child = [p[0] * 2 + dx, p[1] * 2 + dy, p[2] * 2 + dz];
                                if self.has_finer_descendant(1, child) {
                                    has_finer_child_descendant = true;
                                }
                            }
                        }
                    }
                }
                if has_finer_child_descendant {
                    continue;
                }

                let mut all_children_uniform_in = true;
                let mut all_children_uniform_out = true;
                for dz in 0..2 {
                    for dy in 0..2 {
                        for dx in 0..2 {
                            let child = [p[0] * 2 + dx, p[1] * 2 + dy, p[2] * 2 + dz];
                            match self.bricks[fine_lvl].get(&child) {
                                Some(BrickData::SolidInside) => {
                                    all_children_uniform_out = false;
                                }
                                Some(BrickData::NarrowBand(_)) => {
                                    all_children_uniform_in = false;
                                    all_children_uniform_out = false;
                                }
                                None => {
                                    all_children_uniform_in = false;
                                }
                            }
                        }
                    }
                }
                if all_children_uniform_in || all_children_uniform_out {
                    continue;
                }

                let g0_p = [p[0] * bs_p, p[1] * bs_p, p[2] * bs_p];
                let mut tile = [0.0_f32; TILE_VOXELS];
                let mut coarse_arr = Box::new([band_limit; BRICK_VOXELS]);
                let mut accept = true;

                {
                    let mut acc = OctreeAccessor::new(&self.bricks, band_limit);
                    for lz in 0..TILE_DIM {
                        let gz = g0_p[2] + (lz as i32) * s_p;
                        for ly in 0..TILE_DIM {
                            let gy = g0_p[1] + (ly as i32) * s_p;
                            for lx in 0..TILE_DIM {
                                let gx = g0_p[0] + (lx as i32) * s_p;
                                let v = acc
                                    .sample_at_fine(gx, gy, gz)
                                    .clamp(-band_limit, band_limit);
                                tile[lx + ly * TILE_DIM + lz * TILE_DIM * TILE_DIM] = v;
                                if lx < BRICK_DIM && ly < BRICK_DIM && lz < BRICK_DIM {
                                    coarse_arr[lx + ly * BRICK_DIM + lz * 64] = v;
                                }
                            }
                        }
                    }

                    'err_chk: for fz in 0..16 {
                        let cz = (fz >> 1).min(BRICK_DIM - 1);
                        let tz = 0.5 * (fz & 1) as f32;
                        let gz = g0_p[2] + (fz as i32) * s_c;
                        for fy in 0..16 {
                            let cy = (fy >> 1).min(BRICK_DIM - 1);
                            let ty = 0.5 * (fy & 1) as f32;
                            let gy = g0_p[1] + (fy as i32) * s_c;
                            for fx in 0..16 {
                                let cx = (fx >> 1).min(BRICK_DIM - 1);
                                let tx = 0.5 * (fx & 1) as f32;
                                let gx = g0_p[0] + (fx as i32) * s_c;

                                let phi_fine = acc.sample_at_fine(gx, gy, gz);
                                let idx0 = cx + cy * TILE_DIM + cz * TILE_DIM * TILE_DIM;
                                let c000 = tile[idx0];
                                let c100 = tile[idx0 + 1];
                                let c010 = tile[idx0 + TILE_DIM];
                                let c110 = tile[idx0 + TILE_DIM + 1];
                                let c001 = tile[idx0 + TILE_DIM * TILE_DIM];
                                let c101 = tile[idx0 + 1 + TILE_DIM * TILE_DIM];
                                let c011 = tile[idx0 + TILE_DIM + TILE_DIM * TILE_DIM];
                                let c111 = tile[idx0 + TILE_DIM + 1 + TILE_DIM * TILE_DIM];

                                let c00 = c000 + (c100 - c000) * tx;
                                let c10 = c010 + (c110 - c010) * tx;
                                let c01 = c001 + (c101 - c001) * tx;
                                let c11 = c011 + (c111 - c011) * tx;
                                let c0 = c00 + (c10 - c00) * ty;
                                let c1 = c01 + (c11 - c01) * ty;
                                let phi_coarse = c0 + (c1 - c0) * tz;

                                if phi_fine.abs() <= surface_band
                                    || phi_coarse.abs() <= surface_band
                                {
                                    if (phi_fine < 0.0) != (phi_coarse < 0.0)
                                        && phi_fine.abs() > max_error_mm as f32
                                    {
                                        accept = false;
                                        break 'err_chk;
                                    }
                                    if (phi_fine - phi_coarse).abs() as f64 > max_error_mm {
                                        accept = false;
                                        break 'err_chk;
                                    }
                                }
                            }
                        }
                    }
                }

                if accept {
                    for dz in 0..2 {
                        for dy in 0..2 {
                            for dx in 0..2 {
                                let child = [p[0] * 2 + dx, p[1] * 2 + dy, p[2] * 2 + dz];
                                self.bricks[fine_lvl].remove(&child);
                                let okey = OctreeKey::new(fine_lvl as u8, child);
                                self.brick_verts.remove(&okey);
                                self.brick_quads.remove(&okey);
                            }
                        }
                    }
                    self.bricks[parent_lvl as usize].insert(p, BrickData::NarrowBand(coarse_arr));
                    compact_brick(&mut self.bricks[parent_lvl as usize], p, band_limit);
                    any_coarsened = true;
                }
            }
        }

        any_coarsened
    }

    fn collect_narrow_band_in_boxes(&self, boxes: &[GridBox], pad_fine: i32) -> Vec<OctreeKey> {
        let mut keys = Vec::new();
        for level in 0..NUM_LEVELS as u8 {
            let bs = level_brick_units(level);
            for (&coord, data) in &self.bricks[level as usize] {
                if !matches!(data, BrickData::NarrowBand(_)) {
                    continue;
                }
                let g0 = [coord[0] * bs, coord[1] * bs, coord[2] * bs];
                let hit = boxes.iter().any(|&(bmin, bmax)| {
                    (0..3).all(|a| g0[a] + bs > bmin[a] - pad_fine && g0[a] <= bmax[a] + pad_fine)
                });
                if hit {
                    keys.push(OctreeKey::new(level, coord));
                }
            }
        }
        keys
    }

    fn redistance_all_narrow_band(&mut self, iters: usize) {
        let mut keys = Vec::new();
        for level in 0..NUM_LEVELS as u8 {
            for (&coord, data) in &self.bricks[level as usize] {
                if matches!(data, BrickData::NarrowBand(_)) {
                    keys.push(OctreeKey::new(level, coord));
                }
            }
        }
        let _ = self.redistance_bricks(&keys, iters);
    }

    fn load_ghost_apron_10(
        &self,
        key: OctreeKey,
        cur_arr: &[f32; BRICK_VOXELS],
        accessor: &mut OctreeAccessor<'_>,
        apron: &mut [f32; APRON_VOXELS],
    ) {
        for lz in 0..BRICK_DIM {
            let src_z = lz * 64;
            let dst_z = (lz + 1) * (APRON_DIM * APRON_DIM);
            for ly in 0..BRICK_DIM {
                let src = src_z + ly * BRICK_DIM;
                let dst = dst_z + (ly + 1) * APRON_DIM + 1;
                apron[dst..dst + BRICK_DIM].copy_from_slice(&cur_arr[src..src + BRICK_DIM]);
            }
        }

        let lvl = key.level as usize;
        let s = level_cell_units(key.level);
        let bs = 8 * s;
        let g0 = [key.coord[0] * bs, key.coord[1] * bs, key.coord[2] * bs];
        let bl = self.band_limit;
        let plane_stride = APRON_DIM * APRON_DIM;

        for axis in 0..3 {
            for side in [0_usize, 1_usize] {
                let mut n_coord = key.coord;
                n_coord[axis] += if side == 0 { -1 } else { 1 };
                let face_a = if side == 0 { 0usize } else { BRICK_DIM + 1 };
                let nb_a = if side == 0 { BRICK_DIM - 1 } else { 0usize };
                let fine_a = g0[axis] + if side == 0 { -s } else { bs };

                match self.bricks[lvl].get(&n_coord) {
                    Some(BrickData::SolidInside) => {
                        for b in 0..BRICK_DIM {
                            for a in 0..BRICK_DIM {
                                let aidx = match axis {
                                    0 => face_a + (a + 1) * APRON_DIM + (b + 1) * plane_stride,
                                    1 => (a + 1) + face_a * APRON_DIM + (b + 1) * plane_stride,
                                    _ => (a + 1) + (b + 1) * APRON_DIM + face_a * plane_stride,
                                };
                                apron[aidx] = -bl;
                            }
                        }
                    }
                    Some(BrickData::NarrowBand(nb)) => {
                        for b in 0..BRICK_DIM {
                            for a in 0..BRICK_DIM {
                                let (nidx, aidx) = match axis {
                                    0 => (
                                        nb_a + a * BRICK_DIM + b * 64,
                                        face_a + (a + 1) * APRON_DIM + (b + 1) * plane_stride,
                                    ),
                                    1 => (
                                        a + nb_a * BRICK_DIM + b * 64,
                                        (a + 1) + face_a * APRON_DIM + (b + 1) * plane_stride,
                                    ),
                                    _ => (
                                        a + b * BRICK_DIM + nb_a * 64,
                                        (a + 1) + (b + 1) * APRON_DIM + face_a * plane_stride,
                                    ),
                                };
                                apron[aidx] = nb[nidx];
                            }
                        }
                    }
                    None if !self.has_finer_descendant(key.level, n_coord)
                        && !self.has_coarser_ancestor(key.level, n_coord) =>
                    {
                        for b in 0..BRICK_DIM {
                            for a in 0..BRICK_DIM {
                                let aidx = match axis {
                                    0 => face_a + (a + 1) * APRON_DIM + (b + 1) * plane_stride,
                                    1 => (a + 1) + face_a * APRON_DIM + (b + 1) * plane_stride,
                                    _ => (a + 1) + (b + 1) * APRON_DIM + face_a * plane_stride,
                                };
                                apron[aidx] = bl;
                            }
                        }
                    }
                    None => {
                        for b in 0..BRICK_DIM {
                            for a in 0..BRICK_DIM {
                                let mut gp = g0;
                                gp[axis] = fine_a;
                                let aidx = match axis {
                                    0 => {
                                        gp[1] += a as i32 * s;
                                        gp[2] += b as i32 * s;
                                        face_a + (a + 1) * APRON_DIM + (b + 1) * plane_stride
                                    }
                                    1 => {
                                        gp[0] += a as i32 * s;
                                        gp[2] += b as i32 * s;
                                        (a + 1) + face_a * APRON_DIM + (b + 1) * plane_stride
                                    }
                                    _ => {
                                        gp[0] += a as i32 * s;
                                        gp[1] += b as i32 * s;
                                        (a + 1) + (b + 1) * APRON_DIM + face_a * plane_stride
                                    }
                                };
                                apron[aidx] = accessor.sample_at_fine(gp[0], gp[1], gp[2]);
                            }
                        }
                    }
                }
            }
        }
    }

    fn redistance_bricks(&mut self, targets: &[OctreeKey], iters: usize) -> Vec<GridBox> {
        if targets.is_empty() || iters == 0 {
            return Vec::new();
        }
        let band_limit = self.band_limit;
        let mut orig: Vec<(OctreeKey, Box<[f32; BRICK_VOXELS]>)> =
            Vec::with_capacity(targets.len());
        for &key in targets {
            if let Some(BrickData::NarrowBand(arr)) =
                self.bricks[key.level as usize].get(&key.coord)
            {
                orig.push((key, arr.clone()));
            }
        }
        if orig.is_empty() {
            return Vec::new();
        }

        let has_coarser_levels = !self.bricks[0].is_empty()
            || (!self.bricks[1].is_empty() && !self.bricks[2].is_empty());
        let fine_seam_keys: Vec<OctreeKey> = if has_coarser_levels {
            let mut acc = OctreeAccessor::new(&self.bricks, band_limit);
            let mut keys = Vec::new();
            for (k, _) in &orig {
                if k.level == 0
                    || (k.level == 1 && self.bricks[0].is_empty())
                    || (k.level == 2 && self.bricks[1].is_empty() && self.bricks[0].is_empty())
                {
                    continue;
                }
                let bs = level_brick_units(k.level);
                let g0 = [k.coord[0] * bs, k.coord[1] * bs, k.coord[2] * bs];
                let cx = acc.has_coarser_at(g0[0] - 1, g0[1], g0[2], k.level);
                let cy = acc.has_coarser_at(g0[0], g0[1] - 1, g0[2], k.level);
                let cz = acc.has_coarser_at(g0[0], g0[1], g0[2] - 1, k.level);
                let cxy = cx || cy || acc.has_coarser_at(g0[0] - 1, g0[1] - 1, g0[2], k.level);
                let cyz = cy || cz || acc.has_coarser_at(g0[0], g0[1] - 1, g0[2] - 1, k.level);
                let czx = cz || cx || acc.has_coarser_at(g0[0] - 1, g0[1], g0[2] - 1, k.level);
                if cx || cy || cz || cxy || cyz || czx {
                    keys.push(*k);
                }
            }
            keys
        } else {
            Vec::new()
        };

        let mut next_bufs: Vec<Box<[f32; BRICK_VOXELS]>> =
            orig.iter().map(|(_, a)| a.clone()).collect();
        let mut apron = [0.0_f32; APRON_VOXELS];
        let plane_stride = APRON_DIM * APRON_DIM;
        for _ in 0..iters {
            {
                let mut accessor = OctreeAccessor::new(&self.bricks, band_limit);
                for (i, (key, orig_arr)) in orig.iter().enumerate() {
                    let Some(BrickData::NarrowBand(cur_arr)) =
                        self.bricks[key.level as usize].get(&key.coord)
                    else {
                        continue;
                    };
                    self.load_ghost_apron_10(*key, cur_arr, &mut accessor, &mut apron);
                    let h = level_cell_mm(key.level) as f32;
                    let inv_h = 1.0 / h;
                    let dt = 0.48 * h;
                    let h_sq = h * h;
                    let next_arr = &mut next_bufs[i];

                    for lz in 0..BRICK_DIM {
                        let a_z = (lz + 1) * plane_stride;
                        let row_z = lz * 64;
                        for ly in 0..BRICK_DIM {
                            let a_zy = a_z + (ly + 1) * APRON_DIM;
                            let row = row_z + ly * BRICK_DIM;
                            for lx in 0..BRICK_DIM {
                                let aidx = a_zy + lx + 1;
                                let lidx = row + lx;
                                let phi0 = orig_arr[lidx];
                                let u = apron[aidx];

                                let xm = apron[aidx - 1];
                                let xp = apron[aidx + 1];
                                let ym = apron[aidx - APRON_DIM];
                                let yp = apron[aidx + APRON_DIM];
                                let zm = apron[aidx - plane_stride];
                                let zp = apron[aidx + plane_stride];

                                let a = (u - xm) * inv_h;
                                let b = (xp - u) * inv_h;
                                let c = (u - ym) * inv_h;
                                let d = (yp - u) * inv_h;
                                let e = (u - zm) * inv_h;
                                let f = (zp - u) * inv_h;

                                let (dx, dy, dz) = if phi0 >= 0.0 {
                                    (
                                        a.max(0.0).max((-b).max(0.0)),
                                        c.max(0.0).max((-d).max(0.0)),
                                        e.max(0.0).max((-f).max(0.0)),
                                    )
                                } else {
                                    (
                                        (-a).max(0.0).max(b.max(0.0)),
                                        (-c).max(0.0).max(d.max(0.0)),
                                        (-e).max(0.0).max(f.max(0.0)),
                                    )
                                };

                                let grad = (dx * dx + dy * dy + dz * dz).sqrt();
                                let all_non_neg = xm >= 0.0
                                    && xp >= 0.0
                                    && ym >= 0.0
                                    && yp >= 0.0
                                    && zm >= 0.0
                                    && zp >= 0.0;
                                let all_neg = xm < 0.0
                                    && xp < 0.0
                                    && ym < 0.0
                                    && yp < 0.0
                                    && zm < 0.0
                                    && zp < 0.0;
                                let s0 = if phi0 >= 0.0 && all_non_neg {
                                    1.0_f32
                                } else if phi0 < 0.0 && all_neg {
                                    -1.0_f32
                                } else {
                                    phi0 / (phi0 * phi0 + h_sq).sqrt()
                                };
                                let raw = u - dt * s0 * (grad - 1.0);
                                let val = if phi0 < 0.0 {
                                    raw.clamp(-band_limit, -1e-4)
                                } else {
                                    raw.clamp(1e-4, band_limit)
                                };
                                next_arr[lidx] = val;
                            }
                        }
                    }
                }
            }
            for (i, (key, _)) in orig.iter().enumerate() {
                if let Some(BrickData::NarrowBand(cur_arr)) =
                    self.bricks[key.level as usize].get_mut(&key.coord)
                {
                    std::mem::swap(cur_arr, &mut next_bufs[i]);
                }
            }
            if !fine_seam_keys.is_empty() {
                let _ = self.enforce_seam_consistency(&fine_seam_keys, None);
            }
        }

        let mut out_boxes = Vec::with_capacity(orig.len());
        for (key, _) in orig {
            let bs = level_brick_units(key.level);
            let g0 = [key.coord[0] * bs, key.coord[1] * bs, key.coord[2] * bs];
            out_boxes.push((g0, [g0[0] + bs - 1, g0[1] + bs - 1, g0[2] + bs - 1]));
        }
        out_boxes
    }

    /// Slices the SDF at `phi = iso_mm` directly on `frame` using brick-culled 2D Marching Squares.
    pub fn slice_contours_on_plane_frame(
        &self,
        frame: &PlaneFrame,
        iso_mm: f32,
    ) -> Vec<Vec<[f64; 3]>> {
        if self.is_empty() || iso_mm.abs() >= self.band_limit - 0.1 {
            return Vec::new();
        }
        let o = DVec3::from(frame.origin_lps);
        let u_ax = DVec3::from(frame.u_axis);
        let v_ax = DVec3::from(frame.v_axis);
        let n_ax = DVec3::from(frame.normal);

        let mut u_min = f64::INFINITY;
        let mut u_max = f64::NEG_INFINITY;
        let mut v_min = f64::INFINITY;
        let mut v_max = f64::NEG_INFINITY;
        let mut hit_any = false;
        let mut finest_level = 0u8;
        let mut hit_bricks: Vec<([f64; 2], [f64; 2])> = Vec::new();
        let n_abs_sum = n_ax.x.abs() + n_ax.y.abs() + n_ax.z.abs();
        let u_abs_sum = u_ax.x.abs() + u_ax.y.abs() + u_ax.z.abs();
        let v_abs_sum = v_ax.x.abs() + v_ax.y.abs() + v_ax.z.abs();
        let orth_axis: Option<usize> = if n_ax.x.abs() > 1.0 - 1e-6 {
            Some(0)
        } else if n_ax.y.abs() > 1.0 - 1e-6 {
            Some(1)
        } else if n_ax.z.abs() > 1.0 - 1e-6 {
            Some(2)
        } else {
            None
        };
        let o_arr = frame.origin_lps;

        for level in 0..NUM_LEVELS as u8 {
            if self.bricks[level as usize].is_empty() {
                continue;
            }
            let h = level_cell_mm(level);
            let span = 8.0 * h;
            let half_s = 0.5 * span;
            let half_n = half_s * n_abs_sum;
            let half_u = half_s * u_abs_sum;
            let half_v = half_s * v_abs_sum;
            let plane_pad = if iso_mm.abs() > 1e-4 { h } else { 0.5 * h };
            let band_margin = 1.8 * h as f32;
            let lo_t = iso_mm - band_margin;
            let hi_t = iso_mm + band_margin;
            for (&coord, data) in &self.bricks[level as usize] {
                let BrickData::NarrowBand(arr) = data else {
                    continue;
                };
                let center = DVec3::new(
                    (coord[0] as f64 + 0.5) * span,
                    (coord[1] as f64 + 0.5) * span,
                    (coord[2] as f64 + 0.5) * span,
                ) - o;
                if center.dot(n_ax).abs() > half_n + plane_pad {
                    continue;
                }
                let mut has_le = false;
                let mut has_ge = false;
                if let Some(ax) = orth_axis {
                    let f_loc = (o_arr[ax] - coord[ax] as f64 * span) / h;
                    if !(-0.25..=8.25).contains(&f_loc) {
                        continue;
                    }
                    let s0 = (f_loc.floor() as isize).clamp(0, 7) as usize;
                    let s1 = (f_loc.ceil() as isize).clamp(0, 7) as usize;
                    match ax {
                        2 => {
                            'orth_z: for lz in s0..=s1 {
                                let base = lz * 64;
                                for &v in &arr[base..base + 64] {
                                    if v <= hi_t {
                                        has_le = true;
                                    }
                                    if v >= lo_t {
                                        has_ge = true;
                                    }
                                    if has_le && has_ge {
                                        break 'orth_z;
                                    }
                                }
                            }
                        }
                        1 => {
                            'orth_y: for lz in 0..BRICK_DIM {
                                for ly in s0..=s1 {
                                    let base = lz * 64 + ly * BRICK_DIM;
                                    for &v in &arr[base..base + BRICK_DIM] {
                                        if v <= hi_t {
                                            has_le = true;
                                        }
                                        if v >= lo_t {
                                            has_ge = true;
                                        }
                                        if has_le && has_ge {
                                            break 'orth_y;
                                        }
                                    }
                                }
                            }
                        }
                        _ => {
                            'orth_x: for lz in 0..BRICK_DIM {
                                for ly in 0..BRICK_DIM {
                                    let base = lz * 64 + ly * BRICK_DIM;
                                    for lx in s0..=s1 {
                                        let v = arr[base + lx];
                                        if v <= hi_t {
                                            has_le = true;
                                        }
                                        if v >= lo_t {
                                            has_ge = true;
                                        }
                                        if has_le && has_ge {
                                            break 'orth_x;
                                        }
                                    }
                                }
                            }
                        }
                    }
                } else {
                    for &v in arr.iter() {
                        if v <= hi_t {
                            has_le = true;
                        }
                        if v >= lo_t {
                            has_ge = true;
                        }
                        if has_le && has_ge {
                            break;
                        }
                    }
                }
                if !has_le || !has_ge {
                    continue;
                }
                let cu = center.dot(u_ax);
                let cv = center.dot(v_ax);
                let bu0 = cu - half_u;
                let bu1 = cu + half_u;
                let bv0 = cv - half_v;
                let bv1 = cv + half_v;
                hit_bricks.push(([bu0, bv0], [bu1, bv1]));
                hit_any = true;
                if level > finest_level {
                    finest_level = level;
                }
                u_min = u_min.min(bu0);
                u_max = u_max.max(bu1);
                v_min = v_min.min(bv0);
                v_max = v_max.max(bv1);
            }
        }

        if !hit_any || u_max <= u_min || v_max <= v_min {
            return Vec::new();
        }

        let base_step: f64 = match finest_level {
            2 => 0.5,
            1 => 0.8,
            _ => 1.2,
        };
        let ext = (u_max - u_min).max(v_max - v_min);
        let step_mm = base_step.max(ext / 180.0);
        let pad = 2.0 * step_mm + iso_mm.abs() as f64;
        let u0 = u_min - pad;
        let v0 = v_min - pad;
        let w = ((((u_max + pad) - u0) / step_mm).ceil() as usize + 1).clamp(3, 220);
        let h = ((((v_max + pad) - v0) / step_mm).ceil() as usize + 1).clamp(3, 220);

        let mut active = vec![false; w * h];
        let mut row_bounds = vec![(w, 0usize); h];
        let pad_cells = 1_isize;
        let inv_step = 1.0 / step_mm;
        for ([bu0, bv0], [bu1, bv1]) in hit_bricks {
            let raw_c0 = ((bu0 - u0) * inv_step).floor() as isize - pad_cells;
            let raw_c1 = ((bu1 - u0) * inv_step).ceil() as isize + pad_cells;
            let raw_r0 = ((bv0 - v0) * inv_step).floor() as isize - pad_cells;
            let raw_r1 = ((bv1 - v0) * inv_step).ceil() as isize + pad_cells;
            if raw_c1 < 0 || raw_c0 >= w as isize || raw_r1 < 0 || raw_r0 >= h as isize {
                continue;
            }
            let c0 = raw_c0.max(0) as usize;
            let c1 = raw_c1.min(w as isize - 1) as usize;
            let r0 = raw_r0.max(0) as usize;
            let r1 = raw_r1.min(h as isize - 1) as usize;
            for (r, bounds) in row_bounds.iter_mut().enumerate().take(r1 + 1).skip(r0) {
                let row_off = r * w;
                active[row_off + c0..=row_off + c1].fill(true);
                bounds.0 = bounds.0.min(c0);
                bounds.1 = bounds.1.max(c1);
            }
        }

        let mut field = vec![iso_mm - self.band_limit; w * h];
        let mut accessor = OctreeAccessor::new(&self.bricks, self.band_limit);
        let inv_base = 1.0 / BASE_CELL_MM;
        let f_du = (u_ax * step_mm) * inv_base;
        let f_dv = (v_ax * step_mm) * inv_base;
        let f_row_start = (o + u_ax * u0 + v_ax * v0) * inv_base;

        for (row, &(c_start, c_end)) in row_bounds.iter().enumerate() {
            if c_start > c_end {
                continue;
            }
            let mut fpt = f_row_start + f_dv * (row as f64) + f_du * (c_start as f64);
            let row_off = row * w;
            for col in c_start..=c_end {
                if active[row_off + col] {
                    let phi = accessor.sample_trilinear_fine(fpt.x, fpt.y, fpt.z);
                    field[row_off + col] = iso_mm - phi;
                }
                fpt += f_du;
            }
        }

        let loops = extract_loops_2d_masked(&field, &active, &row_bounds, w, h, 0.0_f32);
        loops
            .into_iter()
            .filter_map(|pts| {
                let mm_pts: Vec<[f64; 2]> = pts
                    .into_iter()
                    .map(|[gx, gy]| [u0 + gx * step_mm, v0 + gy * step_mm])
                    .collect();
                let pruned = prune_collinear(&mm_pts, 0.02);
                if pruned.len() < 3 {
                    return None;
                }
                Some(
                    pruned
                        .into_iter()
                        .map(|[u, v]| (o + u_ax * u + v_ax * v).to_array())
                        .collect(),
                )
            })
            .collect()
    }

    /// Rasterizes filled `phi < 0` SDF coverage onto an orthogonal MPR RGBA buffer using exact HU pixel centers.
    pub fn rasterize_orthogonal_fill_rgba(
        &self,
        geom: &VolumeGeometry,
        plane: SlicePlane,
        slice_index: usize,
        color: [u8; 4],
        alpha: f32,
        overlay_rgba: &mut [u8],
    ) {
        if self.is_empty() || overlay_rgba.is_empty() {
            return;
        }
        let Some((bmin_lps, bmax_lps)) = self.world_aabb_lps(2.0) else {
            return;
        };
        let [nx, ny, nz] = geom.dims;
        let mut ijk_min = [f64::INFINITY; 3];
        let mut ijk_max = [f64::NEG_INFINITY; 3];
        for &x in &[bmin_lps[0], bmax_lps[0]] {
            for &y in &[bmin_lps[1], bmax_lps[1]] {
                for &z in &[bmin_lps[2], bmax_lps[2]] {
                    let ijk = geom.lps_to_ijk([x, y, z]);
                    for a in 0..3 {
                        ijk_min[a] = ijk_min[a].min(ijk[a]);
                        ijk_max[a] = ijk_max[a].max(ijk[a]);
                    }
                }
            }
        }
        let i_lo = (ijk_min[0].floor() as isize).max(0) as usize;
        let i_hi = (ijk_max[0].ceil() as isize).min(nx as isize - 1);
        let j_lo = (ijk_min[1].floor() as isize).max(0) as usize;
        let j_hi = (ijk_max[1].ceil() as isize).min(ny as isize - 1);
        let k_lo = (ijk_min[2].floor() as isize).max(0) as usize;
        let k_hi = (ijk_max[2].ceil() as isize).min(nz as isize - 1);
        if i_hi < i_lo as isize || j_hi < j_lo as isize || k_hi < k_lo as isize {
            return;
        }

        let (u_dim, v_dim) = plane.slice_dims(geom.dims);
        if overlay_rgba.len() != u_dim * v_dim * 4 {
            return;
        }

        let slice_i = slice_index as isize;
        let (u_lo, u_hi, v_lo, v_hi) = match plane {
            SlicePlane::Axial => {
                if slice_i < k_lo as isize || slice_i > k_hi {
                    return;
                }
                (i_lo, i_hi as usize, j_lo, j_hi as usize)
            }
            SlicePlane::Coronal => {
                if slice_i < j_lo as isize || slice_i > j_hi {
                    return;
                }
                let vz_lo = (nz as isize - 1 - k_hi).max(0) as usize;
                let vz_hi = (nz as isize - 1 - k_lo as isize).min(v_dim as isize - 1) as usize;
                (i_lo, i_hi as usize, vz_lo, vz_hi)
            }
            SlicePlane::Sagittal => {
                if slice_i < i_lo as isize || slice_i > i_hi {
                    return;
                }
                let vz_lo = (nz as isize - 1 - k_hi).max(0) as usize;
                let vz_hi = (nz as isize - 1 - k_lo as isize).min(v_dim as isize - 1) as usize;
                (j_lo, j_hi as usize, vz_lo, vz_hi)
            }
        };

        let mut accessor = OctreeAccessor::new(&self.bricks, self.band_limit);
        for v in v_lo..=v_hi {
            for u in u_lo..=u_hi {
                let [i, j, k] = plane.uv_to_ijk(geom.dims, slice_index, u, v);
                let lps = geom.ijk_to_lps([i as f64, j as f64, k as f64]);
                if accessor.sample_trilinear_lps(lps) < 0.0 {
                    blend_rgba_px(overlay_rgba, v * u_dim + u, color, alpha);
                }
            }
        }
    }

    /// Rasterizes filled `phi < 0` SDF coverage onto an oriented `PlaneFrame` RGBA buffer matching `extract_oblique_slice`.
    pub fn rasterize_plane_fill_rgba(
        &self,
        frame: &PlaneFrame,
        u_dim: usize,
        v_dim: usize,
        color: [u8; 4],
        alpha: f32,
        overlay_rgba: &mut [u8],
    ) {
        if self.is_empty() || u_dim == 0 || v_dim == 0 || overlay_rgba.len() != u_dim * v_dim * 4 {
            return;
        }
        let o = DVec3::from(frame.origin_lps);
        let u_ax = DVec3::from(frame.u_axis);
        let v_ax = DVec3::from(frame.v_axis);
        let n_ax = DVec3::from(frame.normal);
        let mut u_min = f64::INFINITY;
        let mut u_max = f64::NEG_INFINITY;
        let mut v_min = f64::INFINITY;
        let mut v_max = f64::NEG_INFINITY;
        let mut hit = false;

        for level in 0..NUM_LEVELS as u8 {
            let h = level_cell_mm(level);
            let span = 8.0 * h;
            let pad = 2.0 * h;
            for &coord in self.bricks[level as usize].keys() {
                let mn = [
                    coord[0] as f64 * span,
                    coord[1] as f64 * span,
                    coord[2] as f64 * span,
                ];
                let mx = [mn[0] + span, mn[1] + span, mn[2] + span];
                let mut n_lo = f64::INFINITY;
                let mut n_hi = f64::NEG_INFINITY;
                for &x in &[mn[0], mx[0]] {
                    for &y in &[mn[1], mx[1]] {
                        for &z in &[mn[2], mx[2]] {
                            let d = (DVec3::new(x, y, z) - o).dot(n_ax);
                            n_lo = n_lo.min(d);
                            n_hi = n_hi.max(d);
                        }
                    }
                }
                if n_hi < -pad || n_lo > pad {
                    continue;
                }
                hit = true;
                for &x in &[mn[0], mx[0]] {
                    for &y in &[mn[1], mx[1]] {
                        for &z in &[mn[2], mx[2]] {
                            let rel = DVec3::new(x, y, z) - o;
                            u_min = u_min.min(rel.dot(u_ax));
                            u_max = u_max.max(rel.dot(u_ax));
                            v_min = v_min.min(rel.dot(v_ax));
                            v_max = v_max.max(rel.dot(v_ax));
                        }
                    }
                }
            }
        }
        if !hit {
            return;
        }

        let half_w = frame.width_mm.max(1e-6) * 0.5;
        let half_h = frame.height_mm.max(1e-6) * 0.5;
        let max_u = (u_dim.saturating_sub(1)).max(1) as f64;
        let max_v = (v_dim.saturating_sub(1)).max(1) as f64;
        let un_lo = (u_min / frame.width_mm.max(1e-6) + 0.5).clamp(0.0, 1.0);
        let un_hi = (u_max / frame.width_mm.max(1e-6) + 0.5).clamp(0.0, 1.0);
        let vn_lo = (v_min / frame.height_mm.max(1e-6) + 0.5).clamp(0.0, 1.0);
        let vn_hi = (v_max / frame.height_mm.max(1e-6) + 0.5).clamp(0.0, 1.0);
        if u_max < -half_w || u_min > half_w || v_max < -half_h || v_min > half_h {
            return;
        }

        let col_lo = (un_lo * max_u).floor() as usize;
        let col_hi = ((un_hi * max_u).ceil() as usize).min(u_dim - 1);
        let row_lo = (vn_lo * max_v).floor() as usize;
        let row_hi = ((vn_hi * max_v).ceil() as usize).min(v_dim - 1);

        let mut accessor = OctreeAccessor::new(&self.bricks, self.band_limit);
        for row in row_lo..=row_hi {
            let vn = row as f64 / max_v;
            for col in col_lo..=col_hi {
                let un = col as f64 / max_u;
                let lps = frame.norm_uv_to_lps(un, vn);
                if accessor.sample_trilinear_lps(lps) < 0.0 {
                    blend_rgba_px(overlay_rgba, row * u_dim + col, color, alpha);
                }
            }
        }
    }

    fn world_aabb_lps(&self, pad_mm: f64) -> Option<([f64; 3], [f64; 3])> {
        let mut mn = [f64::INFINITY; 3];
        let mut mx = [f64::NEG_INFINITY; 3];
        let mut any = false;
        for level in 0..NUM_LEVELS as u8 {
            let span = 8.0 * level_cell_mm(level);
            for &coord in self.bricks[level as usize].keys() {
                any = true;
                for a in 0..3 {
                    let c0 = coord[a] as f64 * span - pad_mm;
                    let c1 = (coord[a] + 1) as f64 * span + pad_mm;
                    mn[a] = mn[a].min(c0);
                    mx[a] = mx[a].max(c1);
                }
            }
        }
        any.then_some((mn, mx))
    }

    /// Constructs a sparse octree SDF directly from an analytic world-LPS distance closure.
    pub fn from_analytic_sdf<F>(min_lps: [f64; 3], max_lps: [f64; 3], eval: F) -> Self
    where
        F: Fn([f64; 3]) -> f32,
    {
        let min_ext = (max_lps[0] - min_lps[0])
            .min(max_lps[1] - min_lps[1])
            .min(max_lps[2] - min_lps[2]);
        let level: u8 = if min_ext < 20.0 { 2 } else { 1 };
        let mut grid = Self::empty();
        let h = level_cell_mm(level);
        let brick_span = 8.0 * h;
        let pad = grid.band_limit as f64 + 2.0 * h;
        let bx_lo = ((min_lps[0] - pad) / brick_span).floor() as i32;
        let bx_hi = ((max_lps[0] + pad) / brick_span).ceil() as i32;
        let by_lo = ((min_lps[1] - pad) / brick_span).floor() as i32;
        let by_hi = ((max_lps[1] + pad) / brick_span).ceil() as i32;
        let bz_lo = ((min_lps[2] - pad) / brick_span).floor() as i32;
        let bz_hi = ((max_lps[2] + pad) / brick_span).ceil() as i32;
        let bl = grid.band_limit;

        for bz in bz_lo..=bz_hi {
            for by in by_lo..=by_hi {
                for bx in bx_lo..=bx_hi {
                    let mut arr = Box::new([bl; BRICK_VOXELS]);
                    let mut has_in = false;
                    let mut has_band = false;
                    for lz in 0..BRICK_DIM {
                        let pz = (bz * 8 + lz as i32) as f64 * h;
                        let z_off = lz * 64;
                        for ly in 0..BRICK_DIM {
                            let py = (by * 8 + ly as i32) as f64 * h;
                            let row = z_off + ly * BRICK_DIM;
                            for lx in 0..BRICK_DIM {
                                let px = (bx * 8 + lx as i32) as f64 * h;
                                let d = eval([px, py, pz]).clamp(-bl, bl);
                                let v = if d.abs() < 1e-4 {
                                    if d < 0.0 { -1e-4 } else { 1e-4 }
                                } else {
                                    d
                                };
                                if v < bl - 1e-4 {
                                    if v <= -bl + 1e-4 {
                                        has_in = true;
                                    } else {
                                        has_band = true;
                                    }
                                }
                                arr[row + lx] = v;
                            }
                        }
                    }
                    if has_band {
                        grid.bricks[level as usize]
                            .insert([bx, by, bz], BrickData::NarrowBand(arr));
                    } else if has_in {
                        grid.bricks[level as usize].insert([bx, by, bz], BrickData::SolidInside);
                    }
                }
            }
        }

        grid.coarsen_solid_inside_siblings();
        let _ = grid.ensure_halo_and_balance(None, None);
        grid.enforce_all_seams();
        let _ = grid.prune_if_no_interior();
        grid.full_mesh_dirty = !grid.is_empty();
        grid
    }

    fn from_binary_ijk_box<F>(
        geom: &VolumeGeometry,
        bmin: [usize; 3],
        bmax: [usize; 3],
        inside_at: F,
    ) -> Result<Self>
    where
        F: Fn(usize, usize, usize) -> bool,
    {
        let pad_i = ((ADAPTIVE_BAND_LIMIT as f64 / geom.spacing_mm[0]).ceil() as usize + 2).min(16);
        let pad_j = ((ADAPTIVE_BAND_LIMIT as f64 / geom.spacing_mm[1]).ceil() as usize + 2).min(16);
        let pad_k = ((ADAPTIVE_BAND_LIMIT as f64 / geom.spacing_mm[2]).ceil() as usize + 2).min(16);

        let lo = [
            bmin[0] as isize - pad_i as isize,
            bmin[1] as isize - pad_j as isize,
            bmin[2] as isize - pad_k as isize,
        ];
        let hi = [
            bmax[0] as isize + pad_i as isize,
            bmax[1] as isize + pad_j as isize,
            bmax[2] as isize + pad_k as isize,
        ];
        let sub_dims = [
            (hi[0] - lo[0] + 1).max(3) as usize,
            (hi[1] - lo[1] + 1).max(3) as usize,
            (hi[2] - lo[2] + 1).max(3) as usize,
        ];
        let sub_origin = geom.ijk_to_lps([lo[0] as f64, lo[1] as f64, lo[2] as f64]);
        let sub_geom =
            VolumeGeometry::with_direction(sub_dims, sub_origin, geom.spacing_mm, geom.direction)?;

        let total = sub_dims[0] * sub_dims[1] * sub_dims[2];
        let [dims_x, dims_y, dims_z] = geom.dims;
        let mut inside_flags = vec![false; total];
        let mut dist_to_out = vec![1.0e20_f32; total];
        let mut dist_to_in = vec![1.0e20_f32; total];

        for sz in 0..sub_dims[2] {
            let gz = lo[2] + sz as isize;
            for sy in 0..sub_dims[1] {
                let gy = lo[1] + sy as isize;
                for sx in 0..sub_dims[0] {
                    let gx = lo[0] + sx as isize;
                    let idx = sub_geom.linear_index(sx, sy, sz);
                    let in_vol = gx >= 0
                        && gy >= 0
                        && gz >= 0
                        && (gx as usize) < dims_x
                        && (gy as usize) < dims_y
                        && (gz as usize) < dims_z
                        && inside_at(gx as usize, gy as usize, gz as usize);
                    inside_flags[idx] = in_vol;
                    if in_vol {
                        dist_to_in[idx] = 0.0;
                    } else {
                        dist_to_out[idx] = 0.0;
                    }
                }
            }
        }

        edt_3d_squared(&mut dist_to_out, sub_dims, geom.spacing_mm);
        edt_3d_squared(&mut dist_to_in, sub_dims, geom.spacing_mm);

        let min_sp = geom.spacing_mm[0]
            .min(geom.spacing_mm[1])
            .min(geom.spacing_mm[2]);
        let s_half = (0.5 * min_sp) as f32;
        let mut phi_box = vec![0.0_f32; total];
        for idx in 0..total {
            if inside_flags[idx] {
                let d = (dist_to_out[idx].sqrt() - s_half).max(1e-3);
                phi_box[idx] = -d;
            } else {
                let d = (dist_to_in[idx].sqrt() - s_half).max(1e-3);
                phi_box[idx] = d;
            }
        }
        if sub_dims[0] >= 5 && sub_dims[1] >= 5 && sub_dims[2] >= 5 {
            smooth_sdf_3d(&mut phi_box, sub_dims);
        }

        let (sub_lps_min, sub_lps_max) = sub_geom.bounding_box_lps();
        let [snx, sny, snz] = sub_dims;
        let sample_sub = |p_lps: [f64; 3]| -> f32 {
            let [fx, fy, fz] = sub_geom.lps_to_ijk(p_lps);
            if fx < 0.0
                || fy < 0.0
                || fz < 0.0
                || fx >= (snx - 1) as f64
                || fy >= (sny - 1) as f64
                || fz >= (snz - 1) as f64
            {
                return ADAPTIVE_BAND_LIMIT;
            }
            let i0 = fx.floor() as usize;
            let j0 = fy.floor() as usize;
            let k0 = fz.floor() as usize;
            let i1 = (i0 + 1).min(snx - 1);
            let j1 = (j0 + 1).min(sny - 1);
            let k1 = (k0 + 1).min(snz - 1);
            let tx = (fx - i0 as f64) as f32;
            let ty = (fy - j0 as f64) as f32;
            let tz = (fz - k0 as f64) as f32;
            let at = |ii: usize, jj: usize, kk: usize| -> f32 {
                phi_box[ii + jj * snx + kk * snx * sny]
            };
            let c00 = at(i0, j0, k0) * (1.0 - tx) + at(i1, j0, k0) * tx;
            let c10 = at(i0, j1, k0) * (1.0 - tx) + at(i1, j1, k0) * tx;
            let c01 = at(i0, j0, k1) * (1.0 - tx) + at(i1, j0, k1) * tx;
            let c11 = at(i0, j1, k1) * (1.0 - tx) + at(i1, j1, k1) * tx;
            let c0 = c00 * (1.0 - ty) + c10 * ty;
            let c1 = c01 * (1.0 - ty) + c11 * ty;
            c0 * (1.0 - tz) + c1 * tz
        };

        let mut grid = Self::from_analytic_sdf(sub_lps_min, sub_lps_max, sample_sub);
        grid.redistance_all_narrow_band(2);
        grid.enforce_all_seams();
        grid.full_mesh_dirty = !grid.is_empty();
        Ok(grid)
    }

    /// Converts an external I/O `VoxelMask` into a continuous `SparseSdfGrid` via local 3D EDT.
    pub fn from_voxel_mask(mask: &VoxelMask) -> Result<Self> {
        let Some((bmin, bmax)) = mask.bounding_box_ijk() else {
            return Ok(Self::empty());
        };
        Self::from_binary_ijk_box(&mask.geometry, bmin, bmax, |i, j, k| mask.get(i, j, k))
    }

    /// Builds a continuous `SparseSdfGrid` by thresholding HU values in `vol`.
    pub fn from_threshold(
        vol: &ImageVolume,
        min_hu: f32,
        max_hu: f32,
        bounds_lps: Option<([f64; 3], [f64; 3])>,
    ) -> Result<Self> {
        let lo_hu = min_hu.min(max_hu);
        let hi_hu = min_hu.max(max_hu);
        let [nx, ny, nz] = vol.geometry.dims;
        let (mut i0, mut i1, mut j0, mut j1, mut k0, mut k1) =
            (0usize, nx - 1, 0usize, ny - 1, 0usize, nz - 1);

        if let Some((b0, b1)) = bounds_lps {
            let mut fmin = [f64::INFINITY; 3];
            let mut fmax = [f64::NEG_INFINITY; 3];
            for &x in &[b0[0].min(b1[0]), b0[0].max(b1[0])] {
                for &y in &[b0[1].min(b1[1]), b0[1].max(b1[1])] {
                    for &z in &[b0[2].min(b1[2]), b0[2].max(b1[2])] {
                        let ijk = vol.geometry.lps_to_ijk([x, y, z]);
                        for a in 0..3 {
                            fmin[a] = fmin[a].min(ijk[a]);
                            fmax[a] = fmax[a].max(ijk[a]);
                        }
                    }
                }
            }
            i0 = (fmin[0].floor() as isize).max(0) as usize;
            i1 = (fmax[0].ceil() as isize).min(nx as isize - 1).max(-1) as usize;
            j0 = (fmin[1].floor() as isize).max(0) as usize;
            j1 = (fmax[1].ceil() as isize).min(ny as isize - 1).max(-1) as usize;
            k0 = (fmin[2].floor() as isize).max(0) as usize;
            k1 = (fmax[2].ceil() as isize).min(nz as isize - 1).max(-1) as usize;
            if i0 >= nx || j0 >= ny || k0 >= nz || i0 > i1 || j0 > j1 || k0 > k1 {
                return Ok(Self::empty());
            }
        }

        let in_box = |i: usize, j: usize, k: usize| -> bool {
            let Some(hu) = vol.get(i, j, k) else {
                return false;
            };
            if hu < lo_hu || hu > hi_hu {
                return false;
            }
            if let Some((b0, b1)) = bounds_lps {
                let p = vol.geometry.ijk_to_lps([i as f64, j as f64, k as f64]);
                for a in 0..3 {
                    let lo = b0[a].min(b1[a]);
                    let hi = b0[a].max(b1[a]);
                    if p[a] < lo || p[a] > hi {
                        return false;
                    }
                }
            }
            true
        };

        let mut bmin = [usize::MAX; 3];
        let mut bmax = [0usize; 3];
        let mut found = false;
        for k in k0..=k1 {
            for j in j0..=j1 {
                for i in i0..=i1 {
                    if in_box(i, j, k) {
                        found = true;
                        bmin[0] = bmin[0].min(i);
                        bmin[1] = bmin[1].min(j);
                        bmin[2] = bmin[2].min(k);
                        bmax[0] = bmax[0].max(i);
                        bmax[1] = bmax[1].max(j);
                        bmax[2] = bmax[2].max(k);
                    }
                }
            }
        }
        if !found {
            return Ok(Self::empty());
        }
        Self::from_binary_ijk_box(&vol.geometry, bmin, bmax, in_box)
    }

    /// Converts imported axial RTSTRUCT `ContourSet` loops on `geom` directly into a `SparseSdfGrid`.
    pub fn from_contours(contours: &ContourSet, geom: &VolumeGeometry) -> Result<Self> {
        let basis_o = DVec3::from(geom.origin_lps);
        let basis_u = DVec3::from(geom.direction[0]).normalize();
        let basis_v = DVec3::from(geom.direction[1]).normalize();
        let basis_n = DVec3::from(geom.direction[2]).normalize();
        let sz = geom.spacing_mm[2].max(0.25);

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
                        let rel = DVec3::from(lps) - basis_o;
                        let u = rel.dot(basis_u);
                        let v = rel.dot(basis_v);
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
                let w_pos = (DVec3::from(geom.ijk_to_lps([0.0, 0.0, slice_k as f64])) - basis_o)
                    .dot(basis_n);
                slice_entries.push((slice_k, w_pos, slice_polys_uv));
            }
        }

        let mut grid = Self::empty();
        if slice_entries.is_empty() {
            return Ok(grid);
        }

        let first_w = slice_entries[0].1;
        let last_w = slice_entries[slice_entries.len() - 1].1;
        let min_ext = (u_max - u_min)
            .min(v_max - v_min)
            .min((last_w - first_w).max(sz));
        let sample_h = if min_ext < 16.0 {
            level_cell_mm(2)
        } else {
            level_cell_mm(1)
        };
        let inv_sample_h = 1.0 / sample_h;
        let pad_xy = (2.0 * sample_h).max(2.5);
        let pad_z = sz.max(2.0 * sample_h);
        let u0 = u_min - pad_xy;
        let v0 = v_min - pad_xy;
        let w0 = first_w - pad_z;
        let w1 = last_w + pad_z;

        let lx_grid = ((((u_max + pad_xy) - u0) * inv_sample_h).ceil() as usize + 1).max(3);
        let ly_grid = ((((v_max + pad_xy) - v0) * inv_sample_h).ceil() as usize + 1).max(3);
        let u1 = u0 + (lx_grid - 1) as f64 * sample_h;
        let v1 = v0 + (ly_grid - 1) as f64 * sample_h;

        let mut slice_sdfs: Vec<Vec<f32>> = Vec::with_capacity(slice_entries.len());
        for (_, _, polys_uv) in &slice_entries {
            slice_sdfs.push(compute_slice_sdf_2d_raw(
                polys_uv, u0, v0, sample_h, lx_grid, ly_grid,
            ));
        }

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

        let band_limit = grid.band_limit;
        let half_dz = (0.5 * sz) as f32;
        let eval_contour_sdf = |px: f64, py: f64, pz: f64| -> f32 {
            let rel = DVec3::new(px, py, pz) - basis_o;
            let u = rel.dot(basis_u);
            let v = rel.dot(basis_v);
            let w = rel.dot(basis_n);
            let sample_slice_2d = |s_idx: usize| -> f32 {
                let uc = u.clamp(u0, u1);
                let vc = v.clamp(v0, v1);
                let fx = ((uc - u0) * inv_sample_h).clamp(0.0, (lx_grid - 1) as f64);
                let fy = ((vc - v0) * inv_sample_h).clamp(0.0, (ly_grid - 1) as f64);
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
            let raw = if w <= first_w {
                rounded_cap_sdf(sample_slice_2d(0), (first_w - w) as f32, half_dz)
            } else if w >= last_w {
                rounded_cap_sdf(
                    sample_slice_2d(slice_sdfs.len() - 1),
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
                let sa = sample_slice_2d(a);
                let sb = sample_slice_2d(b);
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
            if clamped < 0.0 {
                clamped.min(-1e-4)
            } else {
                clamped.max(1e-4)
            }
        };

        let fill_contour_brick = |level: u8, coord: [i32; 3]| -> Box<[f32; BRICK_VOXELS]> {
            let h_lvl = level_cell_mm(level);
            let mut arr = Box::new([band_limit; BRICK_VOXELS]);
            for lz in 0..BRICK_DIM {
                let pz = (coord[2] * 8 + lz as i32) as f64 * h_lvl;
                let z_base = lz * 64;
                for ly in 0..BRICK_DIM {
                    let py = (coord[1] * 8 + ly as i32) as f64 * h_lvl;
                    let row_base = z_base + ly * BRICK_DIM;
                    for lx in 0..BRICK_DIM {
                        let px = (coord[0] * 8 + lx as i32) as f64 * h_lvl;
                        arr[row_base + lx] = eval_contour_sdf(px, py, pz);
                    }
                }
            }
            arr
        };

        let target_lvl: u8 = if min_ext < 16.0 {
            2
        } else if min_ext < 48.0 {
            1
        } else {
            0
        };
        let h_t = level_cell_mm(target_lvl);
        let brick_span = 8.0 * h_t;
        let bx_lo = (lps_min[0] / brick_span).floor() as i32 - 1;
        let bx_hi = (lps_max[0] / brick_span).ceil() as i32 + 1;
        let by_lo = (lps_min[1] / brick_span).floor() as i32 - 1;
        let by_hi = (lps_max[1] / brick_span).ceil() as i32 + 1;
        let bz_lo = (lps_min[2] / brick_span).floor() as i32 - 1;
        let bz_hi = (lps_max[2] / brick_span).ceil() as i32 + 1;

        for bz in bz_lo..=bz_hi {
            for by in by_lo..=by_hi {
                for bx in bx_lo..=bx_hi {
                    let key = [bx, by, bz];
                    let arr = fill_contour_brick(target_lvl, key);
                    grid.bricks[target_lvl as usize].insert(key, BrickData::NarrowBand(arr));
                    compact_brick(&mut grid.bricks[target_lvl as usize], key, band_limit);
                }
            }
        }

        grid.coarsen_solid_inside_siblings();
        let _ = grid.ensure_halo_and_balance(None, None);
        grid.enforce_all_seams();
        grid.redistance_all_narrow_band(2);
        grid.enforce_all_seams();
        let _ = grid.prune_if_no_interior();
        grid.full_mesh_dirty = !grid.is_empty();
        Ok(grid)
    }

    /// Exports this continuous SDF onto an explicit voxel grid at the I/O boundary.
    pub fn to_voxel_mask(&self, target_geom: &VolumeGeometry) -> Result<VoxelMask> {
        let mut mask = VoxelMask::new_empty(target_geom.clone())?;
        let Some((bmin_lps, bmax_lps)) = self.world_aabb_lps(2.0) else {
            return Ok(mask);
        };
        let mut fmin = [f64::INFINITY; 3];
        let mut fmax = [f64::NEG_INFINITY; 3];
        for &x in &[bmin_lps[0], bmax_lps[0]] {
            for &y in &[bmin_lps[1], bmax_lps[1]] {
                for &z in &[bmin_lps[2], bmax_lps[2]] {
                    let ijk = target_geom.lps_to_ijk([x, y, z]);
                    for a in 0..3 {
                        fmin[a] = fmin[a].min(ijk[a]);
                        fmax[a] = fmax[a].max(ijk[a]);
                    }
                }
            }
        }
        let [nx, ny, nz] = target_geom.dims;
        let i_lo = (fmin[0].floor() as isize).max(0) as usize;
        let i_hi = (fmax[0].ceil() as isize).min(nx as isize - 1);
        let j_lo = (fmin[1].floor() as isize).max(0) as usize;
        let j_hi = (fmax[1].ceil() as isize).min(ny as isize - 1);
        let k_lo = (fmin[2].floor() as isize).max(0) as usize;
        let k_hi = (fmax[2].ceil() as isize).min(nz as isize - 1);
        if i_hi < i_lo as isize || j_hi < j_lo as isize || k_hi < k_lo as isize {
            return Ok(mask);
        }

        let mut accessor = OctreeAccessor::new(&self.bricks, self.band_limit);
        for k in k_lo..=(k_hi as usize) {
            for j in j_lo..=(j_hi as usize) {
                for i in i_lo..=(i_hi as usize) {
                    let lps = target_geom.ijk_to_lps([i as f64, j as f64, k as f64]);
                    if accessor.sample_trilinear_lps(lps) < 0.0 {
                        mask.set(i, j, k, true);
                    }
                }
            }
        }
        Ok(mask)
    }

    /// Exports axial RTSTRUCT `ContourSet` loops directly from the SDF on `target_geom`.
    pub fn to_contours(&self, target_geom: &VolumeGeometry) -> Result<ContourSet> {
        let mut contours = ContourSet::new();
        let Some((bmin_lps, bmax_lps)) = self.world_aabb_lps(2.0) else {
            return Ok(contours);
        };
        let mut kmin = f64::INFINITY;
        let mut kmax = f64::NEG_INFINITY;
        for &x in &[bmin_lps[0], bmax_lps[0]] {
            for &y in &[bmin_lps[1], bmax_lps[1]] {
                for &z in &[bmin_lps[2], bmax_lps[2]] {
                    let k = target_geom.lps_to_ijk([x, y, z])[2];
                    kmin = kmin.min(k);
                    kmax = kmax.max(k);
                }
            }
        }
        let nz = target_geom.dims[2];
        let k_lo = (kmin.floor() as isize).max(0) as usize;
        let k_hi = (kmax.ceil() as isize).min(nz as isize - 1);
        if k_hi < k_lo as isize {
            return Ok(contours);
        }
        for k in k_lo..=(k_hi as usize) {
            let frame = PlaneFrame::from_orthogonal(target_geom, SlicePlane::Axial, k);
            for pts in self.slice_contours_on_plane_frame(&frame, 0.0) {
                contours.add_polygon(k as i32, ContourPolygon::new(pts));
            }
        }
        Ok(contours)
    }
}

#[derive(Serialize, Deserialize)]
enum BrickWire<'a> {
    SolidInside,
    NarrowBand(std::borrow::Cow<'a, [f32]>),
}

#[derive(Serialize, Deserialize)]
struct BrickEntryWire<'a> {
    coord: [i32; 3],
    data: BrickWire<'a>,
}

#[derive(Serialize, Deserialize)]
struct SparseSdfGridWire<'a> {
    band_limit: f32,
    levels: [Vec<BrickEntryWire<'a>>; NUM_LEVELS],
}

impl PartialEq for SparseSdfGrid {
    fn eq(&self, other: &Self) -> bool {
        (self.band_limit - other.band_limit).abs() <= 1e-6 && self.bricks == other.bricks
    }
}

impl Serialize for SparseSdfGrid {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        let mut levels: [Vec<BrickEntryWire<'_>>; NUM_LEVELS] =
            [Vec::new(), Vec::new(), Vec::new()];
        for lvl in 0..NUM_LEVELS {
            let mut entries: Vec<([i32; 3], &BrickData)> =
                self.bricks[lvl].iter().map(|(&c, d)| (c, d)).collect();
            entries.sort_unstable_by_key(|(c, _)| *c);
            levels[lvl] = entries
                .into_iter()
                .map(|(coord, d)| {
                    let data = match d {
                        BrickData::SolidInside => BrickWire::SolidInside,
                        BrickData::NarrowBand(arr) => {
                            BrickWire::NarrowBand(std::borrow::Cow::Borrowed(&arr[..]))
                        }
                    };
                    BrickEntryWire { coord, data }
                })
                .collect();
        }
        let wire = SparseSdfGridWire {
            band_limit: self.band_limit,
            levels,
        };
        wire.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for SparseSdfGrid {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        let wire = SparseSdfGridWire::deserialize(deserializer)?;
        if !wire.band_limit.is_finite() || wire.band_limit <= 0.0 {
            return Err(serde::de::Error::custom("invalid SparseSdfGrid band_limit"));
        }
        let mut grid = Self::empty();
        grid.band_limit = wire.band_limit;
        for (lvl, list) in wire.levels.into_iter().enumerate() {
            for entry in list {
                let bdata = match entry.data {
                    BrickWire::SolidInside => BrickData::SolidInside,
                    BrickWire::NarrowBand(slice) => {
                        if slice.len() != BRICK_VOXELS {
                            return Err(serde::de::Error::invalid_length(
                                slice.len(),
                                &"512 brick SDF voxels",
                            ));
                        }
                        let mut arr = Box::new([0.0_f32; BRICK_VOXELS]);
                        arr.copy_from_slice(&slice);
                        BrickData::NarrowBand(arr)
                    }
                };
                grid.bricks[lvl].insert(entry.coord, bdata);
            }
        }
        grid.full_mesh_dirty = !grid.is_empty();
        Ok(grid)
    }
}

#[inline]
fn blend_rgba_px(overlay_rgba: &mut [u8], px_idx: usize, color: [u8; 4], alpha: f32) {
    let base = px_idx * 4;
    let dst_a = overlay_rgba[base + 3] as f32 / 255.0;
    let out_a = alpha + dst_a * (1.0 - alpha);
    if out_a > 1e-4 {
        for c in 0..3 {
            let src_c = color[c] as f32 / 255.0;
            let dst_c = overlay_rgba[base + c] as f32 / 255.0;
            let blended = (src_c * alpha + dst_c * dst_a * (1.0 - alpha)) / out_a;
            overlay_rgba[base + c] = (blended * 255.0).round() as u8;
        }
        overlay_rgba[base + 3] = (out_a * 255.0).round() as u8;
    }
}

fn merge_boolean_cell(
    a: &SparseSdfGrid,
    b: &SparseSdfGrid,
    op: BooleanOp,
    level: u8,
    coord: [i32; 3],
    out: &mut SparseSdfGrid,
) {
    let ua = a.subtree_uniform_kind(level, coord);
    let ub = b.subtree_uniform_kind(level, coord);
    match (ua, ub, op) {
        (Some(true), _, BooleanOp::Union) | (_, Some(true), BooleanOp::Union) => {
            out.bricks[level as usize].insert(coord, BrickData::SolidInside);
            return;
        }
        (Some(false), _, BooleanOp::Union) => {
            b.copy_subtree_into(level, coord, out);
            return;
        }
        (_, Some(false), BooleanOp::Union) => {
            a.copy_subtree_into(level, coord, out);
            return;
        }
        (Some(false), _, BooleanOp::Intersect)
        | (_, Some(false), BooleanOp::Intersect)
        | (Some(false), _, BooleanOp::Subtract)
        | (_, Some(true), BooleanOp::Subtract) => return,
        (Some(true), Some(true), BooleanOp::Intersect)
        | (Some(true), Some(false), BooleanOp::Subtract) => {
            out.bricks[level as usize].insert(coord, BrickData::SolidInside);
            return;
        }
        (_, Some(false), BooleanOp::Subtract) => {
            a.copy_subtree_into(level, coord, out);
            return;
        }
        (Some(true), None, BooleanOp::Intersect) => {
            b.copy_subtree_into(level, coord, out);
            return;
        }
        (None, Some(true), BooleanOp::Intersect) => {
            a.copy_subtree_into(level, coord, out);
            return;
        }
        _ => {}
    }

    if level < 2 && (a.has_finer_descendant(level, coord) || b.has_finer_descendant(level, coord)) {
        for dz in 0..2 {
            for dy in 0..2 {
                for dx in 0..2 {
                    merge_boolean_cell(
                        a,
                        b,
                        op,
                        level + 1,
                        [coord[0] * 2 + dx, coord[1] * 2 + dy, coord[2] * 2 + dz],
                        out,
                    );
                }
            }
        }
        return;
    }

    let bl = out.band_limit;
    let bs = level_brick_units(level);
    let s = level_cell_units(level);
    let g0 = [coord[0] * bs, coord[1] * bs, coord[2] * bs];
    let mut acc_a = OctreeAccessor::new(&a.bricks, a.band_limit);
    let mut acc_b = OctreeAccessor::new(&b.bricks, b.band_limit);
    let mut arr = Box::new([bl; BRICK_VOXELS]);
    for lz in 0..BRICK_DIM {
        let gz = g0[2] + (lz as i32) * s;
        for ly in 0..BRICK_DIM {
            let gy = g0[1] + (ly as i32) * s;
            let row = lz * 64 + ly * BRICK_DIM;
            for lx in 0..BRICK_DIM {
                let gx = g0[0] + (lx as i32) * s;
                let da = acc_a.sample_at_fine(gx, gy, gz);
                let db = acc_b.sample_at_fine(gx, gy, gz);
                let v = match op {
                    BooleanOp::Union => da.min(db),
                    BooleanOp::Intersect => da.max(db),
                    BooleanOp::Subtract => da.max(-db),
                };
                arr[row + lx] = v.clamp(-bl, bl);
            }
        }
    }
    out.bricks[level as usize].insert(coord, BrickData::NarrowBand(arr));
    compact_brick(&mut out.bricks[level as usize], coord, bl);
    if matches!(
        out.bricks[level as usize].get(&coord),
        Some(BrickData::NarrowBand(_))
    ) {
        out.last_dirty_bricks.insert(OctreeKey::new(level, coord));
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

struct SphereCapsuleBrickEval {
    s: i32,
    g0: [i32; 3],
    lx_range: [usize; 2],
    ly_range: [usize; 2],
    lz_range: [usize; 2],
    a_v: DVec3,
    b_v: DVec3,
    radius_mm: f64,
    reach: f64,
    erase: bool,
    band_limit: f32,
}

#[inline]
fn dist_point_to_segment_3d(p: DVec3, a: DVec3, b: DVec3) -> f64 {
    let ab = b - a;
    let len2 = ab.length_squared();
    if len2 <= 1e-12 {
        return (p - a).length();
    }
    let t = ((p - a).dot(ab) / len2).clamp(0.0, 1.0);
    (p - (a + ab * t)).length()
}

#[inline]
fn dist_sq_point_to_segment_precomp(p: DVec3, a: DVec3, ab: DVec3, inv_ab_len_sq: f64) -> f64 {
    let ap = p - a;
    if inv_ab_len_sq <= 0.0 {
        return ap.length_squared();
    }
    let t = (ap.dot(ab) * inv_ab_len_sq).clamp(0.0, 1.0);
    (ap - ab * t).length_squared()
}

fn apply_sphere_to_existing_brick(
    arr: &mut [f32; BRICK_VOXELS],
    ctx: &SphereCapsuleBrickEval,
    dirty_gmin: &mut [i32; 3],
    dirty_gmax: &mut [i32; 3],
) -> bool {
    let ab = ctx.b_v - ctx.a_v;
    let ab_len_sq = ab.length_squared();
    let inv_ab_len_sq = if ab_len_sq > 1e-18 {
        1.0 / ab_len_sq
    } else {
        0.0
    };
    let reach_sq = ctx.reach * ctx.reach;
    let mut changed = false;
    for lz in ctx.lz_range[0]..=ctx.lz_range[1] {
        let gz = ctx.g0[2] + (lz as i32) * ctx.s;
        let pz = gz as f64 * BASE_CELL_MM;
        let z_base = lz * 64;
        for ly in ctx.ly_range[0]..=ctx.ly_range[1] {
            let gy = ctx.g0[1] + (ly as i32) * ctx.s;
            let py = gy as f64 * BASE_CELL_MM;
            let row_base = z_base + ly * BRICK_DIM;
            for lx in ctx.lx_range[0]..=ctx.lx_range[1] {
                let gx = ctx.g0[0] + (lx as i32) * ctx.s;
                let d_sq = dist_sq_point_to_segment_precomp(
                    DVec3::new(gx as f64 * BASE_CELL_MM, py, pz),
                    ctx.a_v,
                    ab,
                    inv_ab_len_sq,
                );
                if d_sq > reach_sq {
                    continue;
                }
                let sd = (d_sq.sqrt() - ctx.radius_mm) as f32;
                let lidx = row_base + lx;
                let cur = arr[lidx];
                let next = (if ctx.erase { cur.max(-sd) } else { cur.min(sd) })
                    .clamp(-ctx.band_limit, ctx.band_limit);
                if (next - cur).abs() > 1e-6 {
                    arr[lidx] = next;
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

fn apply_sphere_to_uniform_brick(
    init_val: f32,
    ctx: &SphereCapsuleBrickEval,
    dirty_gmin: &mut [i32; 3],
    dirty_gmax: &mut [i32; 3],
) -> Option<Box<[f32; BRICK_VOXELS]>> {
    let ab = ctx.b_v - ctx.a_v;
    let ab_len_sq = ab.length_squared();
    let inv_ab_len_sq = if ab_len_sq > 1e-18 {
        1.0 / ab_len_sq
    } else {
        0.0
    };
    let reach_sq = ctx.reach * ctx.reach;
    let mut scratch: Option<Box<[f32; BRICK_VOXELS]>> = None;
    for lz in ctx.lz_range[0]..=ctx.lz_range[1] {
        let gz = ctx.g0[2] + (lz as i32) * ctx.s;
        let pz = gz as f64 * BASE_CELL_MM;
        let z_base = lz * 64;
        for ly in ctx.ly_range[0]..=ctx.ly_range[1] {
            let gy = ctx.g0[1] + (ly as i32) * ctx.s;
            let py = gy as f64 * BASE_CELL_MM;
            let row_base = z_base + ly * BRICK_DIM;
            for lx in ctx.lx_range[0]..=ctx.lx_range[1] {
                let gx = ctx.g0[0] + (lx as i32) * ctx.s;
                let d_sq = dist_sq_point_to_segment_precomp(
                    DVec3::new(gx as f64 * BASE_CELL_MM, py, pz),
                    ctx.a_v,
                    ab,
                    inv_ab_len_sq,
                );
                if d_sq > reach_sq {
                    continue;
                }
                let sd = (d_sq.sqrt() - ctx.radius_mm) as f32;
                let next = (if ctx.erase {
                    init_val.max(-sd)
                } else {
                    init_val.min(sd)
                })
                .clamp(-ctx.band_limit, ctx.band_limit);
                if (next - init_val).abs() > 1e-6 {
                    let lidx = row_base + lx;
                    let arr = scratch.get_or_insert_with(|| Box::new([init_val; BRICK_VOXELS]));
                    arr[lidx] = next;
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

struct SlabBrickEval<'a> {
    s: i32,
    h: f64,
    g0: [i32; 3],
    lx_range: [usize; 2],
    ly_range: [usize; 2],
    lz_range: [usize; 2],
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
    let _ = ctx.h;
    for lz in ctx.lz_range[0]..=ctx.lz_range[1] {
        let gz = ctx.g0[2] + (lz as i32) * ctx.s;
        let pz = gz as f64 * BASE_CELL_MM;
        let z_base = lz * 64;
        for ly in ctx.ly_range[0]..=ctx.ly_range[1] {
            let gy = ctx.g0[1] + (ly as i32) * ctx.s;
            let py = gy as f64 * BASE_CELL_MM;
            let row_base = z_base + ly * BRICK_DIM;
            for lx in ctx.lx_range[0]..=ctx.lx_range[1] {
                let gx = ctx.g0[0] + (lx as i32) * ctx.s;
                let Some(slab) = eval_slab_at(ctx, gx as f64 * BASE_CELL_MM, py, pz) else {
                    continue;
                };
                let lidx = row_base + lx;
                let cur = arr[lidx];
                let next = (if ctx.erase {
                    cur.max(-slab)
                } else {
                    cur.min(slab)
                })
                .clamp(-ctx.band_limit, ctx.band_limit);
                if (next - cur).abs() > 1e-6 {
                    arr[lidx] = next;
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
    for lz in ctx.lz_range[0]..=ctx.lz_range[1] {
        let gz = ctx.g0[2] + (lz as i32) * ctx.s;
        let pz = gz as f64 * BASE_CELL_MM;
        let z_base = lz * 64;
        for ly in ctx.ly_range[0]..=ctx.ly_range[1] {
            let gy = ctx.g0[1] + (ly as i32) * ctx.s;
            let py = gy as f64 * BASE_CELL_MM;
            let row_base = z_base + ly * BRICK_DIM;
            for lx in ctx.lx_range[0]..=ctx.lx_range[1] {
                let gx = ctx.g0[0] + (lx as i32) * ctx.s;
                let Some(slab) = eval_slab_at(ctx, gx as f64 * BASE_CELL_MM, py, pz) else {
                    continue;
                };
                let next = (if ctx.erase {
                    init_val.max(-slab)
                } else {
                    init_val.min(slab)
                })
                .clamp(-ctx.band_limit, ctx.band_limit);
                if (next - init_val).abs() > 1e-6 {
                    let lidx = row_base + lx;
                    let arr = scratch.get_or_insert_with(|| Box::new([init_val; BRICK_VOXELS]));
                    arr[lidx] = next;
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
    level: u8,
    bx: i32,
    by: i32,
    nb_sorted_zs: &[i32],
    spans: &[(i32, i32)],
) {
    let bs = level_brick_units(level);
    for &(gz_lo, gz_hi) in spans {
        let bz_lo = gz_lo.div_euclid(bs);
        let bz_hi = gz_hi.div_euclid(bs);
        for bz in bz_lo..=bz_hi {
            if nb_sorted_zs.binary_search(&bz).is_ok() {
                continue;
            }
            let z_corner = bz * bs;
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

fn fill_dist_bricks_at_level(
    mesh: &TriangleMesh,
    level: u8,
    filter_coords: Option<&HashSet<[i32; 3]>>,
    compute_dists: bool,
) -> (BrickMap<Box<[f32; BRICK_VOXELS]>>, BrickMap<f32>) {
    let h = level_cell_mm(level);
    let inv_h = 1.0 / h;
    let h32 = h as f32;
    let band_cells = 2_i32;
    let init_dist_sq = (2.25 * h32).powi(2);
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
        return (BrickMap::default(), BrickMap::default());
    }

    let nx = (bmax[0] - bmin[0] + 1) as usize;
    let ny = (bmax[1] - bmin[1] + 1) as usize;
    let nz = (bmax[2] - bmin[2] + 1) as usize;
    let lut_len = nx.saturating_mul(ny).saturating_mul(nz);
    let use_lut = compute_dists && filter_coords.is_none() && lut_len > 0 && lut_len <= 32_768;

    let mut lut = if use_lut {
        vec![u32::MAX; lut_len]
    } else {
        Vec::new()
    };
    let mut pool: Vec<Box<[f32; BRICK_VOXELS]>> = Vec::new();
    let mut pool_keys: Vec<[i32; 3]> = Vec::new();
    let xy = nx * ny;

    let mut dist_bricks: BrickMap<Box<[f32; BRICK_VOXELS]>> = BrickMap::default();
    let mut ref_norms: BrickMap<Vec3> = BrickMap::default();
    let mut min_dots: BrickMap<f32> = BrickMap::default();

    for tri in mesh.indices.as_chunks::<3>().0 {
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
            let z_lut = if use_lut {
                (bz - bmin[2]) as usize * xy
            } else {
                0
            };
            for by in by_lo..=by_hi {
                let y0 = (by * 8).max(gy_lo);
                let y1 = (by * 8 + 7).min(gy_hi);
                let y_lut = if use_lut {
                    z_lut + (by - bmin[1]) as usize * nx
                } else {
                    0
                };
                for bx in bx_lo..=bx_hi {
                    let key = [bx, by, bz];
                    if let Some(filter) = filter_coords
                        && !filter.contains(&key)
                    {
                        continue;
                    }
                    if has_normal {
                        if let Some(rn) = ref_norms.get(&key) {
                            let dot = unit_n.dot(*rn);
                            let entry = min_dots.entry(key).or_insert(1.0);
                            if dot < *entry {
                                *entry = dot;
                            }
                        } else {
                            ref_norms.insert(key, unit_n);
                            min_dots.insert(key, 1.0);
                        }
                    }
                    if !compute_dists {
                        continue;
                    }

                    let x0 = (bx * 8).max(gx_lo);
                    let x1 = (bx * 8 + 7).min(gx_hi);
                    let d_arr: &mut Box<[f32; BRICK_VOXELS]> = if use_lut {
                        let l_idx = y_lut + (bx - bmin[0]) as usize;
                        let slot = if lut[l_idx] == u32::MAX {
                            let id = pool.len() as u32;
                            lut[l_idx] = id;
                            pool.push(Box::new([init_dist_sq; BRICK_VOXELS]));
                            pool_keys.push(key);
                            id as usize
                        } else {
                            lut[l_idx] as usize
                        };
                        &mut pool[slot]
                    } else {
                        dist_bricks
                            .entry(key)
                            .or_insert_with(|| Box::new([init_dist_sq; BRICK_VOXELS]))
                    };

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

    if use_lut {
        dist_bricks = BrickMap::with_capacity_and_hasher(pool.len(), Default::default());
        for (key, arr) in pool_keys.into_iter().zip(pool) {
            dist_bricks.insert(key, arr);
        }
    }
    (dist_bricks, min_dots)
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

#[inline]
fn corner_stencil_grad(
    stencil: &[f32; STENCIL_VOXELS],
    lx: usize,
    ly: usize,
    lz: usize,
    corner: usize,
) -> [f64; 3] {
    let sx = lx + (corner & 1) + 1;
    let sy = ly + ((corner >> 1) & 1) + 1;
    let sz = lz + ((corner >> 2) & 1) + 1;
    let stride_z = STENCIL_DIM * STENCIL_DIM;
    let idx = sz * stride_z + sy * STENCIL_DIM + sx;
    let gx = (stencil[idx + 1] - stencil[idx - 1]) as f64;
    let gy = (stencil[idx + STENCIL_DIM] - stencil[idx - STENCIL_DIM]) as f64;
    let gz = (stencil[idx + stride_z] - stencil[idx - stride_z]) as f64;
    let len = (gx * gx + gy * gy + gz * gz).sqrt();
    if len > 1e-8 {
        let inv = 1.0 / len;
        [gx * inv, gy * inv, gz * inv]
    } else {
        [0.0, 0.0, 1.0]
    }
}

fn jacobi_svd_3x3(mut a: [[f64; 3]; 3]) -> ([f64; 3], [[f64; 3]; 3]) {
    let mut v = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    for _sweep in 0..8 {
        for (p, q) in [(0usize, 1usize), (0, 2), (1, 2)] {
            let apq = a[p][q];
            if apq.abs() <= 1e-12 {
                continue;
            }
            let app = a[p][p];
            let aqq = a[q][q];
            let tau = (aqq - app) / (2.0 * apq);
            let t = if tau >= 0.0 {
                1.0 / (tau + (1.0 + tau * tau).sqrt())
            } else {
                -1.0 / (-tau + (1.0 + tau * tau).sqrt())
            };
            let c = 1.0 / (1.0 + t * t).sqrt();
            let s = t * c;

            a[p][p] = app - t * apq;
            a[q][q] = aqq + t * apq;
            a[p][q] = 0.0;
            a[q][p] = 0.0;

            let r = 3 - p - q;
            let arp = a[r][p];
            let arq = a[r][q];
            a[r][p] = c * arp - s * arq;
            a[p][r] = a[r][p];
            a[r][q] = s * arp + c * arq;
            a[q][r] = a[r][q];

            for row in &mut v {
                let vrp = row[p];
                let vrq = row[q];
                row[p] = c * vrp - s * vrq;
                row[q] = s * vrp + c * vrq;
            }
        }
    }
    ([a[0][0], a[1][1], a[2][2]], v)
}

fn solve_hermite_qef_svd(
    pts: &[[f64; 3]],
    norms: &[[f64; 3]],
    mass: [f64; 3],
) -> ([f64; 3], f64, Option<[f32; 3]>) {
    let mut a = [[0.0_f64; 3]; 3];
    let mut rhs = [0.0_f64; 3];
    let mut n_sum = [0.0_f64; 3];

    for (p, n) in pts.iter().zip(norms.iter()) {
        let dx = p[0] - mass[0];
        let dy = p[1] - mass[1];
        let dz = p[2] - mass[2];
        let dot = n[0] * dx + n[1] * dy + n[2] * dz;
        for row in 0..3 {
            rhs[row] += n[row] * dot;
            n_sum[row] += n[row];
            for col in 0..3 {
                a[row][col] += n[row] * n[col];
            }
        }
    }

    let (evals, evecs) = jacobi_svd_3x3(a);
    let d_max = evals[0].abs().max(evals[1].abs()).max(evals[2].abs());
    let tau = (0.10 * d_max).max(1e-4);

    let mut delta = [0.0_f64; 3];
    for col in 0..3 {
        if evals[col] > tau {
            let proj = evecs[0][col] * rhs[0] + evecs[1][col] * rhs[1] + evecs[2][col] * rhs[2];
            let coeff = proj / evals[col];
            delta[0] += evecs[0][col] * coeff;
            delta[1] += evecs[1][col] * coeff;
            delta[2] += evecs[2][col] * coeff;
        }
    }

    let delta_len = (delta[0] * delta[0] + delta[1] * delta[1] + delta[2] * delta[2]).sqrt();
    let solved = [
        (mass[0] + delta[0]).clamp(0.02, 0.98),
        (mass[1] + delta[1]).clamp(0.02, 0.98),
        (mass[2] + delta[2]).clamp(0.02, 0.98),
    ];

    let n_len = (n_sum[0] * n_sum[0] + n_sum[1] * n_sum[1] + n_sum[2] * n_sum[2]).sqrt();
    let q_norm = if n_len > 1e-6 {
        let inv = 1.0 / n_len;
        Some([
            (n_sum[0] * inv) as f32,
            (n_sum[1] * inv) as f32,
            (n_sum[2] * inv) as f32,
        ])
    } else {
        None
    };

    (solved, delta_len, q_norm)
}
