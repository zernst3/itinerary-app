# Multi-stage Dockerfile for Azure Container Apps (Consumption plan, scale-to-zero).
# Builds the Dioxus 0.7 fullstack WASM bundle + native Axum server binary.

FROM rust:1.85-bookworm AS builder
WORKDIR /app

RUN apt-get update && apt-get install -y --no-install-recommends \
    pkg-config libssl-dev curl ca-certificates && \
    rm -rf /var/lib/apt/lists/*

RUN rustup target add wasm32-unknown-unknown
RUN cargo install dioxus-cli --version 0.7.3 --locked

COPY Cargo.toml Cargo.lock Dioxus.toml ./
COPY src ./src
COPY assets ./assets
COPY docs ./docs

ENV CARGO_BUILD_JOBS=2
RUN dx build --release --platform web --fullstack

FROM debian:bookworm-slim AS runtime
WORKDIR /app

RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates libssl3 && \
    rm -rf /var/lib/apt/lists/*

# Copy built server binary & WASM public assets produced by dx build
COPY --from=builder /app/target/dx/itinerary-app/release/web /app
COPY --from=builder /app/assets /app/assets
COPY --from=builder /app/docs /app/docs

RUN mkdir -p /data

ENV IP=0.0.0.0
ENV PORT=8080
ENV ITINERARY_DB_PATH=/data/local_db.json
ENV ITINERARY_PUBLISH_PATH=/data/itinerary.enc.json
ENV LOCAL_DEV=false

EXPOSE 8080
CMD ["/app/server"]
