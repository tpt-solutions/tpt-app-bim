# SPDX-License-Identifier: MIT OR Apache-2.0
# Stateless backend image. Built but NOT yet verified by a container build in
# this environment (no Docker daemon was available). Verify before relying on it.

FROM rust:1.85-bookworm AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p tpt-app-bim-server

FROM debian:bookworm-slim
RUN useradd --uid 10001 --no-create-home --shell /usr/sbin/nologin app
COPY --from=build /src/target/release/tpt-app-bim-server /usr/local/bin/tpt-app-bim-server
USER 10001
ENV TPT_BIND=0.0.0.0:8080
EXPOSE 8080
ENTRYPOINT ["/usr/local/bin/tpt-app-bim-server"]
