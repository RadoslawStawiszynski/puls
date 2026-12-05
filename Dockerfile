# Puls server image (web dashboard + ingest API).
#   docker build -t puls-server .
#   docker run --rm -p 127.0.0.1:8787:8787 -e PULS_TOKEN=change-me -v puls-data:/data puls-server
# The server inside the container listens on 0.0.0.0, so a token is mandatory
# (the binary refuses to start without one). Publish the port on 127.0.0.1 only,
# or put a TLS reverse proxy in front of it.

FROM rust:1-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build --release -p puls-server --locked

FROM debian:bookworm-slim
RUN useradd --system --uid 10001 --home /data puls && mkdir -p /data && chown puls /data
COPY --from=build /src/target/release/puls-server /usr/local/bin/puls-server
USER puls
WORKDIR /data
EXPOSE 8787
VOLUME /data
ENV RUST_LOG=puls_server=info
ENTRYPOINT ["puls-server", "--bind", "0.0.0.0:8787", "--sqlite", "/data/puls.db"]
