#!/usr/bin/env python3
"""Check the draft's complete download matrix against GitHub's upload digests."""

import json
from pathlib import Path
import re
import sys


UNIX_TARGETS = ("x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu", "aarch64-apple-darwin")
WINDOWS_TARGETS = ("x86_64-pc-windows-msvc", "aarch64-pc-windows-msvc")
SHA256 = re.compile(r"[a-f0-9]{64}")


def check(tag: str, release: dict, checksums: Path) -> None:
    if release["isDraft"] is not True:
        raise ValueError("Expected a draft release")
    version = tag.removeprefix("v")
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+(?:-[a-zA-Z0-9.-]+)?", version):
        raise ValueError(f"Invalid release version: {tag}")
    # Match the release workflow's Linux packaging names for prerelease tags.
    base, _, prerelease = version.partition("-")
    distro_version = f"{base}~{prerelease}" if prerelease else base
    arch_version = f"{base}.{prerelease.replace('-', '.')}" if prerelease else base
    packages = [
        *(f"shob-{target}.tar.gz" for target in UNIX_TARGETS),
        *(f"shob-{target}.{ext}" for target in WINDOWS_TARGETS for ext in ("zip", "exe")),
        "shob-x86_64-pc-windows-msvc.msi",
        f"shob_{distro_version}_amd64.deb",
        f"shob-{distro_version}-1.x86_64.rpm",
        f"shob-{arch_version}-1-x86_64.pkg.tar.zst",
        f"shob-{version}-x86_64.AppImage",
    ]
    required = [
        *packages,
        *(f"{name}.sha256" for name in packages),
        *(f"shob-{target}.cleanup.gz" for target in (*UNIX_TARGETS, *WINDOWS_TARGETS)),
    ]
    assets = {asset["name"]: asset for asset in release["assets"]}
    for name in required:
        asset = assets.get(name)
        if not asset or asset["state"] != "uploaded" or asset["size"] <= 0:
            raise ValueError(f"Missing or incomplete release asset: {name}")
        digest = asset.get("digest") or ""
        if not digest.startswith("sha256:") or not SHA256.fullmatch(digest.removeprefix("sha256:")):
            raise ValueError(f"Missing SHA-256 upload digest: {name}")
    for name in packages:
        checksum = (checksums / f"{name}.sha256").read_text(encoding="ascii").strip()
        digest = assets[name]["digest"].removeprefix("sha256:")
        if checksum.split(maxsplit=1) not in ([digest, name], [digest, f"*{name}"]):
            raise ValueError(f"Published checksum disagrees with GitHub's SHA-256 digest: {name}")
    print(f"Verified {len(required)} required assets for {tag}, including {len(packages)} package checksums.")


if __name__ == "__main__":
    tag, manifest, directory = sys.argv[1:]
    check(tag, json.loads(Path(manifest).read_text(encoding="utf-8")), Path(directory))
