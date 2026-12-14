FROM node:22-slim AS hub-builder
WORKDIR /app
COPY package.json package-lock.json tsconfig.base.json ./
COPY packages ./packages
COPY apps/hub ./apps/hub
COPY apps/editor/package.json ./apps/editor/package.json
RUN npm ci --no-audit --no-fund && npm run build:hub

FROM rust:1.92-bookworm AS rust-builder
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build --release --bin med-vault-server

FROM debian:bookworm-slim AS runtime
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl && rm -rf /var/lib/apt/lists/*
COPY --from=rust-builder /app/target/release/med-vault-server /usr/local/bin/med-vault-server
COPY --from=hub-builder /app/apps/hub/dist /srv/med-hub
VOLUME ["/data"]
ENV MED_VAULT_DATA_DIR=/data
ENV MED_VAULT_BIND=0.0.0.0:8080
ENV MED_VAULT_HUB_DIR=/srv/med-hub
EXPOSE 8080
HEALTHCHECK --interval=15s --timeout=3s --start-period=5s --retries=3 CMD curl -fsS http://127.0.0.1:8080/healthz || exit 1
ENTRYPOINT ["med-vault-server"]
