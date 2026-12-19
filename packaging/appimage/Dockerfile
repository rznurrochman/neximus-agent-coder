# The tools that pack the AppImage when the machine has neither appimagetool nor mksquashfs (scripts/build-appimage.sh):
# mksquashfs and the AppImage type 2 runtime.
FROM ubuntu:22.04
RUN apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends \
      squashfs-tools curl ca-certificates \
    && curl -fsSL -o /usr/local/bin/runtime-x86_64 \
      https://github.com/AppImage/type2-runtime/releases/download/continuous/runtime-x86_64 \
    && chmod 644 /usr/local/bin/runtime-x86_64 \
    && apt-get purge -y -qq curl && apt-get autoremove -y -qq && apt-get clean && rm -rf /var/lib/apt/lists/*
