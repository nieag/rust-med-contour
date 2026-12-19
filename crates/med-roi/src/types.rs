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

/// Authoritative geometry representation kind for an ROI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoiKind {
    Sdf,
    MeshNative,
}

impl RoiKind {
    /// Short uppercase badge label.
    pub fn badge(self) -> &'static str {
        match self {
            Self::Sdf => "SDF",
            Self::MeshNative => "MESH",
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
}

impl RoiMetadata {
    pub fn new(name: impl Into<String>, color: [u8; 4], rt_type: RtRoiType) -> Self {
        Self {
            name: name.into(),
            color,
            rt_type,
            visible: true,
            opacity: 0.40,
        }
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

/// Quantitative geometry metrics for an ROI.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct RoiMetrics {
    pub volume_cc: f64,
    pub surface_area_cm2: f64,
    pub triangle_count: usize,
    pub narrow_band_bricks: usize,
    pub solid_inside_bricks: usize,
}
