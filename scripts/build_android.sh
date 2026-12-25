#!/usr/bin/env bash
# Build (and optionally install) WIZard for Android using Gradle + Rust JNI.
#
# Usage:
#   scripts/build_android.sh [--abi arm64-v8a|x86_64|all] [--release|--debug] [--install] [--serial SERIAL]
#
# Requirements:
#   - Android SDK (ANDROID_HOME or ANDROID_SDK_ROOT) with build-tools and NDK r28
#   - Rust target(s): rustup target add aarch64-linux-android x86_64-linux-android
#   - JDK 17 (preferred at /usr/lib/jvm/openjdk17; required by Gradle 8.14.3 + AGP 8.11)
#   - Gradle 8.14+ (GRADLE_BIN, PATH, or cached under ~/.gradle/wrapper/dists/)
#   - keytool, unzip, curl (or wget) for fetching the arm64-v8a QEMU runtime
#
# Environment overrides:
#   CARGO_TARGET_DIR   build directory (defaults to .cargo/config.toml target-dir)
#   GRADLE_BIN         path to gradle executable
#   ANDROID_SDK_ROOT / ANDROID_HOME, ANDROID_NDK_LATEST_HOME, ANDROID_NDK_HOME
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
ABI="arm64-v8a"
PROFILE="release"
INSTALL=0
SERIAL=""

while [ "$#" -gt 0 ]; do
  case "$1" in
    --abi)
      [ "$#" -ge 2 ] || { echo "--abi requires a value" >&2; exit 2; }
      shift
      ABI="$1"
      ;;
    --release) PROFILE="release" ;;
    --debug) PROFILE="debug" ;;
    --install) INSTALL=1 ;;
    --serial)
      [ "$#" -ge 2 ] || { echo "--serial requires a value" >&2; exit 2; }
      shift
      SERIAL="$1"
      ;;
    -h|--help) sed -n '2,18p' "$0"; exit 0 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
  shift
done

SDK="${ANDROID_HOME:-${ANDROID_SDK_ROOT:-}}"
if [ -z "$SDK" ] || [ ! -d "$SDK" ]; then
  echo "ANDROID_HOME (or ANDROID_SDK_ROOT) is not set" >&2
  exit 1
fi

NDK="${ANDROID_NDK_LATEST_HOME:-${ANDROID_NDK_HOME:-}}"
if [ -z "$NDK" ] && [ -d "$SDK/ndk" ]; then
  NDK="$(ls -1d "$SDK"/ndk/* 2>/dev/null | sort -V | tail -n 1 || true)"
fi
if [ -z "$NDK" ] || [ ! -d "$NDK" ]; then
  echo "Android NDK not found under $SDK/ndk/" >&2
  exit 1
fi

BUILD_TOOLS="$(ls -1d "$SDK"/build-tools/* 2>/dev/null | sort -V | tail -n 1 || true)"
if [ -z "$BUILD_TOOLS" ] || [ ! -x "$BUILD_TOOLS/aapt2" ] || [ ! -x "$BUILD_TOOLS/apksigner" ]; then
  echo "Android build-tools (aapt2, apksigner) missing under $SDK" >&2
  exit 1
fi

ADB_BIN=""
if command -v adb >/dev/null 2>&1; then
  ADB_BIN="$(command -v adb)"
elif [ -x "$SDK/platform-tools/adb" ]; then
  ADB_BIN="$SDK/platform-tools/adb"
fi
if [ "$INSTALL" -eq 1 ] && [ -z "$ADB_BIN" ]; then
  echo "adb not found (install platform-tools or add adb to PATH)" >&2
  exit 1
fi

case "$(uname -s)" in
  Linux) PREBUILT="linux-x86_64" ;;
  Darwin) PREBUILT="darwin-x86_64" ;;
  *) echo "unsupported host OS: $(uname -s)" >&2; exit 1 ;;
esac
NDK_BIN="$NDK/toolchains/llvm/prebuilt/$PREBUILT/bin"
if [ ! -d "$NDK_BIN" ] && [ "$PREBUILT" = "darwin-x86_64" ] && [ -d "$NDK/toolchains/llvm/prebuilt/darwin-arm64/bin" ]; then
  NDK_BIN="$NDK/toolchains/llvm/prebuilt/darwin-arm64/bin"
fi
if [ ! -d "$NDK_BIN" ]; then
  echo "NDK LLVM toolchain bin directory not found: $NDK_BIN" >&2
  exit 1
fi

GRADLE="${GRADLE_BIN:-}"
if [ -z "$GRADLE" ]; then
  if command -v gradle >/dev/null 2>&1; then
    GRADLE="$(command -v gradle)"
  else
    GRADLE="$(ls -1 "$HOME"/.gradle/wrapper/dists/gradle-*-bin/*/*/bin/gradle 2>/dev/null | sort -V | tail -n 1 || true)"
  fi
