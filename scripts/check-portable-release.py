#!/usr/bin/env python3
"""Verify the exact Bun-free Shob executable in a portable tarball or ZIP."""

from contextlib import closing
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tarfile
import tempfile
import zipfile


def check(binary, scratch):
    agent = scratch / "agent"
    agent.mkdir()
    provider = {"api": "openai-completions", "apiKey": "loopback",
                "baseUrl": "http://127.0.0.1:1/v1",
                "models": [{"id": "fixture", "name": "Local fixture"}]}
    (agent / "models.json").write_text(json.dumps({"providers": {"bench": provider}}), encoding="utf-8")
    env = {key: os.environ[key] for key in ("SYSTEMROOT", "WINDIR") if key in os.environ}
    data = str(scratch)
    env.update(SHOB_DATA_DIR=data, SHOB_DISABLE_RESTORE="1", PATH="", HOME=data,
               USERPROFILE=data, TMPDIR=data, TMP=data, TEMP=data, SHOB_CODING_AGENT_DIR=str(agent))

    def run(*args, **kwargs):
        return subprocess.check_output([binary, *args], cwd=data, env=env,
                                       encoding="utf-8", timeout=60, **kwargs)

    assert run("--verify-shob-runtime", "version").strip().startswith("shob-rust/")
    rpc = run("--verify-shob-runtime", "rpc", input='{"id":"smoke","type":"get_state"}\n')
    state = next(message for message in map(json.loads, rpc.splitlines()) if message.get("id") == "smoke")
    assert state["success"] and state["data"]["model"]["id"] == "fixture", state
    source = agent / "agent.db"
    with closing(sqlite3.connect(source)) as db, db:
        db.execute("""CREATE TABLE auth_credentials (
            id INTEGER PRIMARY KEY, provider TEXT, credential_type TEXT,
            data TEXT, salt TEXT, disabled_cause TEXT)""")
        db.execute("INSERT INTO auth_credentials VALUES (1, 'bench', 'api_key', ?, NULL, NULL)",
                   (json.dumps({"key": "sk-smoke-fixture"}),))
    result = run("import-agent-credentials", source, agent)
    assert json.loads(result)["imported"] == 1 and (agent / "auth.json").is_file(), result
    denied = subprocess.run([binary, "tui"], cwd=data, env=env, stdin=subprocess.DEVNULL,
                            capture_output=True, text=True, timeout=15)
    assert denied.returncode != 0 and "desktop-only" in denied.stderr, denied


def main():
    if len(sys.argv) != 3:
        raise SystemExit("Usage: check-portable-release.py ARCHIVE TARGET")
    archive = Path(sys.argv[1]).resolve(strict=True)
    target = sys.argv[2]
    checksum = archive.with_name(archive.name + ".sha256").read_text(encoding="ascii").split()[0]
    with archive.open("rb") as data:
        assert hashlib.file_digest(data, "sha256").hexdigest() == checksum, archive.name
    member = f"shob-{target}/shob" + (".exe" if os.name == "nt" else "")
    with tempfile.TemporaryDirectory(prefix="shob-portable-") as directory:
        scratch = Path(directory).resolve()
        if archive.suffix == ".zip":
            with zipfile.ZipFile(archive) as package:
                assert package.namelist().count(member) == 1, member
                binary = Path(package.extract(member, scratch))
        else:
            with tarfile.open(archive) as package:
                assert sum(entry.name == member for entry in package) == 1, member
                entry = package.getmember(member)
                assert entry.isfile() and entry.mode & 0o100, entry
                package.extract(entry, scratch, filter="data")
                binary = scratch / member
        check(binary, scratch)
    print(f"{target}: archive checksum, bundled worker, offline RPC and credential import passed")


if __name__ == "__main__":
    main()
