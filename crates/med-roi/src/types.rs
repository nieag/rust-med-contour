use serde::{Deserialize, Serialize};

/// Unique identifier for an ROI within a `RoiSet`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct RoiId(pub u32);

/// Standard radiotherapy ROI semantic classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RtRoiType {
    Gtv,
    Ctv,
    Ptv,
    Oar,
    External,
    Other,
}

impl RtRoiType {
    /// DICOM RTROIInterpretedType string representation.
    pub fn as_dicom_str(self) -> &'static str {
        match self {
            Self::Gtv => "GTV",
            Self::Ctv => "CTV",
            Self::Ptv => "PTV",
            Self::Oar => "ORGAN",
            Self::External => "EXTERNAL",
            Self::Other => "CONTROL",
        }
    }

    /// Parses from DICOM RTROIInterpretedType string.
    pub fn from_dicom_str(s: &str) -> Self {
        match s.trim().to_ascii_uppercase().as_str() {
            "GTV" => Self::Gtv,
            "CTV" => Self::Ctv,
            "PTV" => Self::Ptv,
            "ORGAN" | "OAR" | "AVOIDANCE" => Self::Oar,
            "EXTERNAL" => Self::External,
            _ => Self::Other,
        }
    }
}

/// Authoritative or derived backend representation kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepresentationKind {
    Voxel,
    Contour,
    Mesh,
}

impl RepresentationKind {
    /// Short uppercase badge label.
    pub fn badge(self) -> &'static str {
        match self {
            Self::Voxel => "VOXEL",
            Self::Contour => "CONTOUR",
            Self::Mesh => "MESH",
        }
    }
}

/// Display and clinical metadata for an ROI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoiMetadata {
    pub name: String,
    pub color: [u8; 4],
    pub rt_type: RtRoiType,
    pub visible: bool,
    pub opacity: f32,
    #[serde(default)]
    pub detail_mm: Option<f64>,
}

impl RoiMetadata {
    pub fn new(name: impl Into<String>, color: [u8; 4], rt_type: RtRoiType) -> Self {
        Self {
            name: name.into(),
            color,
            rt_type,
            visible: true,
            opacity: 0.40,
            detail_mm: None,
        }
    }

    /// Returns the clamped per-ROI sparse SDF voxel spacing in mm (default 0.75 mm).
    pub fn effective_detail_mm(&self) -> f64 {
        self.detail_mm.unwrap_or(0.75).clamp(0.25, 3.0)
    }
}

/// Set-theoretic boolean operation between two ROIs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BooleanOp {
    Union,
    Intersect,
    Subtract,
}

/// Audit record of a lazy or explicit representation conversion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversionEvent {
    pub from: RepresentationKind,
    pub to: RepresentationKind,
    pub generation: u64,
}

/// Freshness state of all three backends for an ROI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheStatus {
    pub authoritative: RepresentationKind,
    pub generation: u64,
    pub voxel_fresh: bool,
    pub contour_fresh: bool,
    pub mesh_fresh: bool,
}

/// Quantitative geometry metrics for an ROI.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RoiMetrics {
    pub volume_cc: f64,
    pub voxel_count: usize,
    pub slice_count: usize,
    pub contour_vertices: usize,
    pub triangle_count: usize,
    pub surface_area_cm2: f64,
}
