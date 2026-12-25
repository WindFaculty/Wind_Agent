#!/usr/bin/env bash
# Cross-build `windagent-guest-runtime` và `windagent-guestd` cho đích `x86_64-unknown-linux-musl` (release)
# bằng `cargo-zigbuild` và `ziglang`, không sửa cấu hình toàn cục của máy.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
TARGET_TRIPLE="x86_64-unknown-linux-musl"
PACKAGES=(windagent-guest-runtime windagent-guestd)

# Build gọn đĩa theo quy ước G7 (_g7/_common.md).
export CARGO_INCREMENTAL=0
export CARGO_PROFILE_DEV_DEBUG=0

PYTHON_BIN=""
if command -v python >/dev/null 2>&1; then
  PYTHON_BIN="python"
elif command -v python3 >/dev/null 2>&1; then
  PYTHON_BIN="python3"
fi

# Bảo đảm `zig` có mặt trong PATH của tiến trình build hiện tại (không sửa PATH toàn cục).
if ! command -v zig >/dev/null 2>&1; then
  ZIG_DIR=""
  if [[ -n "${PYTHON_BIN}" ]]; then
    ZIG_DIR="$("${PYTHON_BIN}" -c "import ziglang, os; print(os.path.dirname(ziglang.__file__))" 2>/dev/null | tr -d '\r' || true)"
  fi

  if [[ -n "${ZIG_DIR}" ]]; then
    if command -v cygpath >/dev/null 2>&1; then
      ZIG_DIR_POSIX="$(cygpath -u "${ZIG_DIR}")"
    else
      ZIG_DIR_POSIX="${ZIG_DIR}"
    fi
    if [[ -f "${ZIG_DIR_POSIX}/zig.exe" || -x "${ZIG_DIR_POSIX}/zig" ]]; then
      export PATH="${ZIG_DIR_POSIX}:${PATH}"
    fi
  fi

  if ! command -v zig >/dev/null 2>&1; then
    if [[ -z "${PYTHON_BIN}" ]] || ! "${PYTHON_BIN}" -m ziglang version >/dev/null 2>&1; then
      echo "Lỗi: không tìm thấy 'zig' trong PATH và cũng không chạy được 'python -m ziglang'." >&2
      exit 1
    fi
    SHIM_DIR="${REPO_ROOT}/target/guest-build-zig-shim"
    mkdir -p "${SHIM_DIR}"
    cat > "${SHIM_DIR}/zig" <<EOF
#!/usr/bin/env bash
exec "${PYTHON_BIN}" -m ziglang "\$@"
EOF
    chmod +x "${SHIM_DIR}/zig"
    cat > "${SHIM_DIR}/zig.cmd" <<EOF
@echo off
${PYTHON_BIN} -m ziglang %*
EOF
    export PATH="${SHIM_DIR}:${PATH}"
    export CARGO_ZIGBUILD_ZIG_PATH="${SHIM_DIR}/zig.cmd"
  fi
fi

# `aws-lc-sys` có thể cần CMake; chỉ thêm vào PATH phiên hiện tại nếu chưa có.
if ! command -v cmake >/dev/null 2>&1; then
  if [[ -x "/c/Program Files/CMake/bin/cmake.exe" ]]; then
    export PATH="/c/Program Files/CMake/bin:${PATH}"
  fi
fi

cd "${REPO_ROOT}"
echo "Đang build: cargo zigbuild ${PACKAGES[*]/#/-p } --target ${TARGET_TRIPLE} --release $*"
cargo zigbuild "${PACKAGES[@]/#/-p}" --target "${TARGET_TRIPLE}" --release "$@"

for PACKAGE in "${PACKAGES[@]}"; do
  BINARY_PATH="${REPO_ROOT}/target/${TARGET_TRIPLE}/release/${PACKAGE}"
  if [[ ! -f "${BINARY_PATH}" ]]; then
    echo "Lỗi: build thành công nhưng không thấy binary tại ${BINARY_PATH}" >&2
    exit 1
  fi
  echo ""
  echo "Binary : ${BINARY_PATH}"
  echo "Size   : $(wc -c < "${BINARY_PATH}" | tr -d ' ') bytes"
  echo "SHA256 : $(sha256sum "${BINARY_PATH}" | awk '{print $1}')"
done
