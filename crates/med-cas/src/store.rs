use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use serde::{Deserialize, Serialize};

use crate::error::{CasError, CasResult};
use crate::hash::{CasHash, hash_blob};

const FRAME_MAGIC: &[u8; 4] = b"MCAS";
const FRAME_VERSION: u8 = 1;
const CODEC_GZIP: u8 = 1;
const HEADER_LEN: usize = 16;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Storage tier for a content-addressed blob.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CasTier {
    Hot,
    Worm,
}

/// Summary statistics for a `CasStore` on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CasStats {
    pub hot_blobs: usize,
    pub worm_blobs: usize,
    pub hot_bytes: u64,
    pub worm_bytes: u64,
}

/// Result of a hot-tier garbage collection pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct GcReport {
    pub removed_blobs: usize,
    pub reclaimed_bytes: u64,
    pub kept_hot_blobs: usize,
}

/// Result of a full integrity scrub across both WORM and hot tiers.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ScrubReport {
    pub verified_worm: usize,
    pub verified_hot: usize,
    pub corrupted: Vec<String>,
}

/// Sharded BLAKE3 filesystem content store with separate hot and WORM tiers.
#[derive(Debug, Clone)]
pub struct CasStore {
    root: PathBuf,
}

impl CasStore {
    /// Opens or initializes a CAS store directory and sweeps leftover staging files.
    pub fn open(root: impl AsRef<Path>) -> CasResult<Self> {
        let root_path = root.as_ref().to_path_buf();
        let store = Self { root: root_path };
        fs::create_dir_all(store.staging_dir())?;
        fs::create_dir_all(store.hot_dir())?;
        fs::create_dir_all(store.worm_dir())?;
        store.sweep_staging()?;
        Ok(store)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Stores an uncompressed payload under `tag`, returning its BLAKE3 `CasHash`.
    pub fn put(&self, tag: u8, payload: &[u8]) -> CasResult<CasHash> {
        let hash = hash_blob(tag, payload);
        if self.contains(&hash) {
            return Ok(hash);
        }
        let frame = encode_frame(tag, payload)?;
        self.write_frame_to_tier(&hash, &frame, CasTier::Hot)?;
        Ok(hash)
    }

    /// Reads, decompresses, tag-checks, and BLAKE3-verifies a stored blob.
    pub fn get(&self, hash: &CasHash, expected_tag: u8) -> CasResult<Vec<u8>> {
        let path = self
            .locate_blob(hash)
            .ok_or_else(|| CasError::NotFound(hash.to_hex()))?;
        let frame = fs::read(&path)?;
        let (tag, payload) = decode_and_verify_frame(hash, &frame)?;
        if tag != expected_tag {
            return Err(CasError::TagMismatch {
                hash: hash.to_hex(),
                expected: expected_tag,
                actual: tag,
            });
        }
        Ok(payload)
    }

    /// Reads and verifies an encoded CAS frame for wire transfer without recompressing.
    pub fn get_raw_frame(&self, hash: &CasHash) -> CasResult<Vec<u8>> {
        let path = self
            .locate_blob(hash)
            .ok_or_else(|| CasError::NotFound(hash.to_hex()))?;
        let frame = fs::read(&path)?;
        let _ = decode_and_verify_frame(hash, &frame)?;
        Ok(frame)
    }

    /// Verifies and stores a raw CAS frame received from a remote peer into the hot tier.
    pub fn put_raw_frame(&self, expected_hash: &CasHash, frame: &[u8]) -> CasResult<()> {
        let _ = decode_and_verify_frame(expected_hash, frame)?;
        if self.contains(expected_hash) {
            return Ok(());
        }
        self.write_frame_to_tier(expected_hash, frame, CasTier::Hot)
    }

    /// Returns the tier storing `hash`, preferring WORM if present.
    pub fn tier(&self, hash: &CasHash) -> Option<CasTier> {
        if self.blob_path(hash, CasTier::Worm).exists() {
            Some(CasTier::Worm)
        } else if self.blob_path(hash, CasTier::Hot).exists() {
            Some(CasTier::Hot)
        } else {
            None
        }
    }

    /// Returns `true` if `hash` exists in either WORM or hot tier.
    pub fn contains(&self, hash: &CasHash) -> bool {
        self.tier(hash).is_some()
    }

    /// Verifies `hash` and promotes it into the read-only WORM tier.
    pub fn promote_to_worm(&self, hash: &CasHash) -> CasResult<()> {
        let worm_path = self.blob_path(hash, CasTier::Worm);
        if worm_path.exists() {
            let frame = fs::read(&worm_path)?;
            let _ = decode_and_verify_frame(hash, &frame)?;
            return Ok(());
        }
        let hot_path = self.blob_path(hash, CasTier::Hot);
        if !hot_path.exists() {
            return Err(CasError::NotFound(hash.to_hex()));
        }
        let frame = fs::read(&hot_path)?;
        let _ = decode_and_verify_frame(hash, &frame)?;
        self.write_frame_to_tier(hash, &frame, CasTier::Worm)?;
        match fs::remove_file(&hot_path) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(CasError::Io(err)),
        }
        Ok(())
    }

