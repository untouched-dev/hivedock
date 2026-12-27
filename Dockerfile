# Stage 1: Build React/Vite WebUI
FROM node:24-alpine AS frontend-builder
WORKDIR /app/frontend
COPY frontend/package*.json ./
RUN npm ci
COPY frontend/ ./
RUN npm run build

# Stage 2: Build Rust server binary
FROM rust:1-bookworm AS rust-builder
WORKDIR /app
RUN apt-get update && apt-get install -y --no-install-recommends \
    pkg-config libssl-dev \
    && rm -rf /var/lib/apt/lists/*
COPY src-tauri/ ./src-tauri/
RUN cargo build --release --manifest-path src-tauri/mcp-launcher/Cargo.toml \
    && cargo build --release --manifest-path src-tauri/Cargo.toml --bin mcp-relay \
    && cargo build --release --manifest-path src-tauri/Cargo.toml --bin hivedock

# Stage 3: Minimal runtime image
FROM debian:bookworm-slim
WORKDIR /app
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates curl git libssl3 \
    && rm -rf /var/lib/apt/lists/*

COPY --from=rust-builder /app/src-tauri/target/release/hivedock /usr/local/bin/hivedock
COPY --from=rust-builder /app/src-tauri/target/release/mcp-relay /usr/local/bin/mcp-relay
COPY --from=rust-builder /app/src-tauri/mcp-launcher/target/release/mcp-launcher /usr/local/bin/mcp-launcher
RUN chmod 0755 /usr/local/bin/hivedock /usr/local/bin/mcp-relay /usr/local/bin/mcp-launcher
COPY --from=frontend-builder /app/frontend/dist /app/frontend/dist

ENV HIVEDOCK_HOST=0.0.0.0 \
    HIVEDOCK_PORT=8080 \
    HIVEDOCK_DIST=/app/frontend/dist \
    HOME=/data

RUN mkdir -p /data/.config/agent-manager
VOLUME ["/data"]

EXPOSE 8080 9420

HEALTHCHECK --interval=20s --timeout=5s --start-period=15s --retries=3 \
  CMD curl -fsS http://127.0.0.1:8080/api/health || exit 1

ENTRYPOINT ["/usr/local/bin/hivedock"]
