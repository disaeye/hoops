# Multi-stage Dockerfile for building and running hoops-server from source.
FROM rust:1.99-slim-bookworm AS builder

WORKDIR /src
RUN apt-get update && apt-get install -y --no-install-recommends pkg-config ca-certificates && rm -rf /var/lib/apt/lists/*

COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY crates ./crates
COPY configs ./configs

RUN cargo build --release -p hoops-server

FROM debian:bookworm-slim AS runtime

RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*

WORKDIR /app
COPY --from=builder /src/target/release/hoops-server /usr/local/bin/hoops-server
COPY configs /app/configs
COPY viewer /app/viewer

RUN mkdir -p /data
ENV PORT=31110
ENV RUST_LOG=hoops_server=info,tower_http=info
EXPOSE 31110

CMD ["sh", "-c", "exec hoops-server --bind 0.0.0.0:${PORT:-31110} --configs-dir /app/configs --viewer-dir /app/viewer --data-dir ${DATA_DIR:-/data} --jwt-secret \"${HOOPS_JWT_SECRET:-hoops-railway-default-change-me}\" --allow-demo-auth"]
