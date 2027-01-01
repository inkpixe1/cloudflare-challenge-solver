# Built only by remote CI / an external build host. No local-server builds.
ARG RUST_IMAGE=rust:1.93.0-bookworm@sha256:d0a4aa3ca2e1088ac0c81690914a0d810f2eee188197034edf366ed010a2b382
ARG RUNTIME_IMAGE=debian:bookworm-slim@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c

FROM ${RUST_IMAGE} AS api-builder
ARG WRAPPER_REVISION
ARG VERSION=dev
ENV WRAPPER_REVISION=${WRAPPER_REVISION} SOLVER_VERSION=${VERSION}
WORKDIR /wrapper
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY crates ./crates
RUN cargo build --release --locked -p solver-api

FROM ${RUST_IMAGE} AS engine-builder
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates pkg-config cmake clang libclang-dev nasm perl python3 \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /engine
COPY third_party/cf-engine/ ./
ENV CARGO_BUILD_JOBS=2
RUN cargo build --release --locked --bin cf-solve
ARG ENGINE_REVISION
ARG WRAPPER_REVISION
ARG TARGETARCH
COPY scripts/engine-metadata.py /tools/engine-metadata.py
RUN python3 /tools/engine-metadata.py \
    --binary /engine/target/release/cf-solve --output /engine/engine.json \
    --engine-revision "$ENGINE_REVISION" --wrapper-revision "$WRAPPER_REVISION" \
    --architecture "$TARGETARCH"

FROM ${RUNTIME_IMAGE} AS runtime
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates libstdc++6 libgcc-s1 \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 10001 solver \
    && useradd --uid 10001 --gid 10001 --no-create-home --shell /usr/sbin/nologin solver
WORKDIR /app
COPY --from=api-builder /wrapper/target/release/solver-api /app/bin/solver-api
COPY --from=engine-builder /engine/target/release/cf-solve /app/bin/cf-solve
COPY --from=engine-builder /engine/engine.json /app/engine.json
COPY LICENSE /app/licenses/wrapper-LICENSE
COPY third_party/cf-engine/LICENSE /app/licenses/engine-LICENSE
ENV PORT=3000 ENGINE_BIN=/app/bin/cf-solve ENGINE_METADATA=/app/engine.json TOKIO_WORKER_THREADS=2
ARG WRAPPER_REVISION
ARG ENGINE_REVISION
ARG VERSION=dev
ARG SOURCE_URL=https://github.com/inkpixe1/cloudflare-challenge-solver
LABEL org.opencontainers.image.source="${SOURCE_URL}" \
    org.opencontainers.image.version="${VERSION}" \
    org.opencontainers.image.revision="${WRAPPER_REVISION}" \
    org.opencontainers.image.licenses="MIT" \
    io.inkpixe1.solver.engine.revision="${ENGINE_REVISION}"
USER 10001:10001
EXPOSE 3000
HEALTHCHECK --interval=30s --timeout=5s --start-period=30s --retries=3 \
    CMD ["/app/bin/solver-api", "healthcheck"]
ENTRYPOINT ["/app/bin/solver-api"]
