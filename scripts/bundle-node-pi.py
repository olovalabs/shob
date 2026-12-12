#!/usr/bin/env python3
"""Build the locked, relocatable Pi + Node payload for a native Shob runner."""
import argparse
import hashlib
import json
import lzma
import os
from pathlib import Path
import platform
import shutil
import subprocess
import tarfile
import tempfile
import urllib.request
import zipfile

PI = "1.10.0"
NODE = "22.24.0"
PI_ASSETS = {
    "package.json": "a0096b702ef6f9a6819a015860ad40e6dab24c100bd94a0f7b0f5a3f26bc5897",
    "package-lock.json": "2f250ebb39c2aeaff2e9bca4f448ef20b9f12bb15e823d62b73b327661584e2e",
}
NODE_ASSETS = {
    ("Linux", "x64"): ("linux-x64.tar.xz", "d97f6cf3dcda8aac8401ffc168b0e6b6debb387a10816752e40e4bc88de33fa2"),
    ("Linux", "arm64"): ("linux-arm64.tar.xz", "2c80687029b236cb3db838be270e061391b6cee0bf32ac9aa303a3f15c405152"),
    ("Darwin", "x64"): ("darwin-x64.tar.xz", "69056ebc84cffca68420333923a49f5add99040b42d3245d72d55f21b0f09322"),
    ("Darwin", "arm64"): ("darwin-arm64.tar.xz", "f9ae3f7a1f6b2824904a30a5c9bb0b9cd9ef0d8fbc1f1c9545adaa5bc8f071b8"),
    ("Windows", "x64"): ("win-x64.zip", "4263b6f719b291ceec663d4416100e745429f3981e76eb97d362409e635e3366"),
    ("Windows", "arm64"): ("win-arm64.zip", "05f458a6f16a9f035b1ee8e007416892b081fc3e3ce89f8f60feba99a8efae61"),
}


def fetch(url, digest, dest, cache):
    cached = cache / dest.name if cache else None
    if cached is not None and cached.is_file():
        shutil.copyfile(cached, dest)
    else:
        with urllib.request.urlopen(url, timeout=120) as src, dest.open("wb") as out:
            if not src.geturl().startswith("https://"):
                raise ValueError("Artifact URL redirected away from HTTPS")
            shutil.copyfileobj(src, out)
    with dest.open("rb") as src:
        if hashlib.file_digest(src, "sha256").hexdigest() != digest:
            raise ValueError(f"SHA-256 mismatch: {dest.name}")


def extract_node(archive, output, windows):
    prefix = archive.name.split(".zip" if windows else ".tar.xz")[0]
    names = {"node.exe" if windows else "bin/node": "node.exe" if windows else "node",
             "LICENSE": "NODE-LICENSE"}
    if windows:
        with zipfile.ZipFile(archive) as src:
            for name, dest in names.items():
                with src.open(f"{prefix}/{name}") as part, (output / dest).open("wb") as out:
                    shutil.copyfileobj(part, out)
    else:
        with tarfile.open(archive, "r:xz") as src:
            for name, dest in names.items():
                member = src.getmember(f"{prefix}/{name}")
                if not member.isfile():
                    raise ValueError(f"Expected regular Node release file: {name}")
                with src.extractfile(member) as part, (output / dest).open("wb") as out:
                    shutil.copyfileobj(part, out)
        (output / "node").chmod(0o755)


def strip_extras(root):
    modules = root / "node_modules"
    pi = modules / "@earendil-works/pi-coding-agent"
    for path in (pi / "examples", modules / ".bin"):
        if path.is_dir():
            shutil.rmtree(path)
    # Pi links to these from its authentication guidance or Code Mode tool.
    runtime_docs = {"providers.md", "models.md", "codemode.md"}
    docs = pi / "docs"
    if docs.is_dir():
        for path in docs.iterdir():
            if path.name not in runtime_docs:
                if path.is_dir():
                    shutil.rmtree(path)
                else:
                    path.unlink()

    build_only_suffixes = (".map", ".d.ts", ".d.mts", ".d.cts", ".tsbuildinfo")
    for path in modules.rglob("*"):
        if path.is_file() and path.name.lower().endswith(build_only_suffixes):
            path.unlink()

    license_names = ("license", "licence", "copying", "copyright", "notice", "authors", "patents")
    packages = json.loads((root / "package-lock.json").read_text(encoding="utf-8"))["packages"]
    for location in packages:
        if not location.startswith("node_modules/"):
            continue
        package = root / location
        metadata = package / "package.json"
        if package == pi or not metadata.is_file():
            continue
        files = [f for f in package.iterdir() if f.is_file()]
        # Keep the README when it may be the only place terms or notices appear.
        license_field = str(json.loads(metadata.read_text(encoding="utf-8")).get("license", "")).lower()
        if ("readme" not in license_field and "changelog" not in license_field
                and any(f.name.lower().startswith(("license", "licence", "copying")) for f in files)):
            for path in files:
                if path.name.lower().startswith(("readme", "changelog")):
                    path.unlink()

    # These locked SDK versions ship original source plus compiled JS. Keep the
    # compiled Node entry points, including both CommonJS and ESM.
    compiled_sdks = {"openai": "7.59.0", "@anthropic-ai/sdk": "0.129.0"}
    for name, version in compiled_sdks.items():
        package = modules / name
        metadata = package / "package.json"
        source = package / "src"
        if (metadata.is_file() and source.is_dir()
                and json.loads(metadata.read_text(encoding="utf-8")).get("version") == version):
            # Some vendored notices only exist under src; retain their paths.
            directories = []
            for path in source.rglob("*"):
                if path.is_dir():
                    directories.append(path)
                elif not path.name.lower().startswith((*license_names, "readme")):
                    path.unlink()
            for path in sorted(directories, key=lambda path: len(path.parts), reverse=True):
                if not any(path.iterdir()):
                    path.rmdir()

    (modules / ".package-lock.json").unlink(missing_ok=True)


