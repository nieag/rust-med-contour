#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

DATA_DIR="${MED_VAULT_DATA_DIR:-$ROOT/.med-vault-server}"
BIND="${MED_VAULT_BIND:-127.0.0.1:8080}"

echo "==> Building med-vault-server (release)..."
cargo build --release --bin med-vault-server

echo "==> Starting med-vault-server on $BIND (data_dir=$DATA_DIR)..."
exec "$ROOT/target/release/med-vault-server" \
  --data-dir "$DATA_DIR" \
  --bind "$BIND"