    /// Reclaims unreferenced blobs strictly from the hot tier; WORM blobs are never deleted.
    pub fn gc_hot(&self, live: &HashSet<CasHash>) -> CasResult<GcReport> {
        let mut report = GcReport::default();
        let files = collect_blob_files(&self.hot_dir())?;
        for path in files {
            let meta = fs::metadata(&path)?;
            let Some(hash) = parse_hash_from_path(&path) else {
                continue;
            };
            if live.contains(&hash) {
                report.kept_hot_blobs += 1;
            } else {
                fs::remove_file(&path)?;
                report.removed_blobs += 1;
                report.reclaimed_bytes += meta.len();
            }
        }
        Ok(report)
    }

    /// Verifies every blob in both WORM and hot tiers against its BLAKE3 hash.
    pub fn scrub(&self) -> CasResult<ScrubReport> {
        let mut report = ScrubReport::default();
        for path in collect_blob_files(&self.worm_dir())? {
            verify_blob_file(&path, true, &mut report);
        }
        for path in collect_blob_files(&self.hot_dir())? {
            verify_blob_file(&path, false, &mut report);
        }
        Ok(report)
    }

    /// Computes blob counts and byte sizes across hot and WORM tiers.
    pub fn stats(&self) -> CasResult<CasStats> {
        let mut stats = CasStats::default();
        for path in collect_blob_files(&self.hot_dir())? {
            stats.hot_blobs += 1;
            stats.hot_bytes += fs::metadata(&path)?.len();
        }
        for path in collect_blob_files(&self.worm_dir())? {
            stats.worm_blobs += 1;
            stats.worm_bytes += fs::metadata(&path)?.len();
        }
        Ok(stats)
    }

    fn staging_dir(&self) -> PathBuf {
        self.root.join("staging")
    }

    fn hot_dir(&self) -> PathBuf {
        self.root.join("blobs/hot")
    }

    fn worm_dir(&self) -> PathBuf {
        self.root.join("blobs/worm")
    }

    fn blob_path(&self, hash: &CasHash, tier: CasTier) -> PathBuf {
        let hex = hash.to_hex();
        let base = match tier {
            CasTier::Hot => self.hot_dir(),
            CasTier::Worm => self.worm_dir(),
        };
        base.join(&hex[0..2])
            .join(&hex[2..4])
            .join(format!("{hex}.blob"))
    }

    fn locate_blob(&self, hash: &CasHash) -> Option<PathBuf> {
        let worm = self.blob_path(hash, CasTier::Worm);
        if worm.exists() {
            return Some(worm);
        }
        let hot = self.blob_path(hash, CasTier::Hot);
        if hot.exists() { Some(hot) } else { None }
    }

    fn sweep_staging(&self) -> CasResult<()> {
        for entry in fs::read_dir(self.staging_dir())? {
            let entry = entry?;
            let path = entry.path();
            if path.is_file() {
                fs::remove_file(path)?;
            }
        }
        Ok(())
    }

