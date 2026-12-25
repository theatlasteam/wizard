#!/usr/bin/env bash
# Stage the 8 arm64-v8a on-device QEMU runtime libraries from youlong-sandbox v0.2.0.
#
# Environment overrides:
#   OUT_DIR           destination directory (default: <repo>/build/android/qemu-runtime/arm64-v8a)
#   YOULONG_LIBS_DIR  local pre-extracted lib/arm64-v8a directory
#                     (default: /home/atlas/.cache/youlong/extracted/lib/arm64-v8a)
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_DIR="${OUT_DIR:-$ROOT/build/android/qemu-runtime/arm64-v8a}"
YOULONG_LIBS_DIR="${YOULONG_LIBS_DIR:-/home/atlas/.cache/youlong/extracted/lib/arm64-v8a}"

RELEASE_BASE="https://github.com/liu56646/youlong-sandbox/releases/download/v0.2.0"
APK_NAME="youlong-sandbox-0.2.0.apk"
SUMS_NAME="SHA256SUMS.txt"

LIBS=(
  libqemu_exec.so
  libpixman-1.so
  libglib-2.0.so
  libgthread-2.0.so
  libintl.so
  libpcre2-8.so
  libsigfix.so
  libc++_shared.so
)

all_present_nonempty() {
  local dir="$1"
  local lib
  for lib in "${LIBS[@]}"; do
    if [ ! -f "$dir/$lib" ] || [ ! -s "$dir/$lib" ]; then
      return 1
    fi
  done
  return 0
}

verify_elf_aarch64() {
  local lib path header
  if command -v readelf >/dev/null 2>&1; then
    for lib in "${LIBS[@]}"; do
      path="$OUT_DIR/$lib"
      [ -s "$path" ] || { echo "missing or empty: $path" >&2; return 1; }
      header="$(readelf -h "$path")"
      grep -q 'Class:[[:space:]]*ELF64' <<< "$header" || { echo "not ELF64: $path" >&2; return 1; }
      grep -q 'Machine:[[:space:]]*AArch64' <<< "$header" || { echo "not AArch64: $path" >&2; return 1; }
      grep -q 'Type:[[:space:]]*DYN' <<< "$header" || { echo "not ELF DYN (shared object/PIE): $path" >&2; return 1; }
    done
  elif command -v python3 >/dev/null 2>&1; then
    python3 - "$OUT_DIR" "${LIBS[@]}" <<'PY'
import struct
import sys
from pathlib import Path

out_dir = Path(sys.argv[1])
for name in sys.argv[2:]:
    path = out_dir / name
    if not path.is_file() or path.stat().st_size < 20:
        sys.exit(f"missing or truncated: {path}")
    with path.open("rb") as f:
        hdr = f.read(20)
    if hdr[:4] != b"\x7fELF":
        sys.exit(f"not an ELF file: {path}")
    ei_class = hdr[4]
    ei_data = hdr[5]
    if ei_class != 2:
        sys.exit(f"not ELF64 (class={ei_class}): {path}")
    if ei_data != 1:
        sys.exit(f"not little-endian ELF (data={ei_data}): {path}")
    e_type, e_machine = struct.unpack_from("<HH", hdr, 16)
    if e_machine != 183:
        sys.exit(f"not AArch64 (e_machine={e_machine}): {path}")
    if e_type != 3:
        sys.exit(f"not ELF DYN shared object/PIE (e_type={e_type}): {path}")
PY
  elif command -v file >/dev/null 2>&1; then
    for lib in "${LIBS[@]}"; do
      path="$OUT_DIR/$lib"
      [ -s "$path" ] || { echo "missing or empty: $path" >&2; return 1; }
      header="$(file -b "$path")"
      grep -q 'ELF 64-bit' <<< "$header" || { echo "not ELF64: $path ($header)" >&2; return 1; }
      grep -qi 'aarch64' <<< "$header" || { echo "not AArch64: $path ($header)" >&2; return 1; }
      grep -Eqi 'shared object|pie executable' <<< "$header" || { echo "not shared object/PIE: $path ($header)" >&2; return 1; }
    done
  else
    echo "cannot verify ELF headers: none of readelf, python3, or file is available" >&2
    return 1
  fi
}