fi
if [ -z "$GRADLE" ] || [ ! -x "$GRADLE" ]; then
  echo "gradle not found (set GRADLE_BIN, install gradle, or populate ~/.gradle/wrapper/dists/)" >&2
  exit 1
fi

JAVA_HOME_SELECTED="${JAVA_HOME:-}"
if [ -d /usr/lib/jvm/openjdk17 ]; then
  # Gradle 8.14.3 + AGP 8.11 require JDK 17; system default on this host may be JDK 25.
  JAVA_HOME_SELECTED="/usr/lib/jvm/openjdk17"
fi

KEYTOOL_BIN="keytool"
if [ -n "$JAVA_HOME_SELECTED" ] && [ -x "$JAVA_HOME_SELECTED/bin/keytool" ]; then
  KEYTOOL_BIN="$JAVA_HOME_SELECTED/bin/keytool"
fi

ORIG_RUSTFLAGS="${RUSTFLAGS:-}"
QEMU_LIBS=(
  libqemu_exec.so
  libpixman-1.so
  libglib-2.0.so
  libgthread-2.0.so
  libintl.so
  libpcre2-8.so
  libsigfix.so
  libc++_shared.so
)

resolve_target_dir() {
  if [ -n "${CARGO_TARGET_DIR:-}" ]; then
    printf '%s\n' "$CARGO_TARGET_DIR"
    return
  fi
  local cfg=""
  if [ -f "$ROOT/.cargo/config.toml" ]; then
    cfg="$(sed -n 's/^target-dir *= *"\(.*\)"/\1/p' "$ROOT/.cargo/config.toml" | head -n 1 || true)"
  fi
  printf '%s\n' "${cfg:-/home/atlas/.cache/wizard-target}"
}

