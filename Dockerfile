# syntax=docker/dockerfile:1

FROM rust:1.100-alpine3.24 AS chef

# hadolint ignore=DL3018
RUN apk add --no-cache musl-dev \
    && cargo install cargo-chef --version 0.1.78 --locked

FROM chef AS planner

WORKDIR /grpctestify-src

COPY . .

RUN cargo chef prepare --bin grpctestify --recipe-path recipe.json

FROM chef AS builder

WORKDIR /grpctestify-src

COPY --from=planner /grpctestify-src/recipe.json recipe.json

RUN cargo chef cook --release --bin grpctestify --locked --recipe-path recipe.json

COPY . .

# hadolint ignore=DL3018
RUN cargo build --release --locked --bin grpctestify \
    && cp /grpctestify-src/target/release/grpctestify /usr/local/bin/grpctestify \
    && strip /usr/local/bin/grpctestify \
    && chmod +x /usr/local/bin/grpctestify \
    && rm -rf /root/.cargo /root/.rustup /grpctestify-src/target /grpctestify-src/node_modules /var/cache/*

FROM alpine:3.24

LABEL org.opencontainers.image.title="gRPC Testify"
LABEL org.opencontainers.image.description="Native CLI for gRPC testing with .gctf files — zero runtime dependencies"
LABEL org.opencontainers.image.source="https://github.com/gripmock/grpctestify-rust"
LABEL org.opencontainers.image.documentation="https://gripmock.github.io/grpctestify-rust/"
LABEL org.opencontainers.image.authors="Babichev Maxim <info@babichev.net>"
LABEL org.opencontainers.image.licenses="MIT"
LABEL org.opencontainers.image.vendor="gripmock"

# hadolint ignore=DL3018
RUN apk add --no-cache ca-certificates tzdata \
    && adduser -D -h /home/grpctestify -u 1000 grpctestify

COPY --from=builder /usr/local/bin/grpctestify /usr/local/bin/grpctestify

USER 1000

ENTRYPOINT ["/usr/local/bin/grpctestify"]