download_file() {
  local url="$1"
  local dest="$2"
  if command -v curl >/dev/null 2>&1; then
    curl -fsSL "$url" -o "$dest"
  elif command -v wget >/dev/null 2>&1; then
    wget -q "$url" -O "$dest"
  else
    echo "neither curl nor wget is available to download $url" >&2
    return 1
  fi
}

sha256_of() {
  local path="$1"
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$path" | awk '{print $1}'
  elif command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$path" | awk '{print $1}'
  else
    echo "neither sha256sum nor shasum is available" >&2
    return 1
  fi
}

finalize_and_verify() {
  local lib
  chmod 0755 "$OUT_DIR/libqemu_exec.so"
  for lib in "${LIBS[@]}"; do
    if [ "$lib" != "libqemu_exec.so" ] && [ -f "$OUT_DIR/$lib" ]; then
      chmod 0644 "$OUT_DIR/$lib"
    fi
  done
  verify_elf_aarch64
}

# Fast-path: all 8 libraries already staged in OUT_DIR.
if all_present_nonempty "$OUT_DIR"; then
  finalize_and_verify
  echo "Android QEMU runtime ready (cached in $OUT_DIR)"
  exit 0
fi

mkdir -p "$OUT_DIR"

# Local cache path: copy pre-extracted libraries if all 8 exist.
if all_present_nonempty "$YOULONG_LIBS_DIR"; then
  echo "==> Copying arm64-v8a QEMU runtime from local cache: $YOULONG_LIBS_DIR"
  for lib in "${LIBS[@]}"; do
    if [ "$lib" = "libqemu_exec.so" ]; then
      install -m 0755 "$YOULONG_LIBS_DIR/$lib" "$OUT_DIR/$lib"
    else
      install -m 0644 "$YOULONG_LIBS_DIR/$lib" "$OUT_DIR/$lib"
    fi
  done
  finalize_and_verify
  echo "Android QEMU runtime staged into $OUT_DIR"
  exit 0
fi

# Download path: fetch APK + SHA256SUMS.txt, verify digest, extract only the 8 libs.
if ! command -v unzip >/dev/null 2>&1; then
  echo "unzip is required to extract $APK_NAME" >&2
  exit 1
fi

TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

echo "==> Downloading $SUMS_NAME and $APK_NAME from youlong-sandbox v0.2.0"
download_file "$RELEASE_BASE/$SUMS_NAME" "$TMP_DIR/$SUMS_NAME"
download_file "$RELEASE_BASE/$APK_NAME" "$TMP_DIR/$APK_NAME"

expected_sha="$(awk -v f="$APK_NAME" '$2 == f || $2 == "*"f || $2 == "./"f { print tolower($1); exit }' "$TMP_DIR/$SUMS_NAME")"
if [[ ! "$expected_sha" =~ ^[0-9a-f]{64}$ ]]; then
  echo "could not find valid SHA-256 entry for $APK_NAME in $SUMS_NAME" >&2
  exit 1
fi
actual_sha="$(sha256_of "$TMP_DIR/$APK_NAME" | tr '[:upper:]' '[:lower:]')"
if [ "$actual_sha" != "$expected_sha" ]; then
  echo "SHA-256 mismatch for $APK_NAME: expected $expected_sha, got $actual_sha" >&2
  exit 1
fi

zip_entries=()
for lib in "${LIBS[@]}"; do
  zip_entries+=("lib/arm64-v8a/$lib")
done

echo "==> Extracting 8 arm64-v8a runtime libraries into $OUT_DIR"
unzip -qo -j "$TMP_DIR/$APK_NAME" "${zip_entries[@]}" -d "$OUT_DIR"

all_present_nonempty "$OUT_DIR" || {
  echo "failed to stage all 8 expected libraries into $OUT_DIR" >&2
  exit 1
}

finalize_and_verify
echo "Android QEMU runtime staged into $OUT_DIR"
