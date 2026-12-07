# syntax=docker/dockerfile:1
FROM rust:1.85-alpine AS builder
RUN apk add --no-cache musl-dev
WORKDIR /src

COPY Cargo.toml ./
COPY crates ./crates

RUN cargo build --release -p lanvox-server --locked || cargo build --release -p lanvox-server

FROM alpine:3.21
RUN apk add --no-cache ca-certificates tzdata
COPY --from=builder /src/target/release/lanvox-server /usr/local/bin/lanvox-server
VOLUME ["/var/lib/lanvox"]
ENTRYPOINT ["/usr/local/bin/lanvox-server"]
CMD ["serve"]
