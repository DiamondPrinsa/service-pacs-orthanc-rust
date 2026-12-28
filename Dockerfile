FROM rust:1.100.1-bookworm AS builder
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --locked --release

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install --no-install-recommends -y ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --uid 10001 --no-create-home service
COPY --from=builder --chown=10001:10001 /src/target/release/service-pacs-orthanc-rust /usr/local/bin/service-pacs-orthanc-rust
USER 10001:10001
ENV API_BIND_ADDR=0.0.0.0:8080
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/service-pacs-orthanc-rust"]
