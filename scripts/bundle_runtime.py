#!/usr/bin/env python3
"""Download and strip Android Emulator (ARMel headless + SwiftShader) and ADB into runtime/.

Usage (CI download mode):
    python3 scripts/bundle_runtime.py \
        --out-dir dist/wizard-linux-x86_64/runtime \
        --emu-os linux \
        --emu-arch x64 \
        --pt-os linux \
        --qemu-subdir linux-x86_64 \
        --qemu-bin qemu-system-armel-headless

Usage (local SDK staging test):
    python3 scripts/bundle_runtime.py \
        --out-dir /dev/shm/wizard-rt-test \
        --emu-os linux \
        --qemu-subdir linux-x86_64 \
        --qemu-bin qemu-system-armel-headless \
        --from-sdk /mnt/Files/Android/sdk
"""

from __future__ import annotations

import argparse
import os
from pathlib import Path, PurePosixPath
import shutil
import stat
import sys
import tempfile
import urllib.request
import xml.etree.ElementTree as ET
import zipfile

REPO_BASE_URL = "https://dl.google.com/android/repository/"
REPO_XML_URL = REPO_BASE_URL + "repository2-3.xml"

FALLBACK_EMULATOR_ARCHIVES = {
    ("linux", "x64"): "emulator-linux_x64-16970787.zip",
    ("windows", "x64"): "emulator-windows_x64-16970787.zip",
    ("macosx", "aarch64"): "emulator-darwin_aarch64-16970787.zip",
    ("macosx", "x64"): "emulator-darwin_x64-16970787.zip",
}

EMULATOR_META_FILES = {
    "emulator/LICENSE",
    "emulator/NOTICE.txt",
    "emulator/source.properties",
    "emulator/android-info.txt",
}

PLATFORM_TOOLS_FILES = {
    "platform-tools/adb",
    "platform-tools/adb.exe",
    "platform-tools/AdbWinApi.dll",
    "platform-tools/AdbWinUsbApi.dll",
    "platform-tools/NOTICE.txt",
}


def should_include_emulator_entry(
    rel_posix: str,
    emu_os: str,
    qemu_subdir: str,
    qemu_bin: str,
) -> bool:
    """Return True if a normalized POSIX path inside `emulator/` should be kept."""
    if not rel_posix or rel_posix.endswith("/"):
        return False

    parts = PurePosixPath(rel_posix).parts
    if not parts or parts[0] != "emulator" or ".." in parts:
        return False

    if rel_posix in EMULATOR_META_FILES:
        return True

    target_qemu = f"emulator/qemu/{qemu_subdir}/{qemu_bin}"
    if rel_posix == target_qemu:
        return True

    # Keep hardware/bios/ini/config files under emulator/lib/, dropping build-time artifacts.
    if rel_posix.startswith("emulator/lib/"):
        if rel_posix.startswith("emulator/lib/cmake/") or rel_posix.startswith("emulator/lib/pkgconfig/"):
            return False
        if rel_posix.endswith(".proto") or rel_posix == "emulator/lib/libflatbuffers.a":
            return False
        return True

    # Keep top-level runtime libs and required GPU backends under emulator/lib64/.
    if rel_posix.startswith("emulator/lib64/"):
        # Always drop Qt (~282 MB) since WIZard launches strictly with -no-window.
        if rel_posix.startswith("emulator/lib64/qt/"):
            return False
        # On Linux and Windows, keep SwiftShader and drop unused ANGLE/Mesa/Vulkan backends.
        # On macOS, keep ANGLE/MoltenVK/SwiftShader intact.
        if emu_os in ("linux", "windows"):
            for skipped_dir in (
                "emulator/lib64/gles_mesa/",
                "emulator/lib64/gles_angle/",
                "emulator/lib64/vulkan/",
            ):
                if rel_posix.startswith(skipped_dir):
                    return False
        return True

    return False


def should_include_platform_tools_entry(rel_posix: str) -> bool:
    """Return True if a normalized POSIX path inside `platform-tools/` should be kept."""
    return rel_posix in PLATFORM_TOOLS_FILES


