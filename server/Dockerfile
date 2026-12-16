FROM rust:1-slim AS builder
RUN apt-get update && apt-get install -y --no-install-recommends build-essential pkg-config && rm -rf /var/lib/apt/lists/*
WORKDIR /app
COPY Cargo.toml Cargo.lock* ./
COPY src ./src
RUN cargo build --release

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/* \
    && groupadd -g 1000 vigil && useradd -u 1000 -g 1000 -M -s /usr/sbin/nologin vigil \
    && mkdir -p /data && chown 1000:1000 /data
WORKDIR /app
COPY --from=builder /app/target/release/vigil-share /usr/local/bin/vigil-share
USER 1000:1000
ENV VIGIL_BIND=0.0.0.0:8787
ENV VIGIL_DATA_DIR=/data
VOLUME ["/data"]
EXPOSE 8787
CMD ["vigil-share"]
