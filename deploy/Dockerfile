# syntax=docker/dockerfile:1
# Build from the repository root: docker build -f deploy/Dockerfile .
FROM rust:1.92-alpine AS builder
RUN apk add --no-cache musl-dev
WORKDIR /src

# The root manifest lists every workspace member, so copy their manifests too.
# Keep the same dependency graph as local builds and CI.
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/usr/local/cargo/git \
    cargo build --release -p lanvox-server --locked

FROM alpine:3.23
RUN apk add --no-cache ca-certificates tzdata
COPY --from=builder /src/target/release/lanvox-server /usr/local/bin/lanvox-server
ENV LANVOX_BIND_ADDR=0.0.0.0:19443 \
    LANVOX_DATA_DIR=/var/lib/lanvox
EXPOSE 19443/tcp
EXPOSE 5001/udp
VOLUME ["/var/lib/lanvox"]
# The built-in probe performs an HTTP GET /healthz and maps wildcard binds to loopback.
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD ["/usr/local/bin/lanvox-server", "healthcheck"]
ENTRYPOINT ["/usr/local/bin/lanvox-server"]
CMD ["serve"]
