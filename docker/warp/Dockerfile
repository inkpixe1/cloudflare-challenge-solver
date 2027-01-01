ARG RUNTIME_IMAGE=debian:bookworm-slim@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c
FROM ${RUNTIME_IMAGE}
ARG TARGETARCH
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl unzip \
    && rm -rf /var/lib/apt/lists/*
RUN set -eu; \
    case "$TARGETARCH" in \
      amd64) checksum=4117e20695078af9c11edecd1a826c009bbc7ea0b7f64458612b4198910bc313 ;; \
      arm64) checksum=c88b061c2a567f30813d7505637d1fb6fe7ec5898b5b61fd05122409fa5ad925 ;; \
      *) exit 1 ;; \
    esac; \
    curl -fsSL --retry 3 -o /tmp/usque.zip "https://github.com/Diniboy1123/usque/releases/download/v4.2.1/usque_4.2.1_linux_$TARGETARCH.zip"; \
    printf '%s  %s\n' "$checksum" /tmp/usque.zip | sha256sum --check -; \
    unzip -q /tmp/usque.zip -d /tmp/usque; \
    install -D -m 0755 /tmp/usque/usque /app/usque; \
    install -d /app/licenses; \
    curl -fsSL --retry 3 -o /app/licenses/usque-LICENSE https://raw.githubusercontent.com/Diniboy1123/usque/v4.2.1/LICENSE.md; \
    rm -rf /tmp/usque /tmp/usque.zip; \
    groupadd --gid 10001 solver; \
    useradd --uid 10001 --gid 10001 --no-create-home --shell /usr/sbin/nologin solver; \
    mkdir -p /state; chown 10001:10001 /state
COPY --chmod=0755 docker/warp/entrypoint.sh /app/entrypoint.sh
USER 10001:10001
VOLUME ["/state"]
EXPOSE 8080
ENTRYPOINT ["/app/entrypoint.sh"]
