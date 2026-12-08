#!/usr/bin/env bash
# Builds the vendored Raven (vendor/raven) as a static library into target/raven, where cargo links it from
# (.cargo/config.toml: RAVEN_LIB_DIR, RAVEN_STATIC). Needs cmake, ninja and a C11 compiler; run it once, and again
# after updating vendor/raven. The Vulkan headers are downloaded at the first configure.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export PATH="$HOME/.local/bin:$PATH" # cmake / ninja from pip --user
cmake -S "$ROOT/vendor/raven" -B "$ROOT/target/raven-build" -G Ninja -DCMAKE_BUILD_TYPE=Release \
  -DRAVEN_BUILD_SHARED=OFF -DRAVEN_BUILD_EXAMPLES=OFF -DRAVEN_BUILD_TESTS=OFF -DRAVEN_BUILD_TOOLS=OFF \
  -DRAVEN_BUILD_WEB_EXAMPLE=OFF -DRAVEN_WAYLAND=ON \
  -DFETCHCONTENT_SOURCE_DIR_RAVEN_VULKAN_HEADERS="$ROOT/vendor/vulkan-headers"
cmake --build "$ROOT/target/raven-build" --parallel
mkdir -p "$ROOT/target/raven"
cp "$ROOT/target/raven-build/libraven.a" "$ROOT/target/raven/"
echo "Raven: $ROOT/target/raven/libraven.a"
