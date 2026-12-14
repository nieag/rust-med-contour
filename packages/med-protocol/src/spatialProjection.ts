import type { SlicePlane, ViewState, VolumeSummary } from "./editor.ts";
import type { SpatialPresence } from "./vault.ts";

export interface StageSize {
  width: number;
  height: number;
}

export interface ProjectedMprMarker {
  plane: SlicePlane;
  normX: number;
  normY: number;
  sliceDelta: number;
  onActiveSlice: boolean;
}

export interface Projected3dBeacon {
  normX: number;
  normY: number;
  sliceOutlineNorm: Array<[number, number]>;
}

export interface ProjectedSpatialMarkers {
  mprMarkers: ProjectedMprMarker[];
  beacon3d: Projected3dBeacon | null;
}

const MPR_PLANES: SlicePlane[] = ["axial", "coronal", "sagittal"];

const QUADRANT_OFFSETS: Record<SlicePlane, [number, number]> = {
  axial: [0, 0],
  coronal: [0.5, 0],
  sagittal: [0, 0.5],
};

function clamp(value: number, min: number, max: number): number {
  return Math.min(max, Math.max(min, value));
}

export function ijkToLpsAxisAligned(
  ijk: [number, number, number],
  volume: VolumeSummary
): [number, number, number] {
  return [
    volume.origin_lps[0] + ijk[0] * volume.spacing_mm[0],
    volume.origin_lps[1] + ijk[1] * volume.spacing_mm[1],
    volume.origin_lps[2] + ijk[2] * volume.spacing_mm[2],
  ];
}

export function lpsToIjkAxisAligned(
  lps: [number, number, number],
  volume: VolumeSummary
): [number, number, number] {
  return [
    clamp(
      Math.round((lps[0] - volume.origin_lps[0]) / Math.max(volume.spacing_mm[0], 1e-6)),
      0,
      Math.max(0, volume.dims[0] - 1)
    ),
    clamp(
      Math.round((lps[1] - volume.origin_lps[1]) / Math.max(volume.spacing_mm[1], 1e-6)),
      0,
      Math.max(0, volume.dims[1] - 1)
    ),
    clamp(
      Math.round((lps[2] - volume.origin_lps[2]) / Math.max(volume.spacing_mm[2], 1e-6)),
      0,
      Math.max(0, volume.dims[2] - 1)
    ),
  ];
}

function computeAspectScaleMm(
  physW: number,
  physH: number,
  vpW: number,
  vpH: number
): [number, number] {
  const vpAspect = vpW / Math.max(vpH, 1);
  const sliceAspect = physW / Math.max(physH, 1e-6);
  if (sliceAspect > vpAspect) {
    return [1.0, vpAspect / sliceAspect];
  }
  return [sliceAspect / vpAspect, 1.0];
}

function planePhysicalSizeAndUv(
  plane: SlicePlane,
  ijk: [number, number, number],
  volume: VolumeSummary
): { physW: number; physH: number; u: number; v: number; sliceIndex: number } {
  const [nx, ny, nz] = volume.dims;
  const [sx, sy, sz] = volume.spacing_mm;
  const maxX = Math.max(1, nx - 1);
  const maxY = Math.max(1, ny - 1);
  const maxZ = Math.max(1, nz - 1);

  switch (plane) {
    case "axial":
      return {
        physW: nx * sx,
        physH: ny * sy,
        u: clamp(ijk[0] / maxX, 0, 1),
        v: clamp(ijk[1] / maxY, 0, 1),
        sliceIndex: ijk[2],
      };
    case "coronal":
      return {
        physW: nx * sx,
        physH: nz * sz,
        u: clamp(ijk[0] / maxX, 0, 1),
        v: clamp((nz - 1 - ijk[2]) / maxZ, 0, 1),
        sliceIndex: ijk[1],
      };
    case "sagittal":
      return {
        physW: ny * sy,
        physH: nz * sz,
        u: clamp(ijk[1] / maxY, 0, 1),
        v: clamp((nz - 1 - ijk[2]) / maxZ, 0, 1),
        sliceIndex: ijk[0],
      };
  }
}

