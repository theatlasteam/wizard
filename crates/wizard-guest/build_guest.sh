#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
CACHE_DIR="/home/atlas/.cache/wizard-guest"
KVER="6.12.120-0-virt"
APK_NAME="linux-virt-6.12.120-r0.apk"
APK_URL="https://dl-cdn.alpinelinux.org/alpine/v3.21/main/aarch64/$APK_NAME"
APK_PATH="$CACHE_DIR/$APK_NAME"
OUT_KERNEL="$CACHE_DIR/vmlinuz-virt"
BASE_INITRAMFS="$CACHE_DIR/initramfs-virt"
OUT_INITRAMFS="$CACHE_DIR/wizard-initramfs.cpio.gz"
TARGET="aarch64-unknown-linux-musl"
RUST_TOOLCHAIN="1.99.1"

mkdir -p "$CACHE_DIR"

if [[ ! -f "$APK_PATH" ]]; then
    echo "==> Downloading $APK_URL..."
    curl -fsSL -o "$APK_PATH.tmp" "$APK_URL"
    mv "$APK_PATH.tmp" "$APK_PATH"
else
    echo "==> Using cached $APK_PATH"
fi

echo "==> Extracting boot/vmlinuz-virt ($KVER) -> $OUT_KERNEL..."
tar --warning=no-unknown-keyword -xOzf "$APK_PATH" "boot/vmlinuz-virt" > "$OUT_KERNEL.tmp"
mv "$OUT_KERNEL.tmp" "$OUT_KERNEL"
ls -lh "$OUT_KERNEL"

echo "==> Building wizard-guest-ui for $TARGET (toolchain $RUST_TOOLCHAIN)..."
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER="rust-lld"

cargo +"$RUST_TOOLCHAIN" build \
    --manifest-path "$SCRIPT_DIR/Cargo.toml" \
    --target "$TARGET" \
    --release

BIN_PATH="$SCRIPT_DIR/target/$TARGET/release/wizard-guest-ui"
if [[ ! -f "$BIN_PATH" ]]; then
    echo "ERROR: built binary not found at $BIN_PATH" >&2
    exit 1
fi

FILE_DESC="$(file "$BIN_PATH")"
echo "==> Binary: $FILE_DESC"
ls -lh "$BIN_PATH"

echo "$FILE_DESC" | grep -qi "ARM aarch64" || {
    echo "ERROR: expected ARM aarch64 binary" >&2
    exit 1
}
echo "$FILE_DESC" | grep -qi "statically linked" || {
    echo "ERROR: expected statically linked binary" >&2
    exit 1
}

if [[ ! -f "$BASE_INITRAMFS" ]]; then
    echo "ERROR: base initramfs not found at $BASE_INITRAMFS" >&2
    exit 1
fi

STAGE_DIR="$(mktemp -d /tmp/wizard-guest-overlay.XXXXXX)"
OVERLAY_GZ="$(mktemp /tmp/wizard-guest-overlay.XXXXXX.cpio.gz)"
APK_MOD_LIST="$(mktemp /tmp/wizard-guest-mods.XXXXXX)"
trap 'rm -rf "$STAGE_DIR" "$OVERLAY_GZ" "$APK_MOD_LIST"' EXIT

mkdir -p "$STAGE_DIR/bin" "$STAGE_DIR/lib/modules/$KVER"
cp "$SCRIPT_DIR/wizard-init" "$STAGE_DIR/wizard-init"
cp "$BIN_PATH" "$STAGE_DIR/bin/wizard-guest-ui"
chmod 0755 "$STAGE_DIR/wizard-init" "$STAGE_DIR/bin/wizard-guest-ui"

echo "==> Extracting $KVER kernel modules into overlay..."
tar --warning=no-unknown-keyword -tzf "$APK_PATH" > "$APK_MOD_LIST"

