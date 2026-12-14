#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

DATA_DIR="${MED_VAULT_DATA_DIR:-$ROOT/.med-vault-server}"
BIND="${MED_VAULT_BIND:-127.0.0.1:8080}"
HUB_DIR="${MED_VAULT_HUB_DIR:-$ROOT/apps/hub/dist}"

echo "==> Building Data Vault Hub (apps/hub)..."
npm run build:hub

echo "==> Building med-vault-server (release)..."
cargo build --release --bin med-vault-server

echo "==> Starting med-vault-server on http://$BIND (data_dir=$DATA_DIR, hub_dir=$HUB_DIR)..."
exec "$ROOT/target/release/med-vault-server" \
  --data-dir "$DATA_DIR" \
  --bind "$BIND" \
  --hub-dir "$HUB_DIR"