def tar_payload(src, dest, x86):
    filters = [{"id": lzma.FILTER_LZMA2, "preset": 6}]
    if x86:
        filters.insert(0, {"id": lzma.FILTER_X86})
    with lzma.open(dest, "wb", filters=filters) as encoded, tarfile.open(
        fileobj=encoded, mode="w|", format=tarfile.PAX_FORMAT
    ) as out:
        def add(path):
            if path.is_symlink() or not (path.is_dir() or path.is_file()):
                raise ValueError(f"Unexpected file in bundled runtime: {path}")
            name = "pi" if path == src else "pi/" + path.relative_to(src).as_posix()
            info = out.gettarinfo(str(path), name)
            info.uid = info.gid = info.mtime = 0
            info.uname = info.gname = ""
            info.mode = 0o755 if path.is_dir() or info.mode & 0o100 else 0o644
            if path.is_file():
                with path.open("rb") as f:
                    out.addfile(info, f)
            else:
                out.addfile(info)
                for child in sorted(path.iterdir()):
                    add(child)
        add(src)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--target", required=True, help="Native Rust target triple for the release")
    parser.add_argument("--cache", type=Path, help="Optional directory of pinned downloads")
    args = parser.parse_args()
    os_name = platform.system()
    arch = {"x86_64": "x64", "amd64": "x64", "arm64": "arm64", "aarch64": "arm64"}[
        platform.machine().lower()
    ]
    target_arch = {"x64": "x86_64", "arm64": "aarch64"}[arch]
    target_os = {"Linux": "unknown-linux-gnu", "Darwin": "apple-darwin", "Windows": "pc-windows-msvc"}[os_name]
    if args.target != f"{target_arch}-{target_os}":
        raise ValueError(f"Pi uses native dependencies: {args.target} cannot be packed on {os_name}/{arch}")
    suffix, digest = NODE_ASSETS[os_name, arch]
    windows = os_name == "Windows"
    with tempfile.TemporaryDirectory(prefix="shob-pi-") as tmp:
        stage = Path(tmp)
        payload = stage / "payload"
        payload.mkdir()
        archive = stage / f"node-v{NODE}-{suffix}"
        fetch(f"https://nodejs.org/dist/v{NODE}/{archive.name}", digest, archive, args.cache)
        extract_node(archive, payload, windows)
        # Keep the vendor signatures intact on Windows and macOS.
        if os_name == "Linux":
            subprocess.run(["strip", "--strip-unneeded", payload / "node"], check=True)
        for name, expected in PI_ASSETS.items():
            url = f"https://github.com/earendil-works/pi/releases/download/v{PI}/pi-coding-agent-install-{name}"
            fetch(url, expected, payload / name, args.cache)
        # Use a trusted build-time npm; no lifecycle scripts from dependency packages.
        npm = shutil.which("npm.cmd" if windows else "npm")
        if npm is None:
            raise RuntimeError("Install npm before building the bundled Pi payload")
        subprocess.run([npm, "ci", "--omit=dev", "--ignore-scripts", "--no-audit", "--no-fund"],
                       cwd=payload, check=True)
        strip_extras(payload)
        env = os.environ.copy()
        for key in ("NODE_OPTIONS", "NODE_PATH"):
            env.pop(key, None)
        env["PI_CODING_AGENT_DIR"] = str(stage / "pi-home")
        env["PI_SKIP_VERSION_CHECK"] = "1"
        version = subprocess.check_output([
            payload / ("node.exe" if windows else "node"),
            payload / "node_modules/@earendil-works/pi-coding-agent/dist/bundle/cli.js",
            "--version",
        ], cwd=stage, env=env, text=True, timeout=30).strip()
        if version != PI:
            raise ValueError(f"Packaged Pi returned {version!r}, expected {PI!r}")
        args.output.parent.mkdir(parents=True, exist_ok=True)
        tar_payload(payload, args.output, arch == "x64")
        print(f"Pi {PI} + Node {NODE} ({os_name}/{arch}): {args.output.stat().st_size:,} compressed bytes")


if __name__ == "__main__":
    main()