MOD_REL_LIST=(
    "kernel/drivers/input/evdev.ko"
    "kernel/drivers/block/virtio_blk.ko"
    "kernel/drivers/virtio/virtio_input.ko"
    "kernel/drivers/virtio/virtio_dma_buf.ko"
    "kernel/drivers/i2c/i2c-core.ko"
    "kernel/drivers/video/backlight/backlight.ko"
    "kernel/drivers/video/fbdev/core/fb.ko"
    "kernel/drivers/video/fbdev/core/fb_sys_fops.ko"
    "kernel/drivers/video/fbdev/core/syscopyarea.ko"
    "kernel/drivers/video/fbdev/core/sysfillrect.ko"
    "kernel/drivers/video/fbdev/core/sysimgblt.ko"
    "kernel/drivers/gpu/drm/drm_panel_orientation_quirks.ko"
    "kernel/drivers/gpu/drm/drm.ko"
    "kernel/drivers/gpu/drm/drm_kms_helper.ko"
    "kernel/drivers/gpu/drm/drm_shmem_helper.ko"
    "kernel/drivers/gpu/drm/virtio/virtio-gpu.ko"
    "kernel/lib/crc16.ko"
    "kernel/fs/mbcache.ko"
    "kernel/fs/jbd2/jbd2.ko"
    "kernel/fs/ext4/ext4.ko"
)

# Also include any additional drm* and fb* modules present under $KVER.
ARCHIVE_ENTRIES=()
for rel in "${MOD_REL_LIST[@]}"; do
    base="lib/modules/$KVER/$rel"
    found=""
    for cand in "$base" "$base.gz" "$base.zst"; do
        if grep -Fxq "$cand" "$APK_MOD_LIST"; then
            found="$cand"
            break
        fi
    done
    if [[ -z "$found" ]]; then
        echo "ERROR: required kernel module missing from APK: $base(.gz/.zst)" >&2
        exit 1
    fi
    ARCHIVE_ENTRIES+=("$found")
done

while IFS= read -r entry; do
    case "$entry" in
        "lib/modules/$KVER/kernel/drivers/gpu/drm/"*.ko* | \
        "lib/modules/$KVER/kernel/drivers/video/fbdev/"*.ko* | \
        "lib/modules/$KVER/modules.dep" | \
        "lib/modules/$KVER/modules.builtin")
            ARCHIVE_ENTRIES+=("$entry")
            ;;
    esac
done < "$APK_MOD_LIST"

mapfile -t UNIQUE_ENTRIES < <(printf '%s\n' "${ARCHIVE_ENTRIES[@]}" | sort -u)

tar --warning=no-unknown-keyword -xzf "$APK_PATH" -C "$STAGE_DIR" "${UNIQUE_ENTRIES[@]}"

# Decompress any .ko.gz / .ko.zst modules so busybox insmod loads them cleanly.
while IFS= read -r -d '' gzmod; do
    gzip -df "$gzmod"
done < <(find "$STAGE_DIR/lib/modules/$KVER" -type f -name '*.ko.gz' -print0)

while IFS= read -r -d '' zstmod; do
    zstd -df --rm "$zstmod"
done < <(find "$STAGE_DIR/lib/modules/$KVER" -type f -name '*.ko.zst' -print0)

MOD_COUNT="$(find "$STAGE_DIR/lib/modules/$KVER" -type f -name '*.ko' | wc -l)"
echo "==> Staged $MOD_COUNT decompressed .ko modules for $KVER"
for check in \
    "kernel/drivers/input/evdev.ko" \
    "kernel/drivers/block/virtio_blk.ko" \
    "kernel/drivers/virtio/virtio_input.ko" \
    "kernel/drivers/gpu/drm/virtio/virtio-gpu.ko"
do
    [[ -f "$STAGE_DIR/lib/modules/$KVER/$check" ]] || {
        echo "ERROR: decompressed module missing: $check" >&2
        exit 1
    }
done

echo "==> Packing newc cpio.gz overlay..."
(
    cd "$STAGE_DIR"
    find . -mindepth 1 | sort | cpio -H newc --owner=0:0 -o --quiet | gzip -9 > "$OVERLAY_GZ"
)

cat "$BASE_INITRAMFS" "$OVERLAY_GZ" > "$OUT_INITRAMFS"

echo "==> Built $OUT_INITRAMFS"
ls -lh "$OUT_KERNEL" "$BASE_INITRAMFS" "$OVERLAY_GZ" "$OUT_INITRAMFS"
