# syntax=docker/dockerfile:1

FROM rust:1.100-bookworm AS builder
WORKDIR /app

# Build with the committed offline query cache; no database is needed at build time.
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY migrations ./migrations
COPY .sqlx ./.sqlx
ENV SQLX_OFFLINE=true
RUN cargo build --release --locked -p redixer-api -p redixer-worker

FROM debian:bookworm-slim AS runtime
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/*
RUN useradd --system --uid 10001 --create-home --shell /usr/sbin/nologin redixer

COPY --from=builder /app/target/release/redixer-api /usr/local/bin/redixer-api
COPY --from=builder /app/target/release/redixer-worker /usr/local/bin/redixer-worker

USER redixer
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/redixer-api"]
