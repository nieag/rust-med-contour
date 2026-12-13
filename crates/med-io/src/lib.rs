//! Medical imaging I/O: synthetic CT phantoms, NIfTI-1 (`.nii`/`.nii.gz`),
//! and DICOM CT/MR + RTSTRUCT reader/writer.
//!
//! Layer 2: depends strictly on `med-core` and `med-roi`.

mod dicom_io;
mod nifti_io;
mod phantom;

#[cfg(not(target_arch = "wasm32"))]
pub use dicom_io::read_dicom_ct_dir;
pub use dicom_io::{
    read_dicom_ct_slices_bytes, read_rtstruct_bytes, write_dicom_ct_series_bytes,
    write_rtstruct_bytes,
};
pub use nifti_io::{
    read_nifti_bytes, read_nifti_mask_bytes, write_nifti_gz_bytes, write_nifti_mask_gz_bytes,
};
#[cfg(not(target_arch = "wasm32"))]
pub use nifti_io::{read_nifti_file, write_nifti_file};
pub use phantom::{PhantomKind, generate_phantom};