    fn write_frame_to_tier(&self, hash: &CasHash, frame: &[u8], tier: CasTier) -> CasResult<()> {
        let target = self.blob_path(hash, tier);
        if target.exists() {
            return Ok(());
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let temp_path =
            self.staging_dir()
                .join(format!("{}_{}_{}.tmp", std::process::id(), seq, hash));
        {
            let mut f = File::create(&temp_path)?;
            f.write_all(frame)?;
            f.sync_all()?;
        }
        if tier == CasTier::Worm {
            let mut perms = fs::metadata(&temp_path)?.permissions();
            perms.set_readonly(true);
            fs::set_permissions(&temp_path, perms)?;
        }
        fs::rename(&temp_path, &target)?;
        if let Some(parent) = target.parent()
            && let Ok(dir_handle) = File::open(parent)
        {
            let _ = dir_handle.sync_all();
        }
        Ok(())
    }
}

fn encode_frame(tag: u8, payload: &[u8]) -> CasResult<Vec<u8>> {
    let mut header = [0u8; HEADER_LEN];
    header[0..4].copy_from_slice(FRAME_MAGIC);
    header[4] = FRAME_VERSION;
    header[5] = tag;
    header[6] = CODEC_GZIP;
    header[7] = 0;
    header[8..16].copy_from_slice(&(payload.len() as u64).to_le_bytes());

    let mut encoder = GzEncoder::new(
        Vec::with_capacity(HEADER_LEN + payload.len() / 2),
        Compression::fast(),
    );
    encoder.write_all(payload)?;
    let compressed = encoder.finish()?;

    let mut out = Vec::with_capacity(HEADER_LEN + compressed.len());
    out.extend_from_slice(&header);
    out.extend_from_slice(&compressed);
    Ok(out)
}

fn decode_and_verify_frame(expected_hash: &CasHash, frame: &[u8]) -> CasResult<(u8, Vec<u8>)> {
    if frame.len() < HEADER_LEN {
        return Err(CasError::InvalidFrame(format!(
            "frame truncated: {} bytes",
            frame.len()
        )));
    }
    if &frame[0..4] != FRAME_MAGIC {
        return Err(CasError::InvalidFrame("bad magic bytes".into()));
    }
    if frame[4] != FRAME_VERSION {
        return Err(CasError::InvalidFrame(format!(
            "unsupported frame version {}",
            frame[4]
        )));
    }
    let tag = frame[5];
    let codec = frame[6];
    if codec != CODEC_GZIP {
        return Err(CasError::InvalidFrame(format!("unsupported codec {codec}")));
    }
    let mut len_bytes = [0u8; 8];
    len_bytes.copy_from_slice(&frame[8..16]);
    let expected_len = u64::from_le_bytes(len_bytes) as usize;

    let mut dec = GzDecoder::new(&frame[HEADER_LEN..]);
    let mut payload = Vec::new();
    dec.read_to_end(&mut payload)
        .map_err(|e| CasError::Corrupted {
            hash: expected_hash.to_hex(),
            detail: format!("gzip decode error: {e}"),
        })?;
    if payload.len() != expected_len {
        return Err(CasError::Corrupted {
            hash: expected_hash.to_hex(),
            detail: format!(
                "length mismatch: expected {expected_len}, got {}",
                payload.len()
            ),
        });
    }
    let actual_hash = hash_blob(tag, &payload);
    if &actual_hash != expected_hash {
        return Err(CasError::Corrupted {
            hash: expected_hash.to_hex(),
            detail: format!("BLAKE3 mismatch: computed {actual_hash}"),
        });
    }
    Ok((tag, payload))
}

fn collect_blob_files(dir: &Path) -> CasResult<Vec<PathBuf>> {
    let mut out = Vec::new();
    if !dir.exists() {
        return Ok(out);
    }
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        for entry in fs::read_dir(&cur)? {
            let entry = entry?;
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().and_then(|e| e.to_str()) == Some("blob") {
                out.push(path);
            }
        }
    }
    out.sort();
    Ok(out)
}

fn parse_hash_from_path(path: &Path) -> Option<CasHash> {
    let stem = path.file_stem()?.to_str()?;
    CasHash::from_hex(stem).ok()
}

fn verify_blob_file(path: &Path, is_worm: bool, report: &mut ScrubReport) {
    let Some(hash) = parse_hash_from_path(path) else {
        report.corrupted.push(path.display().to_string());
        return;
    };
    let ok = fs::read(path)
        .map_err(CasError::Io)
        .and_then(|frame| decode_and_verify_frame(&hash, &frame))
        .is_ok();
    if ok {
        if is_worm {
            report.verified_worm += 1;
        } else {
            report.verified_hot += 1;
        }
    } else {
        report.corrupted.push(hash.to_hex());
    }
}
