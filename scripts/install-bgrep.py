"""Install a verified bgrep release for Shob, without modifying the shell PATH."""
import hashlib
import io
from pathlib import Path
import platform
import subprocess
import sys
import tarfile
import zipfile

VERSION = "0.1.7"
CHECKSUMS = {
    "linux-x86_64": "586cddd2dbc54117ced66a79bc00991a5af8ebf37966ae2d01c52ecd222769fe",
    "linux-x86_64-baseline": "a90b04b757c5e06066c7af1ce5783b796010681f3ec817fd2c4b42e4e2b57d59",
    "linux-arm64": "43a42d64d1d865c31e8c68d7f28cbd7e5e68468a47aa822eaf2ba8f5c8079907",
    "macos-arm64": "703ec8375514d3df9766e55b6d1fb4808be2fe4a436f2adfa0be6fab77621880",
    "windows-x86_64": "3b605dbf4b978b3103d4e05b08bbd99ee5a716c74cdace4392500c1c24a27502",
}


def main():
    system = platform.system().lower().replace("darwin", "macos")
    arch = platform.machine().lower().replace("amd64", "x86_64").replace("aarch64", "arm64")
    if system == "windows" and arch == "arm64":
        arch = "x86_64"  # Windows 11 x64 emulation
    target = f"{system}-{arch}"
    if target == "linux-x86_64" and "--baseline" in sys.argv:
        target += "-baseline"
    if target not in CHECKSUMS:
        sys.exit(f"No pinned release for {target}; set SHOB_BGREP_BIN manually.")
    windows = system == "windows"
    name = "bgrep.exe" if windows else "bgrep"
    suffix = "zip" if windows else "tar.gz"
    url = f"https://blood-lang.org/releases/bgrep/v{VERSION}/bgrep-{VERSION}-{target}.{suffix}"
    archive = subprocess.check_output([
        "curl", "-fsSL", "--proto", "=https", "--max-time", "30", "--max-filesize", "8388608", url
    ])
    if hashlib.sha256(archive).hexdigest() != CHECKSUMS[target]:
        sys.exit("bgrep checksum mismatch")
    if windows:
        with zipfile.ZipFile(io.BytesIO(archive)) as package:
            binary = package.read(name)
    else:
        with tarfile.open(fileobj=io.BytesIO(archive), mode="r:gz") as package:
            binary = package.extractfile(name).read()
    dest = Path.home() / ".local" / "bin" / name
    dest.parent.mkdir(parents=True, exist_ok=True)
    if dest.is_file() and dest.stat().st_size == len(binary) and dest.read_bytes() == binary:
        print(f"Already installed: {dest}")
        return
    with dest.open("xb") as output:
        output.write(binary)
    dest.chmod(0o755)
    print(f"Installed bgrep {VERSION}: {dest}")


if __name__ == "__main__":
    main()
