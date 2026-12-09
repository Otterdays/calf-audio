#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "$0")" && pwd)"
CORE_DIR="${ROOT}/calf_core"
APP_DIR="${ROOT}/app"
JNILIBS_DIR="${APP_DIR}/android/app/src/main/jniLibs"

# Default Android API level (matches Flutter minSdk >= 24 for Oboe/AAudio support)
API_LEVEL="${CALF_ANDROID_API:-24}"
# Space-separated ABIs to build: arm64-v8a armeabi-v7a x86_64
ABIS="${CALF_ANDROID_ABIS:-arm64-v8a armeabi-v7a x86_64}"
BUILD_MODE="release"
SKIP_APK=0

for arg in "$@"; do
  case "$arg" in
    --debug) BUILD_MODE="debug" ;;
    --release) BUILD_MODE="release" ;;
    --libs-only) SKIP_APK=1 ;;
    -h|--help)
      echo "Usage: $0 [--release|--debug] [--libs-only]"
      echo "Env vars:"
      echo "  ANDROID_NDK_HOME   Path to Android NDK (auto-detected from ANDROID_HOME or ~/Android/Sdk/ndk)"
      echo "  CALF_ANDROID_ABIS  Space-separated ABIs (default: 'arm64-v8a armeabi-v7a x86_64')"
      echo "  CALF_ANDROID_API   Android API level for NDK clang (default: 24)"
      exit 0
      ;;
    *)
      echo "Unknown option: $arg" >&2
      exit 1
      ;;
  esac
done

# Auto-detect Android SDK / NDK
SDK_DIR="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-$HOME/Android/Sdk}}"
NDK_DIR="${ANDROID_NDK_HOME:-}"
if [[ -z "$NDK_DIR" && -d "${SDK_DIR}/ndk" ]]; then
  NDK_DIR="$(find "${SDK_DIR}/ndk" -mindepth 1 -maxdepth 1 -type d | sort -V | tail -n 1)"
fi

if [[ -z "$NDK_DIR" || ! -d "$NDK_DIR" ]]; then
  echo "Error: Android NDK not found. Set ANDROID_NDK_HOME or install NDK under ${SDK_DIR}/ndk." >&2
  exit 1
fi

HOST_TAG="linux-x86_64"
if [[ "$(uname -s)" == "Darwin" ]]; then
  HOST_TAG="darwin-x86_64"
fi
TOOLCHAIN="${NDK_DIR}/toolchains/llvm/prebuilt/${HOST_TAG}/bin"
if [[ ! -d "$TOOLCHAIN" ]]; then
  echo "Error: NDK LLVM toolchain not found at ${TOOLCHAIN}" >&2
  exit 1
fi

echo "Using Android NDK: ${NDK_DIR}"
echo "Building calf_core for ABIs: ${ABIS} (API ${API_LEVEL}, ${BUILD_MODE})"

export ANDROID_NDK_HOME="$NDK_DIR"

for abi in $ABIS; do
  case "$abi" in
    arm64-v8a)
      TARGET="aarch64-linux-android"
      TARGET_ENV="AARCH64_LINUX_ANDROID"
      CC_ENV="aarch64_linux_android"
      CLANG_PREFIX="aarch64-linux-android${API_LEVEL}"
      ;;
    armeabi-v7a)
      TARGET="armv7-linux-androideabi"
      TARGET_ENV="ARMV7_LINUX_ANDROIDEABI"
      CC_ENV="armv7_linux_androideabi"
      CLANG_PREFIX="armv7a-linux-androideabi${API_LEVEL}"
      ;;
    x86_64)
      TARGET="x86_64-linux-android"
      TARGET_ENV="X86_64_LINUX_ANDROID"
      CC_ENV="x86_64_linux_android"
      CLANG_PREFIX="x86_64-linux-android${API_LEVEL}"
      ;;
    *)
      echo "Unsupported ABI: $abi" >&2
      exit 1
      ;;
  esac

  if ! rustup target list --installed | grep -qx "$TARGET"; then
    echo "Installing Rust target ${TARGET}..."
    rustup target add "$TARGET"
  fi

  CC_BIN="${TOOLCHAIN}/${CLANG_PREFIX}-clang"
  CXX_BIN="${TOOLCHAIN}/${CLANG_PREFIX}-clang++"
  AR_BIN="${TOOLCHAIN}/llvm-ar"

  echo "--> Compiling calf_core for ${abi} (${TARGET})..."
  CARGO_FLAGS=(--target "$TARGET")
  PROFILE_DIR="debug"
  if [[ "$BUILD_MODE" == "release" ]]; then
    CARGO_FLAGS+=(--release)
    PROFILE_DIR="release"
  fi

  (
    cd "$CORE_DIR"
    export "CARGO_TARGET_${TARGET_ENV}_LINKER=${CXX_BIN}"
    export "CC_${CC_ENV}=${CC_BIN}"
    export "CXX_${CC_ENV}=${CXX_BIN}"
    export "AR_${CC_ENV}=${AR_BIN}"
    cargo build "${CARGO_FLAGS[@]}"
  )

  OUT_SO="${CORE_DIR}/target/${TARGET}/${PROFILE_DIR}/libcalf_core.so"
  mkdir -p "${JNILIBS_DIR}/${abi}"
  cp -f "$OUT_SO" "${JNILIBS_DIR}/${abi}/libcalf_core.so"
  echo "    Copied -> ${JNILIBS_DIR}/${abi}/libcalf_core.so"
done

if [[ "$SKIP_APK" -eq 1 ]]; then
  echo "Done (--libs-only)."
  exit 0
fi

FLUTTER_BIN="${FLUTTER_BIN:-}"
if [[ -z "$FLUTTER_BIN" ]]; then
  if [[ -x "$HOME/snap/flutter/common/flutter/bin/flutter" ]]; then
    FLUTTER_BIN="$HOME/snap/flutter/common/flutter/bin/flutter"
  else
    FLUTTER_BIN="$(command -v flutter)"
  fi
fi

echo "--> Building Flutter Android APK (${BUILD_MODE})..."
(
  cd "$APP_DIR"
  "$FLUTTER_BIN" pub get
  if [[ "$BUILD_MODE" == "release" ]]; then
    "$FLUTTER_BIN" build apk --release
  else
    "$FLUTTER_BIN" build apk --debug
  fi
)

APK_PATH="${APP_DIR}/build/app/outputs/flutter-apk/app-${BUILD_MODE}.apk"
echo ""
echo "Android APK ready: ${APK_PATH}"
echo "Install on a connected device with: adb install -r \"${APK_PATH}\""
