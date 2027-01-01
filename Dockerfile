# Stage 1: Build WASM from Rust
FROM rust:1.94-bookworm AS wasm-build

RUN curl https://rustwasm.github.io/wasm-pack/installer/init.sh -sSf | sh

WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY skyjo-core/ skyjo-core/
COPY skyjo-wasm/ skyjo-wasm/
# Stub skyjo-server to satisfy workspace
COPY skyjo-server/Cargo.toml skyjo-server/Cargo.toml
RUN mkdir -p skyjo-server/src && echo "fn main() {}" > skyjo-server/src/main.rs
# Stub skyjo-calibrate to satisfy workspace
COPY skyjo-calibrate/Cargo.toml skyjo-calibrate/Cargo.toml
RUN mkdir -p skyjo-calibrate/src && echo "" > skyjo-calibrate/src/lib.rs && echo "fn main() {}" > skyjo-calibrate/src/main.rs

RUN cd skyjo-wasm && wasm-pack build --release --target web --out-dir ../frontend/pkg

# Stage 2: Build frontend
FROM node:22-alpine AS frontend-build

ENV PNPM_HOME="/pnpm"
ENV PATH="$PNPM_HOME:$PATH"
RUN corepack enable && corepack install -g pnpm@12.28.0

WORKDIR /app
COPY frontend/package.json frontend/pnpm-lock.yaml frontend/pnpm-workspace.yaml ./
COPY frontend/vendor/ vendor/
RUN pnpm install --frozen-lockfile

COPY frontend/ .
COPY --from=wasm-build /app/frontend/pkg/ pkg/
# 1 turns shared accounts on; anything else keeps them disabled (see README).
ARG VITE_ACCOUNTS=""
ENV VITE_ACCOUNTS=$VITE_ACCOUNTS
RUN pnpm build

# Stage 3: Build server binary
FROM rust:1.94-bookworm AS server-build

WORKDIR /app
COPY Cargo.toml Cargo.lock ./
COPY skyjo-core/ skyjo-core/
COPY skyjo-server/ skyjo-server/
COPY skyjo-calibrate/ skyjo-calibrate/
COPY migrations/ migrations/
# Stub skyjo-wasm to satisfy workspace
COPY skyjo-wasm/Cargo.toml skyjo-wasm/Cargo.toml
RUN mkdir -p skyjo-wasm/src && echo "" > skyjo-wasm/src/lib.rs

RUN cargo build --release --package skyjo-server --package skyjo-calibrate

# Stage 4: Final image — Rust server serves static files + WebSocket
FROM debian:bookworm-slim

RUN apt-get update && apt-get install -y ca-certificates curl && rm -rf /var/lib/apt/lists/*

COPY --from=server-build /app/target/release/skyjo-server /usr/local/bin/
COPY --from=server-build /app/target/release/game-admin /usr/local/bin/
COPY --from=server-build /app/target/release/skyjo-calibrate /usr/local/bin/
COPY calibration/ /usr/share/skyjo/calibration/
COPY --from=frontend-build /app/dist/ /var/www/static/

EXPOSE 8080

# Nothing is written here any more. It can hold the model file of earlier versions.
VOLUME ["/var/lib/skyjo"]

HEALTHCHECK --interval=30s --timeout=3s --start-period=5s --retries=3 \
    CMD curl --fail --silent --show-error --max-time 2 http://localhost:8080/api/health || exit 1

CMD ["skyjo-server", "--static-dir", "/var/www/static", "--port", "8080"]