def resolve_emulator_url(emu_os: str, emu_arch: str) -> str:
    """Resolve the latest channel-0 Android Emulator archive URL from Google's repo XML."""
    try:
        req = urllib.request.Request(REPO_XML_URL, headers={"User-Agent": "wizard-release-bundler/1.0"})
        with urllib.request.urlopen(req, timeout=30) as resp:
            xml_bytes = resp.read()
        root = ET.fromstring(xml_bytes)

        candidates: list[tuple[tuple[int, ...], str]] = []
        for pkg in root.findall("remotePackage"):
            if pkg.attrib.get("path") != "emulator":
                continue
            ch = pkg.find("channelRef")
            if ch is None or ch.attrib.get("ref") != "channel-0":
                continue
            rev = pkg.find("revision")
            rev_tuple: tuple[int, ...] = (0,)
            if rev is not None:
                nums = []
                for field in ("major", "minor", "micro", "preview"):
                    val = rev.findtext(field)
                    if val is not None and val.isdigit():
                        nums.append(int(val))
                if nums:
                    rev_tuple = tuple(nums)

            for archive in pkg.findall(".//archive"):
                host_os = archive.findtext("host-os")
                host_arch = archive.findtext("host-arch")
                archive_file = archive.findtext("complete/url")
                if host_os == emu_os and host_arch == emu_arch and archive_file:
                    candidates.append((rev_tuple, archive_file))

        if candidates:
            candidates.sort(key=lambda item: item[0], reverse=True)
            best_rev, best_file = candidates[0]
            url = best_file if best_file.startswith("http") else REPO_BASE_URL + best_file
            print(f"Resolved emulator {'.'.join(map(str, best_rev))} for {emu_os}/{emu_arch}: {url}")
            return url
    except Exception as exc:
        print(f"Warning: failed querying {REPO_XML_URL}: {exc}", file=sys.stderr)

    fallback = FALLBACK_EMULATOR_ARCHIVES.get((emu_os, emu_arch))
    if not fallback:
        raise RuntimeError(f"No fallback emulator archive known for {emu_os}/{emu_arch}")
    url = REPO_BASE_URL + fallback
    print(f"Using fallback emulator archive for {emu_os}/{emu_arch}: {url}")
    return url


def download_file(url: str, dest: Path) -> None:
    print(f"Downloading {url} -> {dest}")
    req = urllib.request.Request(url, headers={"User-Agent": "wizard-release-bundler/1.0"})
    with urllib.request.urlopen(req, timeout=180) as resp, dest.open("wb") as out:
        shutil.copyfileobj(resp, out, length=1024 * 1024)
    size_mb = dest.stat().st_size / (1024 * 1024)
    print(f"  Downloaded {size_mb:.1f} MiB")


def safe_dest_path(out_dir: Path, rel_posix: str) -> Path:
    parts = PurePosixPath(rel_posix).parts
    if not parts or any(p in ("", ".", "..") for p in parts):
        raise ValueError(f"Refusing unsafe archive path: {rel_posix}")
    dest = (out_dir.joinpath(*parts)).resolve()
    root = out_dir.resolve()
    if root not in dest.parents and dest != root:
        raise ValueError(f"Archive path escapes output directory: {rel_posix}")
    return dest


def extract_filtered_zip(
    zip_path: Path,
    out_dir: Path,
    predicate,
    executable_names: set[str],
) -> tuple[int, int]:
    """Extract matching entries from a zip, preserving POSIX symlinks and executable bits."""
    extracted = 0
    total_bytes = 0
    with zipfile.ZipFile(zip_path, "r") as zf:
        for info in zf.infolist():
            rel_posix = info.filename.replace("\\", "/").lstrip("./")
            if not predicate(rel_posix):
                continue

            dest = safe_dest_path(out_dir, rel_posix)
            dest.parent.mkdir(parents=True, exist_ok=True)
            if dest.exists() or dest.is_symlink():
                dest.unlink()

            unix_mode = (info.external_attr >> 16) & 0o177777
            is_symlink = stat.S_ISLNK(unix_mode)

            if is_symlink and os.name != "nt":
                target = zf.read(info).decode("utf-8")
                os.symlink(target, dest)
                extracted += 1
                continue

            with zf.open(info, "r") as src, dest.open("wb") as dst:
                shutil.copyfileobj(src, dst, length=512 * 1024)

            file_bytes = dest.stat().st_size
            total_bytes += file_bytes
            extracted += 1

            if os.name != "nt":
                perm = unix_mode & 0o777
                basename = PurePosixPath(rel_posix).name
                if basename in executable_names:
                    os.chmod(dest, (perm or 0o755) | 0o111)
                elif basename.endswith((".so", ".dylib")) or ".so." in basename:
                    os.chmod(dest, (perm or 0o755) | 0o555)
                elif perm:
                    os.chmod(dest, perm)
                else:
                    os.chmod(dest, 0o644)

    return extracted, total_bytes


