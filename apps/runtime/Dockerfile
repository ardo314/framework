FROM rust:1.85-bookworm AS build
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY crates/schema crates/schema
COPY apps/runtime apps/runtime
# Cargo resolves the complete workspace, even when building one package.
COPY sdks/rust/Cargo.toml sdks/rust/Cargo.toml
COPY sdks/rust/src sdks/rust/src
COPY conformance/rust/Cargo.toml conformance/rust/Cargo.toml
COPY conformance/rust/src conformance/rust/src
COPY docs/*.md docs/
RUN cargo build --locked --release -p framework-runtime

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl jq \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --uid 10001 --create-home runtime \
    && mkdir /data && chown runtime:runtime /data
COPY --from=build /build/target/release/framework-runtime /usr/local/bin/framework-runtime
COPY --chmod=755 apps/runtime/docker-entrypoint.sh /usr/local/bin/docker-entrypoint.sh
USER runtime
WORKDIR /data
EXPOSE 7760
HEALTHCHECK --interval=5s --timeout=3s --start-period=10s --retries=12 \
    CMD curl --fail --silent --output /dev/null http://127.0.0.1:7760/health || exit 1
ENTRYPOINT ["/usr/local/bin/docker-entrypoint.sh"]
