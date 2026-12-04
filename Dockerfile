# syntax=docker/dockerfile:1

###############################################################################
# Builder — compile the Dioxus 0.7.9 fullstack bundle (server binary + public/)
# Matches the battle-tested rust-portfolio Azure Container Apps blueprint.
###############################################################################
FROM rust:trixie AS builder

RUN rustup target add wasm32-unknown-unknown

# Prebuilt dx 0.7.9 matches Cargo.lock's dioxus 0.7.9 (trixie provides GLIBC >= 2.39).
RUN curl -L --proto '=https' --tlsv1.2 -sSf \
      https://raw.githubusercontent.com/cargo-bins/cargo-binstall/main/install-from-binstall-release.sh | bash
RUN cargo binstall -y dioxus-cli@0.7.9

WORKDIR /build
COPY Cargo.toml Cargo.lock Dioxus.toml ./
COPY src ./src
COPY assets ./assets
COPY docs ./docs

ENV CARGO_BUILD_JOBS=2
RUN dx bundle --platform web --release

###############################################################################
# Runtime — slim trixie image with binary, public/, assets/, docs/, and /data
###############################################################################
FROM debian:trixie-slim AS runtime

RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates tini \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --create-home --uid 10001 app \
 && mkdir -p /data /data/backups \
 && chown -R app:app /data

WORKDIR /app

# Binary and public/ MUST be siblings (dioxus-server reads exe/../public/).
COPY --from=builder /build/target/dx/itinerary-app/release/web/server /app/server
COPY --from=builder /build/target/dx/itinerary-app/release/web/public /app/public
COPY --from=builder /build/assets /app/assets
COPY --from=builder /build/docs /app/docs

ENV PORT=8080
ENV LOCAL_DEV=false
ENV ITINERARY_DB_PATH=/data/local_db.json
ENV ITINERARY_PUBLISH_PATH=/data/itinerary.enc.json
ENV BACKUP_DIR=/data/backups

EXPOSE 8080
USER app

ENTRYPOINT ["/usr/bin/tini", "--"]
CMD ["/app/server"]
