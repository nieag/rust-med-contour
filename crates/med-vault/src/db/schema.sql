PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS cases (
    case_id         TEXT PRIMARY KEY,
    external_ref    TEXT,
    modality        TEXT NOT NULL,
    description     TEXT NOT NULL,
    created_at      INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS commits (
    commit_id       TEXT PRIMARY KEY,
    case_id         TEXT NOT NULL REFERENCES cases(case_id),
    volume_id       TEXT NOT NULL,
    roi_set_id      TEXT NOT NULL,
    edit_log_id     TEXT,
    author          TEXT NOT NULL,
    message         TEXT NOT NULL,
    tool_version    TEXT NOT NULL,
    created_at      INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_commits_case_time ON commits(case_id, created_at);

CREATE TABLE IF NOT EXISTS commit_parents (
    commit_id       TEXT NOT NULL REFERENCES commits(commit_id),
    parent_id       TEXT NOT NULL REFERENCES commits(commit_id),
    ord             INTEGER NOT NULL,
    PRIMARY KEY (commit_id, parent_id)
);

CREATE INDEX IF NOT EXISTS idx_commit_parents_parent ON commit_parents(parent_id);

CREATE TABLE IF NOT EXISTS commit_rois (
    commit_id           TEXT NOT NULL REFERENCES commits(commit_id),
    roi_id              INTEGER NOT NULL,
    name                TEXT NOT NULL,
    rt_type             TEXT NOT NULL,
    authoritative_kind  TEXT NOT NULL,
    authoritative_blob  TEXT NOT NULL,
    volume_cc           REAL NOT NULL,
    voxel_count         INTEGER NOT NULL,
    PRIMARY KEY (commit_id, roi_id)
);

CREATE INDEX IF NOT EXISTS idx_commit_rois_type_name ON commit_rois(rt_type, name);

CREATE TABLE IF NOT EXISTS branches (
    case_id         TEXT NOT NULL REFERENCES cases(case_id),
    name            TEXT NOT NULL,
    head_commit_id  TEXT NOT NULL REFERENCES commits(commit_id),
    updated_at      INTEGER NOT NULL,
    PRIMARY KEY (case_id, name)
);

CREATE TABLE IF NOT EXISTS locks (
    lock_id         TEXT PRIMARY KEY,
    commit_id       TEXT NOT NULL REFERENCES commits(commit_id),
    case_id         TEXT NOT NULL REFERENCES cases(case_id),
    merkle_root     TEXT NOT NULL,
    locked_by       TEXT NOT NULL,
    reason          TEXT NOT NULL,
    signature       TEXT,
    signer_pubkey   TEXT,
    locked_at       INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_locks_commit ON locks(commit_id);
CREATE INDEX IF NOT EXISTS idx_locks_case ON locks(case_id);

CREATE TABLE IF NOT EXISTS lock_rois (
    lock_id                 TEXT NOT NULL REFERENCES locks(lock_id),
    roi_id                  INTEGER NOT NULL,
    name                    TEXT NOT NULL,
    rt_type                 TEXT NOT NULL,
    authoritative_kind      TEXT NOT NULL,
    authoritative_blob      TEXT NOT NULL,
    rasterized_mask_blob    TEXT NOT NULL,
    volume_cc               REAL NOT NULL,
    voxel_count             INTEGER NOT NULL,
    PRIMARY KEY (lock_id, roi_id)
);

CREATE TABLE IF NOT EXISTS releases (
    release_id      TEXT PRIMARY KEY,
    description     TEXT NOT NULL,
    created_by      TEXT NOT NULL,
    merkle_root     TEXT NOT NULL,
    created_at      INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS release_items (
    release_id      TEXT NOT NULL REFERENCES releases(release_id),
    lock_id         TEXT NOT NULL REFERENCES locks(lock_id),
    PRIMARY KEY (release_id, lock_id)
);

CREATE TABLE IF NOT EXISTS provenance_edges (
    edge_id         INTEGER PRIMARY KEY AUTOINCREMENT,
    src_id          TEXT NOT NULL,
    dst_id          TEXT NOT NULL,
    edge_kind       TEXT NOT NULL,
    metadata_json   TEXT NOT NULL,
    created_at      INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_prov_src ON provenance_edges(src_id);
CREATE INDEX IF NOT EXISTS idx_prov_dst ON provenance_edges(dst_id);

CREATE TABLE IF NOT EXISTS audit_log (
    seq             INTEGER PRIMARY KEY AUTOINCREMENT,
    prev_hash       TEXT NOT NULL,
    entry_hash      TEXT NOT NULL UNIQUE,
    actor           TEXT NOT NULL,
    action          TEXT NOT NULL,
    target_id       TEXT NOT NULL,
    detail_json     TEXT NOT NULL,
    created_at      INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS api_tokens (
    token_id        TEXT PRIMARY KEY,
    actor           TEXT NOT NULL,
    role            TEXT NOT NULL,
    label           TEXT NOT NULL,
    token_hash      TEXT NOT NULL,
    created_at      INTEGER NOT NULL,
    revoked         INTEGER NOT NULL DEFAULT 0
);

CREATE TRIGGER IF NOT EXISTS trg_commits_no_update
BEFORE UPDATE ON commits
BEGIN
    SELECT RAISE(ABORT, 'immutable record: commits cannot be updated');
END;

CREATE TRIGGER IF NOT EXISTS trg_commits_no_delete
BEFORE DELETE ON commits
BEGIN
    SELECT RAISE(ABORT, 'immutable record: commits cannot be deleted');
END;

CREATE TRIGGER IF NOT EXISTS trg_commit_parents_no_update
BEFORE UPDATE ON commit_parents
BEGIN
    SELECT RAISE(ABORT, 'immutable record: commit_parents cannot be updated');
END;

CREATE TRIGGER IF NOT EXISTS trg_commit_parents_no_delete
BEFORE DELETE ON commit_parents
BEGIN
    SELECT RAISE(ABORT, 'immutable record: commit_parents cannot be deleted');
END;

CREATE TRIGGER IF NOT EXISTS trg_commit_rois_no_update
BEFORE UPDATE ON commit_rois
BEGIN
    SELECT RAISE(ABORT, 'immutable record: commit_rois cannot be updated');
END;

CREATE TRIGGER IF NOT EXISTS trg_commit_rois_no_delete
BEFORE DELETE ON commit_rois
BEGIN
    SELECT RAISE(ABORT, 'immutable record: commit_rois cannot be deleted');
END;

CREATE TRIGGER IF NOT EXISTS trg_locks_no_update
BEFORE UPDATE ON locks
BEGIN
    SELECT RAISE(ABORT, 'immutable record: locks cannot be updated');
END;

CREATE TRIGGER IF NOT EXISTS trg_locks_no_delete
BEFORE DELETE ON locks
BEGIN
    SELECT RAISE(ABORT, 'immutable record: locks cannot be deleted');
END;

CREATE TRIGGER IF NOT EXISTS trg_lock_rois_no_update
BEFORE UPDATE ON lock_rois
BEGIN
    SELECT RAISE(ABORT, 'immutable record: lock_rois cannot be updated');
END;

CREATE TRIGGER IF NOT EXISTS trg_lock_rois_no_delete
BEFORE DELETE ON lock_rois
BEGIN
    SELECT RAISE(ABORT, 'immutable record: lock_rois cannot be deleted');
END;

CREATE TRIGGER IF NOT EXISTS trg_releases_no_update
BEFORE UPDATE ON releases
BEGIN
    SELECT RAISE(ABORT, 'immutable record: releases cannot be updated');
END;

CREATE TRIGGER IF NOT EXISTS trg_releases_no_delete
BEFORE DELETE ON releases
BEGIN
    SELECT RAISE(ABORT, 'immutable record: releases cannot be deleted');
END;

CREATE TRIGGER IF NOT EXISTS trg_release_items_no_update
BEFORE UPDATE ON release_items
BEGIN
    SELECT RAISE(ABORT, 'immutable record: release_items cannot be updated');
END;

CREATE TRIGGER IF NOT EXISTS trg_release_items_no_delete
BEFORE DELETE ON release_items
BEGIN
    SELECT RAISE(ABORT, 'immutable record: release_items cannot be deleted');
END;

CREATE TRIGGER IF NOT EXISTS trg_provenance_no_update
BEFORE UPDATE ON provenance_edges
BEGIN
    SELECT RAISE(ABORT, 'immutable record: provenance_edges cannot be updated');
END;

CREATE TRIGGER IF NOT EXISTS trg_provenance_no_delete
BEFORE DELETE ON provenance_edges
BEGIN
    SELECT RAISE(ABORT, 'immutable record: provenance_edges cannot be deleted');
END;

CREATE TRIGGER IF NOT EXISTS trg_audit_log_no_update
BEFORE UPDATE ON audit_log
BEGIN
    SELECT RAISE(ABORT, 'immutable record: audit_log cannot be updated');
END;

CREATE TRIGGER IF NOT EXISTS trg_audit_log_no_delete
BEFORE DELETE ON audit_log
BEGIN
    SELECT RAISE(ABORT, 'immutable record: audit_log cannot be deleted');
END;
