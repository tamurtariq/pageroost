# Package the published x86-64 preview. No workspace files enter the build.
FROM ubuntu:24.04 AS build
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    ca-certificates curl e2fsprogs gcc make libc6-dev linux-libc-dev binutils python3 mawk
WORKDIR /opt/release
ENV PAGEROOST_CACHE=/opt/cache PAGEROOST_CODING=1 PAGEROOST_WORKSPACES=1 PAGEROOST_M10=1 PAGEROOST_M3=1
RUN set -eu; test "$(dpkg --print-architecture)" = amd64; \
    curl --proto '=https' --proto-redir '=https' -fsSL --retry 3 \
    https://github.com/tamurtariq/pageroost/releases/download/v0.1.1/pageroost-0.1.1-linux-x86_64.tar.gz -o /tmp/release.tgz; \
    echo 'e357c633b0ddc29b43a3fda4b83748d3ed2ac3797039838cbab2216bc468b136  /tmp/release.tgz' | sha256sum -c -; \
    tar -xzf /tmp/release.tgz --strip-components=1; \
    sha256sum --quiet -c PACKAGE.sha256; \
    bash scripts/firecracker.sh; \
    tar -xzf /opt/cache/fc.tgz -C third-party release-v1.19.0-x86_64/LICENSE release-v1.19.0-x86_64/NOTICE release-v1.19.0-x86_64/THIRD-PARTY
RUN bash guest/build.sh --packaged && \
    dpkg-query -W -f='${Package}\t${Version}\t${source:Package}\t${source:Version}\n' > third-party/guest-packages.tsv

FROM ubuntu:24.04
LABEL org.opencontainers.image.title="PageRoost" \
      org.opencontainers.image.description="One trusted C workspace per Firecracker microVM (developer preview)" \
      org.opencontainers.image.source="https://github.com/tamurtariq/pageroost" \
      org.opencontainers.image.url="https://tools.foviq.com/open-source/pageroost/" \
      org.opencontainers.image.version="0.1.1"
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
    python3 e2fsprogs && rm -rf /var/lib/apt/lists/*
COPY --from=build /opt/release/libexec/pageroost /usr/local/bin/pageroost
COPY --from=build /opt/release/crates/cli/src/vm/workspace.py /opt/workspace.py
COPY --from=build /opt/release/examples/vector /example
COPY --from=build /opt/cache/bin /opt/cache/bin
COPY --from=build /opt/cache/image /opt/cache/image
COPY --from=build /opt/release/third-party /opt/notices
COPY --from=build /opt/release/LICENSE /opt/release/REVISION /opt/notices/
COPY --from=build /usr/share/doc/ /opt/notices/ubuntu/
COPY docker/SOURCES.md /opt/notices/
COPY docker/run.py /opt/run.py
ENTRYPOINT ["/usr/bin/python3", "-I", "/opt/run.py"]
CMD ["demo"]