def copy_filtered_sdk(
    sdk_root: Path,
    out_dir: Path,
    emu_os: str,
    qemu_subdir: str,
    qemu_bin: str,
) -> tuple[int, int]:
    """Copy filtered emulator + platform-tools files from an existing local Android SDK."""
    extracted = 0
    total_bytes = 0
    exec_names = {qemu_bin, "adb", "adb.exe"}

    for top in ("emulator", "platform-tools"):
        src_top = sdk_root / top
        if not src_top.is_dir():
            raise FileNotFoundError(f"Missing {src_top}")

        for dirpath, dirnames, filenames in os.walk(src_top, followlinks=False):
            dp = Path(dirpath)
            # Prune huge skipped directories early.
            if dp == src_top / "lib64":
                skip = {"qt"}
                if emu_os in ("linux", "windows"):
                    skip |= {"gles_mesa", "gles_angle", "vulkan"}
                dirnames[:] = [d for d in dirnames if d not in skip]
            elif dp == src_top / "lib":
                dirnames[:] = [d for d in dirnames if d not in {"cmake", "pkgconfig"}]

            for name in filenames:
                src = dp / name
                rel_posix = src.relative_to(sdk_root).as_posix()
                if top == "emulator":
                    keep = should_include_emulator_entry(rel_posix, emu_os, qemu_subdir, qemu_bin)
                else:
                    keep = should_include_platform_tools_entry(rel_posix)
                if not keep:
                    continue

                dest = safe_dest_path(out_dir, rel_posix)
                dest.parent.mkdir(parents=True, exist_ok=True)
                if dest.exists() or dest.is_symlink():
                    dest.unlink()

                if src.is_symlink() and os.name != "nt":
                    os.symlink(os.readlink(src), dest)
                    extracted += 1
                    continue

                shutil.copy2(src, dest)
                total_bytes += dest.stat().st_size
                extracted += 1

                if os.name != "nt":
                    if name in exec_names:
                        os.chmod(dest, dest.stat().st_mode | 0o111)
                    elif name.endswith((".so", ".dylib")) or ".so." in name:
                        os.chmod(dest, dest.stat().st_mode | 0o555)

    return extracted, total_bytes


def verify_staged_layout(out_dir: Path, qemu_subdir: str, qemu_bin: str) -> None:
    expected_qemu = out_dir / "emulator" / "qemu" / qemu_subdir / qemu_bin
    expected_adb = out_dir / "platform-tools" / ("adb.exe" if qemu_bin.endswith(".exe") else "adb")
    expected_swift = out_dir / "emulator" / "lib64" / "gles_swiftshader"

    for label, path in [
        ("qemu binary", expected_qemu),
        ("adb binary", expected_adb),
        ("SwiftShader directory", expected_swift),
    ]:
        if not path.exists():
            raise RuntimeError(f"Expected {label} missing after bundling: {path}")


def main() -> int:
    parser = argparse.ArgumentParser(description="Bundle stripped Android Emulator + ADB runtime.")
    parser.add_argument("--out-dir", required=True, type=Path, help="Output runtime directory")
    parser.add_argument("--emu-os", required=True, choices=("linux", "windows", "macosx"))
    parser.add_argument("--emu-arch", default="x64", choices=("x64", "aarch64"))
    parser.add_argument("--pt-os", default="linux", choices=("linux", "windows", "darwin"))
    parser.add_argument("--qemu-subdir", required=True, help="e.g. linux-x86_64, windows-x86_64, darwin-aarch64")
    parser.add_argument("--qemu-bin", required=True, help="e.g. qemu-system-armel-headless(.exe)")
    parser.add_argument("--from-sdk", type=Path, default=None, help="Copy from local SDK instead of downloading")
    args = parser.parse_args()

    out_dir = args.out_dir.resolve()
    for sub in ("emulator", "platform-tools"):
        target = out_dir / sub
        if target.exists():
            shutil.rmtree(target)
    out_dir.mkdir(parents=True, exist_ok=True)

    if args.from_sdk is not None:
        sdk_root = args.from_sdk.resolve()
        print(f"Staging stripped runtime from local SDK: {sdk_root} -> {out_dir}")
        count, nbytes = copy_filtered_sdk(
            sdk_root=sdk_root,
            out_dir=out_dir,
            emu_os=args.emu_os,
            qemu_subdir=args.qemu_subdir,
            qemu_bin=args.qemu_bin,
        )
        print(f"Staged {count} files ({nbytes / (1024 * 1024):.1f} MiB uncompressed)")
    else:
        emu_url = resolve_emulator_url(args.emu_os, args.emu_arch)
        pt_url = f"{REPO_BASE_URL}platform-tools-latest-{args.pt_os}.zip"
        exec_names = {args.qemu_bin, "adb", "adb.exe"}

        with tempfile.TemporaryDirectory(prefix="wizard-rt-dl-") as tmp:
            tmp_dir = Path(tmp)
            emu_zip = tmp_dir / "emulator.zip"
            pt_zip = tmp_dir / "platform-tools.zip"

            download_file(emu_url, emu_zip)
            download_file(pt_url, pt_zip)

            emu_count, emu_bytes = extract_filtered_zip(
                emu_zip,
                out_dir,
                lambda p: should_include_emulator_entry(p, args.emu_os, args.qemu_subdir, args.qemu_bin),
                exec_names,
            )
            pt_count, pt_bytes = extract_filtered_zip(
                pt_zip,
                out_dir,
                should_include_platform_tools_entry,
                exec_names,
            )
            total_mib = (emu_bytes + pt_bytes) / (1024 * 1024)
            print(
                f"Extracted {emu_count} emulator files ({emu_bytes / (1024 * 1024):.1f} MiB) + "
                f"{pt_count} platform-tools files ({pt_bytes / (1024 * 1024):.1f} MiB) = "
                f"{total_mib:.1f} MiB uncompressed"
            )

    verify_staged_layout(out_dir, args.qemu_subdir, args.qemu_bin)
    print(f"Verified staged runtime layout at {out_dir}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
