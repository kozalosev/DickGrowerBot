FROM rust:1.100-alpine3.21 AS chef
WORKDIR /build
# `protoc` and `protobuf-dev` are required by the build script to generate the
# user-service gRPC client from the vendored proto contract.
RUN apk update && apk add --no-cache musl-dev protoc protobuf-dev
RUN cargo install cargo-chef --locked

FROM chef AS planner
COPY . .
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS builder
# Create an unprivileged user
ENV USER=appuser
ENV UID=10001
RUN adduser \
    --disabled-password \
    --gecos "" \
    --home "/nonexistent" \
    --shell "/sbin/nologin" \
    --no-create-home \
    --uid "${UID}" \
    "${USER}"

ENV RUSTFLAGS='-C target-feature=-crt-static'

# Builds only the dependency graph, cached as its own layer as long as the
# manifests copied into `planner` above don't change — invalidated far less
# often than the actual source below.
COPY --from=planner /build/recipe.json recipe.json
RUN cargo chef cook --release --recipe-path recipe.json

COPY src/ src/
COPY domain_types/ domain_types/
COPY domain_types_macro/ domain_types_macro/
COPY locales/ locales/
COPY migrations/ migrations/
COPY .sqlx/ .sqlx/
COPY build.rs ./
COPY user-service-proto/ user-service-proto/
COPY Cargo.* ./
# The release and the commit the binary reports; after the cook, so new ones don't rebuild the
# dependencies.
ARG BOT_VERSION=dev
ARG BOT_COMMIT
RUN cargo build --release && mv target/release/dick-grower-bot /dickGrowerBot

FROM alpine:3.21
RUN apk update && apk add --no-cache libgcc
COPY --from=builder /dickGrowerBot /usr/local/bin/
# Import the user and group files from the builder
COPY --from=builder /etc/passwd /etc/passwd
COPY --from=builder /etc/group /etc/group
# Use the unprivileged user
USER appuser:appuser

EXPOSE 8080
ENTRYPOINT [ "/usr/local/bin/dickGrowerBot" ]

LABEL org.opencontainers.image.source=https://github.com/kozalosev/DickGrowerBot
LABEL org.opencontainers.image.description="Who has the biggest dick ever? A game bot for Telegram"
LABEL org.opencontainers.image.licenses='MIT+"Commons Clause" License Condition v1.0'
