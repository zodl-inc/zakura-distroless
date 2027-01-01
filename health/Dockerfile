# syntax=docker/dockerfile:1
#
# zakura-health: HTTP health endpoints for a zakura node, run as a sidecar.
# One static (musl) binary on a distroless base without a shell, a libc or a package manager.
#
#   docker buildx build --platform linux/<arch> --tag zakura-health:local health

ARG RUST_IMAGE=rust:1.101-alpine3.24@sha256:35e1d77c3d3b5ba76e45a220f399bb331f6fdec5542b902bbbf76f4cd5c925ac
ARG RUNTIME_IMAGE=gcr.io/distroless/static-debian13:nonroot@sha256:8ce6dd87e9823c5b48dcfb2c8604714ccb351ce59607327bcc4957448da279b5

FROM ${RUST_IMAGE} AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN rustup component add clippy rustfmt && \
    cargo fmt --check && \
    cargo clippy --locked --release --all-targets -- -D warnings && \
    cargo test --locked --release && \
    cargo build --locked --release

FROM ${RUNTIME_IMAGE}
COPY --from=build /src/target/release/zakura-health /usr/local/bin/zakura-health
USER 65532:65532
EXPOSE 8081
ENTRYPOINT ["/usr/local/bin/zakura-health"]
