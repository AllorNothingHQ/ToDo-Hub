# syntax=docker/dockerfile:1
FROM --platform=$BUILDPLATFORM rust:1.101-slim-trixie@sha256:80ef3a39857119e38e07dec5b547e64e0834a0454a94786fd3b4addf82d18f97 AS build
ARG TARGETARCH
WORKDIR /src
# Compiles on the build machine for the target, so arm64 needs no emulation.
RUN set -eu; \
    case "$TARGETARCH" in \
      amd64) target=x86_64-unknown-linux-gnu; package=gcc-x86-64-linux-gnu ;; \
      arm64) target=aarch64-unknown-linux-gnu; package=gcc-aarch64-linux-gnu ;; \
      *) echo "unsupported architecture: $TARGETARCH" >&2; exit 1 ;; \
    esac; \
    apt-get update; \
    apt-get install -y --no-install-recommends "$package" "libc6-dev-$TARGETARCH-cross"; \
    rm -rf /var/lib/apt/lists/*; \
    echo "$target" > /target-name
ENV CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=x86_64-linux-gnu-gcc \
    CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER=aarch64-linux-gnu-gcc \
    CC_x86_64_unknown_linux_gnu=x86_64-linux-gnu-gcc \
    CC_aarch64_unknown_linux_gnu=aarch64-linux-gnu-gcc
COPY . .
# Empty for every real image. A trial build adds "todo-hub-server/test-server".
ARG FEATURES=""
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,id=todo-hub-target-$TARGETARCH,target=/src/target \
    set -eu; \
    target=$(cat /target-name); \
    rustup target add "$target"; \
    cargo build --release --locked --target "$target" -p todo-hub-server --bin todo-hub --features "$FEATURES"; \
    cp "target/$target/release/todo-hub" /todo-hub

FROM debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979
LABEL org.opencontainers.image.title="ToDo-Hub" \
      org.opencontainers.image.source="https://github.com/AllorNothingHQ/ToDo-Hub" \
      org.opencontainers.image.licenses="MIT"
ARG VERSION="dev"
LABEL org.opencontainers.image.version="$VERSION"
COPY LICENSE THIRD-PARTY-NOTICES.txt /usr/share/doc/todo-hub/
COPY --from=build /todo-hub /usr/local/lib/todo-hub/todo-hub
COPY --chmod=755 deploy/todo-hub.sh /usr/local/bin/todo-hub
ENV TODOHUB_ADDR=0.0.0.0:20190 TODOHUB_DATA_DIR=/data AUTH_USERNAME=admin PUID=99 PGID=100
VOLUME /data
EXPOSE 20190
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s CMD ["/usr/local/lib/todo-hub/todo-hub", "healthcheck"]
ENTRYPOINT ["todo-hub"]
