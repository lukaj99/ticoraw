#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../../.." && pwd)"
OUT_DIR="${ROOT}/packaging/apple"
BUILD_DIR="${OUT_DIR}/.build-xcframework"

rm -rf "${BUILD_DIR}" "${OUT_DIR}/Ticoraw.xcframework"
mkdir -p "${BUILD_DIR}/headers" "${BUILD_DIR}/macos-universal"

cp "${ROOT}/crates/ticoraw-capi/include/ticoraw.h" "${BUILD_DIR}/headers/ticoraw.h"
cat >"${BUILD_DIR}/headers/module.modulemap" <<'EOF'
module TicorawFFI {
  header "ticoraw.h"
  export *
}
EOF

cargo build --locked -p ticoraw-capi --release --target aarch64-apple-darwin
cargo build --locked -p ticoraw-capi --release --target x86_64-apple-darwin
lipo -create \
  "${ROOT}/target/aarch64-apple-darwin/release/libticoraw_capi.a" \
  "${ROOT}/target/x86_64-apple-darwin/release/libticoraw_capi.a" \
  -output "${BUILD_DIR}/macos-universal/libticoraw_capi.a"

xcodebuild -create-xcframework \
  -library "${BUILD_DIR}/macos-universal/libticoraw_capi.a" \
  -headers "${BUILD_DIR}/headers" \
  -output "${OUT_DIR}/Ticoraw.xcframework"

rm -rf "${BUILD_DIR}"
echo "Created ${OUT_DIR}/Ticoraw.xcframework"