export function projectLpsTo3dQuad(
  lps: [number, number, number],
  volume: VolumeSummary,
  viewState: ViewState,
  vpWidth: number,
  vpHeight: number
): [number, number] | null {
  const cx = volume.origin_lps[0] + 0.5 * (volume.dims[0] - 1) * volume.spacing_mm[0];
  const cy = volume.origin_lps[1] + 0.5 * (volume.dims[1] - 1) * volume.spacing_mm[1];
  const cz = volume.origin_lps[2] + 0.5 * (volume.dims[2] - 1) * volume.spacing_mm[2];

  const pitch = clamp(viewState.camera_pitch, -1.45, 1.45);
  const dist = Math.max(60, viewState.camera_distance);
  const yaw = viewState.camera_yaw;

  const ex = cx + dist * Math.cos(pitch) * Math.sin(yaw);
  const ey = cy - dist * Math.cos(pitch) * Math.cos(yaw);
  const ez = cz + dist * Math.sin(pitch);

  const fx0 = cx - ex;
  const fy0 = cy - ey;
  const fz0 = cz - ez;
  const fLen = Math.hypot(fx0, fy0, fz0);
  if (fLen < 1e-6) return null;
  const fx = fx0 / fLen;
  const fy = fy0 / fLen;
  const fz = fz0 / fLen;

  const sx0 = fy * 1 - fz * 0;
  const sy0 = fz * 0 - fx * 1;
  const sz0 = fx * 0 - fy * 0;
  const sLen = Math.hypot(sx0, sy0, sz0);
  if (sLen < 1e-6) return null;
  const sx = sx0 / sLen;
  const sy = sy0 / sLen;
  const sz = sz0 / sLen;

  const ux = sy * fz - sz * fy;
  const uy = sz * fx - sx * fz;
  const uz = sx * fy - sy * fx;

  const dx = lps[0] - ex;
  const dy = lps[1] - ey;
  const dz = lps[2] - ez;

  const viewX = dx * sx + dy * sy + dz * sz;
  const viewY = dx * ux + dy * uy + dz * uz;
  const depth = dx * fx + dy * fy + dz * fz;
  if (depth <= 2.0) return null;

  const fovRad = (40 * Math.PI) / 180;
  const t = 1 / Math.tan(fovRad * 0.5);
  const aspect = Math.max(vpWidth, 1) / Math.max(vpHeight, 1);

  const ndcX = (viewX * t) / (aspect * depth);
  const ndcY = (viewY * t) / depth;

  const qx = ndcX * 0.5 + 0.5;
  const qy = 0.5 - ndcY * 0.5;
  if (qx < -0.05 || qx > 1.05 || qy < -0.05 || qy > 1.05) {
    return null;
  }
  return [0.5 + clamp(qx, 0, 1) * 0.5, 0.5 + clamp(qy, 0, 1) * 0.5];
}

function sliceCornersLps(
  plane: SlicePlane,
  sliceIndex: number,
  volume: VolumeSummary
): Array<[number, number, number]> {
  const maxX = Math.max(0, volume.dims[0] - 1);
  const maxY = Math.max(0, volume.dims[1] - 1);
  const maxZ = Math.max(0, volume.dims[2] - 1);

  switch (plane) {
    case "axial": {
      const k = clamp(sliceIndex, 0, maxZ);
      return [
        ijkToLpsAxisAligned([0, 0, k], volume),
        ijkToLpsAxisAligned([maxX, 0, k], volume),
        ijkToLpsAxisAligned([maxX, maxY, k], volume),
        ijkToLpsAxisAligned([0, maxY, k], volume),
      ];
    }
    case "coronal": {
      const j = clamp(sliceIndex, 0, maxY);
      return [
        ijkToLpsAxisAligned([0, j, 0], volume),
        ijkToLpsAxisAligned([maxX, j, 0], volume),
        ijkToLpsAxisAligned([maxX, j, maxZ], volume),
        ijkToLpsAxisAligned([0, j, maxZ], volume),
      ];
    }
    case "sagittal": {
      const i = clamp(sliceIndex, 0, maxX);
      return [
        ijkToLpsAxisAligned([i, 0, 0], volume),
        ijkToLpsAxisAligned([i, maxY, 0], volume),
        ijkToLpsAxisAligned([i, maxY, maxZ], volume),
        ijkToLpsAxisAligned([i, 0, maxZ], volume),
      ];
    }
  }
}

export function projectPeerToQuad(
  spatial: SpatialPresence,
  volume: VolumeSummary,
  viewState: ViewState,
  stage: StageSize
): ProjectedSpatialMarkers {
  const vpW = Math.max(1, stage.width * 0.5);
  const vpH = Math.max(1, stage.height * 0.5);

  const peerIjk = lpsToIjkAxisAligned(spatial.lps, volume);
  const localSlices: Record<SlicePlane, number> = {
    axial: viewState.crosshair_ijk[2],
    coronal: viewState.crosshair_ijk[1],
    sagittal: viewState.crosshair_ijk[0],
  };

  const mprMarkers: ProjectedMprMarker[] = MPR_PLANES.map((plane) => {
    const info = planePhysicalSizeAndUv(plane, peerIjk, volume);
    const [scaleX, scaleY] = computeAspectScaleMm(info.physW, info.physH, vpW, vpH);
    const qx = 0.5 + (info.u - 0.5) * scaleX;
    const qy = 0.5 + (info.v - 0.5) * scaleY;
    const [offX, offY] = QUADRANT_OFFSETS[plane];
    const sliceDelta = info.sliceIndex - localSlices[plane];
    return {
      plane,
      normX: offX + qx * 0.5,
      normY: offY + qy * 0.5,
      sliceDelta,
      onActiveSlice: sliceDelta === 0,
    };
  });

  const beaconPoint = projectLpsTo3dQuad(spatial.lps, volume, viewState, vpW, vpH);
  let beacon3d: Projected3dBeacon | null = null;
  if (beaconPoint) {
    const sliceOutlineNorm: Array<[number, number]> = [];
    if (spatial.plane !== null && spatial.slice_index !== null) {
      const corners = sliceCornersLps(spatial.plane, spatial.slice_index, volume);
      const projected = corners
        .map((c) => projectLpsTo3dQuad(c, volume, viewState, vpW, vpH))
        .filter((p): p is [number, number] => p !== null);
      if (projected.length === 4) {
        sliceOutlineNorm.push(...projected);
      }
    }
    beacon3d = {
      normX: beaconPoint[0],
      normY: beaconPoint[1],
      sliceOutlineNorm,
    };
  }

  return { mprMarkers, beacon3d };
}
