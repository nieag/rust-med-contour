use std::collections::HashSet;
use std::fs;
use std::path::Path;

use med_cas::{CasError, CasStore, CasTier, hash_blob};
use proptest::prelude::*;
use tempfile::TempDir;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn find_first_blob(dir: &Path) -> Option<std::path::PathBuf> {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let Ok(entries) = fs::read_dir(&cur) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().and_then(|s| s.to_str()) == Some("blob") {
                return Some(path);
            }
        }
    }
    None
}

#[test]
fn put_get_dedup_and_tag_check() -> TestResult {
    let dir = TempDir::new()?;
    let store = CasStore::open(dir.path())?;

    let data = b"medical-imaging-slice-data";
    let h1 = store.put(1, data)?;
    let h2 = store.put(1, data)?;
    assert_eq!(h1, h2);
    assert_eq!(store.tier(&h1), Some(CasTier::Hot));
    assert_eq!(store.get(&h1, 1)?, data);

    let err = store.get(&h1, 2).err();
    assert!(matches!(err, Some(CasError::TagMismatch { .. })));

    let stats = store.stats()?;
    assert_eq!(stats.hot_blobs, 1);
    assert_eq!(stats.worm_blobs, 0);
    Ok(())
}

#[test]
fn promote_to_worm_survives_gc_and_is_readonly() -> TestResult {
    let dir = TempDir::new()?;
    let store = CasStore::open(dir.path())?;

    let h_worm = store.put(1, b"locked-volume-chunk")?;
    let h_keep = store.put(2, b"draft-live-roi")?;
    let h_dead = store.put(2, b"draft-abandoned-roi")?;

    store.promote_to_worm(&h_worm)?;
    assert_eq!(store.tier(&h_worm), Some(CasTier::Worm));

    let worm_blob = find_first_blob(&dir.path().join("blobs").join("worm"))
        .ok_or("expected blob in worm tier")?;
    assert!(fs::metadata(&worm_blob)?.permissions().readonly());

    let mut live = HashSet::new();
    live.insert(h_keep);
    let gc = store.gc_hot(&live)?;
    assert_eq!(gc.removed_blobs, 1);
    assert_eq!(gc.kept_hot_blobs, 1);

    assert!(store.contains(&h_worm));
    assert!(store.contains(&h_keep));
    assert!(!store.contains(&h_dead));
    assert_eq!(store.get(&h_worm, 1)?, b"locked-volume-chunk");
    Ok(())
}

#[test]
fn corruption_detected_on_get_and_scrub() -> TestResult {
    let dir = TempDir::new()?;
    let store = CasStore::open(dir.path())?;

    let hash = store.put(3, b"important-mask-payload-0123456789")?;
    let blob_path = find_first_blob(dir.path()).ok_or("missing blob file")?;
    let mut raw = fs::read(&blob_path)?;
    let last = raw.len() - 1;
    raw[last] ^= 0x01;
    fs::write(&blob_path, &raw)?;

    let get_err = store.get(&hash, 3).err();
    assert!(matches!(get_err, Some(CasError::Corrupted { .. })));

    let scrub = store.scrub()?;
    assert_eq!(scrub.corrupted, vec![hash.to_hex()]);
    Ok(())
}

#[test]
fn raw_frame_transfer_verifies_hash() -> TestResult {
    let src_dir = TempDir::new()?;
    let dst_dir = TempDir::new()?;
    let src = CasStore::open(src_dir.path())?;
    let dst = CasStore::open(dst_dir.path())?;

    let payload = b"contour-polygon-vertices";
    let h = src.put(4, payload)?;
    let frame = src.get_raw_frame(&h)?;
    dst.put_raw_frame(&h, &frame)?;
    assert_eq!(dst.get(&h, 4)?, payload);

    let wrong_hash = hash_blob(4, b"other");
    let err = dst.put_raw_frame(&wrong_hash, &frame).err();
    assert!(matches!(err, Some(CasError::Corrupted { .. })));
    Ok(())
}

proptest! {
    #[test]
    fn proptest_cas_roundtrip_and_hash_determinism(
        tag in 0u8..=255u8,
        payload in proptest::collection::vec(any::<u8>(), 0..4096),
    ) {
        let dir = TempDir::new();
        prop_assert!(dir.is_ok());
        if let Ok(dir) = dir {
            let store = CasStore::open(dir.path());
            prop_assert!(store.is_ok());
            if let Ok(store) = store {
                let expected = hash_blob(tag, &payload);
                let h = store.put(tag, &payload);
                prop_assert!(h.is_ok());
                if let Ok(h) = h {
                    prop_assert_eq!(h, expected);
                    let got = store.get(&h, tag);
                    prop_assert!(got.is_ok());
                    if let Ok(got) = got {
                        prop_assert_eq!(got, payload);
                    }
                }
            }
        }
    }
}