build_one() {
  local abi="$1"
  local target
  case "$abi" in
    arm64-v8a) target="aarch64-linux-android" ;;
    x86_64) target="x86_64-linux-android" ;;
    *) echo "unsupported ABI: $abi" >&2; exit 2 ;;
  esac

  local cc_path="$NDK_BIN/${target}28-clang"
  local ar_path="$NDK_BIN/llvm-ar"
  local ranlib_path="$NDK_BIN/llvm-ranlib"
  if [ ! -x "$cc_path" ]; then
    echo "NDK API 28 clang not found: $cc_path" >&2
    exit 1
  fi
  if [ ! -x "$ar_path" ] || [ ! -x "$ranlib_path" ]; then
    echo "NDK llvm-ar or llvm-ranlib missing under $NDK_BIN" >&2
    exit 1
  fi

  local env_name="${target//-/_}"
  local env_upper
  env_upper="$(printf '%s' "$env_name" | tr '[:lower:]' '[:upper:]')"

  local target_rustflags="$ORIG_RUSTFLAGS"
  if [ "$abi" = "arm64-v8a" ]; then
    local page_flag="-C link-arg=-Wl,-z,max-page-size=16384"
    case " $target_rustflags " in
      *" $page_flag "*) ;;
      *) target_rustflags="${target_rustflags:+$target_rustflags }$page_flag" ;;
    esac
  fi

  local cargo_profile_args=()
  local profile_dir="debug"
  local task_cap="Debug"
  if [ "$PROFILE" = "release" ]; then
    cargo_profile_args=(--release)
    profile_dir="release"
    task_cap="Release"
  fi

  echo "==> Building wizard-android-jni ($abi / $target, $PROFILE)"
  (
    export "CC_${env_name}=$cc_path"
    # AR/RANLIB must point to NDK r28 LLVM tools for ring v0.17.14.
    export "AR_${env_name}=$ar_path"
    export "RANLIB_${env_name}=$ranlib_path"
    export "CARGO_TARGET_${env_upper}_LINKER=$cc_path"
    if [ -n "$target_rustflags" ]; then
      export "RUSTFLAGS=$target_rustflags"
    else
      unset RUSTFLAGS || true
    fi
    cargo build --manifest-path "$ROOT/Cargo.toml" -p wizard-android-jni --target "$target" "${cargo_profile_args[@]}"
  )

  local target_dir
  target_dir="$(resolve_target_dir)"
  local so_path="$target_dir/$target/$profile_dir/libwizard_jni.so"
  if [ ! -f "$so_path" ]; then
    echo "expected shared library not found: $so_path" >&2
    exit 1
  fi

  local jni_dir="$ROOT/build/android/jniLibs/$abi"
  mkdir -p "$jni_dir"
  echo "==> Staging libwizard_jni.so into $jni_dir"
  install -m 0644 "$so_path" "$jni_dir/libwizard_jni.so"

  if [ "$abi" = "arm64-v8a" ]; then
    echo "==> Fetching arm64-v8a on-device QEMU runtime"
    "$ROOT/scripts/fetch_android_qemu.sh"
    local qemu_dir="$ROOT/build/android/qemu-runtime/arm64-v8a"
    local lib
    for lib in "${QEMU_LIBS[@]}"; do
      if [ ! -s "$qemu_dir/$lib" ]; then
        echo "missing QEMU runtime library: $qemu_dir/$lib" >&2
        exit 1
      fi
      if [ "$lib" = "libqemu_exec.so" ]; then
        install -m 0755 "$qemu_dir/$lib" "$jni_dir/$lib"
      else
        install -m 0644 "$qemu_dir/$lib" "$jni_dir/$lib"
      fi
    done
  else
    local lib
    for lib in "${QEMU_LIBS[@]}"; do
      rm -f "$jni_dir/$lib"
    done
    echo "==> Note: on-device ARM64 QEMU is bundled only for arm64-v8a; $abi APK includes only libwizard_jni.so"
  fi

  local keystore="$ROOT/build/android/debug.keystore"
  mkdir -p "$(dirname "$keystore")"
  if [ ! -f "$keystore" ]; then
    echo "==> Generating debug keystore at $keystore"
    "$KEYTOOL_BIN" -genkeypair -noprompt -keystore "$keystore" \
      -storepass android -keypass android -alias androiddebugkey \
      -keyalg RSA -keysize 2048 -validity 10000 \
      -dname "CN=WIZard Debug,O=WIZard,C=US" >/dev/null 2>&1
  fi

  echo "==> Running Gradle :app:assemble${task_cap} (-PwizardAbi=$abi)"
  (
    export ANDROID_HOME="$SDK"
    if [ -n "$JAVA_HOME_SELECTED" ]; then
      export JAVA_HOME="$JAVA_HOME_SELECTED"
      export PATH="$JAVA_HOME_SELECTED/bin:$PATH"
    fi
    "$GRADLE" -p "$ROOT/android" --no-daemon ":app:assemble${task_cap}" "-PwizardAbi=$abi"
  )

  local built_apk="$ROOT/android/app/build/outputs/apk/$PROFILE/app-$PROFILE.apk"
  if [ ! -f "$built_apk" ]; then
    echo "expected Gradle APK not found: $built_apk" >&2
    exit 1
  fi

  mkdir -p "$ROOT/dist"
  local apk="$ROOT/dist/wizard-android-$abi.apk"
  cp "$built_apk" "$apk"

  echo "==> Verifying APK native libraries: $apk"
  local apk_listing
  apk_listing="$(unzip -l "$apk")"
  if ! awk -v target="lib/${abi}/libwizard_jni.so" '$NF == target {found=1} END {exit !found}' <<< "$apk_listing"; then
    echo "missing lib/${abi}/libwizard_jni.so in $apk" >&2
    exit 1
  fi
  if [ "$abi" = "arm64-v8a" ]; then
    local required_lib
    for required_lib in "${QEMU_LIBS[@]}"; do
      if ! awk -v target="lib/arm64-v8a/${required_lib}" '$NF == target {found=1} END {exit !found}' <<< "$apk_listing"; then
        echo "missing lib/arm64-v8a/${required_lib} in $apk" >&2
        exit 1
      fi
    done
  fi

  echo "==> Verifying APK manifest attributes"
  local manifest_xml
  manifest_xml="$("$BUILD_TOOLS/aapt2" dump xmltree "$apk" --file AndroidManifest.xml)"
  if ! grep -Eq 'minSdkVersion.*(28|0x1c)([^0-9a-fA-F]|$)' <<< "$manifest_xml"; then
    echo "AndroidManifest.xml does not declare minSdkVersion=28" >&2
    exit 1
  fi
  if ! grep -Eq 'extractNativeLibs.*(0xffffffff|true)' <<< "$manifest_xml"; then
    echo "AndroidManifest.xml does not declare extractNativeLibs=true" >&2
    exit 1
  fi
  if ! grep -Eq 'hardwareAccelerated.*(0xffffffff|true)' <<< "$manifest_xml"; then
    echo "AndroidManifest.xml does not declare hardwareAccelerated=true" >&2
    exit 1
  fi

  echo "==> Verifying APK signature"
  "$BUILD_TOOLS/apksigner" verify --verbose "$apk"

  echo "Built APK: $apk ($(du -h "$apk" | cut -f1))"

  if [ "$INSTALL" -eq 1 ]; then
    local adb_args=()
    if [ -n "$SERIAL" ]; then
      adb_args=(-s "$SERIAL")
    fi
    echo "==> Installing on device"
    "$ADB_BIN" "${adb_args[@]}" install -r "$apk"
  fi
}

if [ "$ABI" = "all" ]; then
  build_one arm64-v8a
  build_one x86_64
else
  build_one "$ABI"
fi
