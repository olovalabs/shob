#!/usr/bin/env python3
"""Exercise the standalone Rust agent against the desktop approval protocol."""

from contextlib import closing
from datetime import datetime, timezone
from http.server import ThreadingHTTPServer
import json
import os
from pathlib import Path
import queue
import runpy
import subprocess
import sys
import sqlite3
import tempfile
import threading
from urllib.parse import urlsplit
import uuid


class Worker:
    def __init__(self, binary, project, env, *args, model="fixture/fixture"):
        selector = ["--model", model] if model is not None else []
        self.process = subprocess.Popen(
            [binary, "rpc", *selector, *args],
            cwd=project, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            text=True, encoding="utf-8",
        )
        self.items = queue.Queue()
        self.reader = threading.Thread(target=self.read, daemon=True)
        self.reader.start()

    def __enter__(self):
        return self

    def __exit__(self, exc_type, *_):
        self.process.stdin.close()
        try:
            status = self.process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            self.process.kill()
            status = self.process.wait(timeout=5)
        self.reader.join(timeout=5)
        self.process.stdout.close()
        if exc_type is None:
            assert status == 0, f"Rust agent exited with status {status}"

    def read(self):
        try:
            for line in self.process.stdout:
                self.items.put(json.loads(line))
        finally:
            self.items.put(None)

    def send(self, kind, **fields):
        self.process.stdin.write(json.dumps({"type": kind, **fields}) + "\n")
        self.process.stdin.flush()

    def until(self, predicate):
        for _ in range(256):
            item = self.items.get(timeout=10)
            assert item is not None, "Rust worker closed the transport"
            if predicate(item):
                return item
        raise AssertionError("Expected Rust worker event did not arrive")

    def response(self, request):
        return self.until(lambda item: item["type"] == "response" and item["id"] == request)

    def host(self, action):
        def matches(item):
            return item["type"] == "extension_ui_request" and item.get("method") == "input"

        item = self.until(matches)
        assert item["title"] == "shob/native/v1", item
        payload = json.loads(item["placeholder"])
        assert payload["action"] == action, payload
        return item["id"], payload

    def answer(self, request, **reply):
        self.send("extension_ui_response", id=request, value=json.dumps(reply))

    def start(self, prompt, *, expect_success=True, level=None, **fields):
        self.send("prompt", id=prompt, message=prompt, **fields)
        request, _ = self.host("start")
        self.answer(request, value={"suffix": "", "thinkingRpc": True, "level": level, "planning": False})
        response = self.response(prompt)
        assert response["success"] == expect_success, response

    def settle(self, prompt, status):
        result = self.until(lambda item: item["type"] == "prompt_result")
        assert (result["id"], result["status"]) == (prompt, status), result
        self.until(lambda item: item["type"] == "session_settled")


def check_oauth_cancel(binary, project, env, provider, host, path, needs_input):
    with subprocess.Popen([binary, "providers"], cwd=project, env=env, stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, text=True, encoding="utf-8") as process:
        frames = queue.Queue()
        def read():
            for line in process.stdout:
                frames.put(json.loads(line))
            frames.put(None)
        thread = threading.Thread(target=read, daemon=True)
        thread.start()
        try:
            process.stdin.write(json.dumps({"action": "oauth", "provider": provider}) + "\n")
            process.stdin.flush()
            visited = prompted = False
            while not visited or (needs_input and not prompted):
                frame = frames.get(timeout=5)
                assert frame is not None and frame["type"] not in ("done", "failed"), provider
                if frame["type"] == "browser":
                    url = urlsplit(frame["url"])
                    assert (url.scheme, url.hostname, url.path) == ("https", host, path)
                    visited = True
                prompted |= frame["type"] == "prompt"
            process.stdin.close()
            while (frame := frames.get(timeout=5)) is not None:
                assert frame["type"] != "done", provider
                if frame["type"] == "failed":
                    break
            assert frame == {"type": "failed"}, provider
            assert process.wait(timeout=5) == 0
        finally:
            if process.poll() is None:
                process.kill()
                process.wait(timeout=5)
            thread.join(timeout=5)


def check_mcp(worker, project, fixture):
    server = project / "mcp-fixture.py"
    server.write_text('''import json
import sys

for line in sys.stdin:
    r = json.loads(line)
    if "id" not in r:
        continue
    method = r["method"]
    if method == "initialize":
        result = {"protocolVersion":r["params"]["protocolVersion"], "capabilities":{"tools":{}},
                  "serverInfo":{"name":"fixture","version":"1"}}
    elif method == "tools/list":
        result = {"tools":[{"name":"echo","inputSchema":{"type":"object"}}]}
    elif method == "tools/call":
        assert r["params"]["name"] == "echo"
        result = {"content":[{"type":"text","text":r["params"]["arguments"]["text"]}]}
    else:
        raise ValueError(method)
    print(json.dumps({"jsonrpc":"2.0","id":r["id"],"result":result}), flush=True)
''', encoding="utf-8")

    def manage(action, **params):
        worker.send("shob_manage", id="mcp", action=action, params=params)
        return worker.response("mcp")["data"]

    assert not manage("mcp")["rows"]
    added = manage("mcpAdd", id="fixture-mcp", scope="project", transport="stdio",
                   endpoint=sys.executable, extra=json.dumps([str(server)]))
    row, = added["rows"]
    assert row["status"] == "disconnected"
    assert "fault" in manage("mcpRemove", id="fixture-mcp", revision="stale")
    target = {"id": row["name"], "revision": row["revision"]}
    assert manage("mcpTest", **target)["rows"][0]["status"] == "disconnected"
    connected = manage("mcpConnect", **target)
    assert connected["rows"][0]["status"] == "connected" and connected["rows"][0]["tools"] == 1
    assert manage("mcpDiscover", **target, section="tools")["catalog"]["items"][0]["name"] == "echo"
    worker.start("native-mcp-call")
    request, payload = worker.host("before")
    assert payload["name"] == "shob_mcp" and payload["input"]["server"] == "fixture-mcp"
    worker.answer(request, value=None)
    worker.settle("native-mcp-call", "completed")
    assert any(
        message["role"] == "tool" and "mcp-fixture-result" in message["content"]
        for prompt, body in fixture.requests if prompt == "native-mcp-call" for message in body["messages"]
    )
    disabled = manage("mcpDisable", **target)
    row, = disabled["rows"]
    assert not row["enabled"] and row["status"] == "disconnected"
    assert "fault" in manage("mcpConnect", id=row["name"], revision=row["revision"])
    assert not manage("mcpRemove", id=row["name"], revision=row["revision"])["rows"]


def check_delegation(worker, project):
    worker.send("set_subagent_subscription", id="sub-events", level="events")
    assert worker.response("sub-events")["success"]
    for allow in (False, True):
        prompt = f"native-delegate-{'allow' if allow else 'deny'}"
        worker.start(prompt)
        approval, payload = worker.host("before")
        assert payload["name"] == "subagent" and not payload.get("agentId")
        worker.answer(approval, value=None)
        started = worker.until(lambda item: item["type"] == "subagent_lifecycle")["payload"]
        assert started["progress"]["status"] == "started", started
        approval, payload = worker.host("before")
        assert payload["name"] == "write" and payload["agentId"] == started["progress"]["id"], payload
        assert Path(payload["cwd"]).resolve() == project.resolve()
        assert payload["taskToolCallId"] == started["parentToolCallId"]
        worker.answer(approval, **({"value": None} if allow else {"error": "User denied this child write"}))
        finished = worker.until(lambda item: item["type"] == "subagent_lifecycle")["payload"]
        assert finished["progress"]["id"] == started["progress"]["id"], finished
        assert "scoped report" in finished["progress"]["resultText"], finished
        worker.settle(prompt, "completed")
        target = project / f"delegated-{prompt}.txt"
        assert target.exists() == allow
        if allow:
            assert target.read_text(encoding="utf-8") == "delegated fixture"


def pi_session(source, cwd, session_id):
    t = datetime.now(timezone.utc)
    stamp = t.isoformat(timespec="milliseconds")
    epoch = int(t.timestamp() * 1000)
    records = [
        {"type": "title", "v": 1, "title": "Retained conversation", "updatedAt": stamp, "pad": ""},
        {"type": "session", "version": 3, "id": session_id, "timestamp": stamp, "cwd": str(cwd)},
        {"type": "message", "id": "saved-user", "parentId": None, "timestamp": stamp,
         "message": {"role": "user", "content": [{"type": "text", "text": "saved before migration"}],
                     "timestamp": epoch}},
        {"type": "message", "id": "saved-assistant", "parentId": "saved-user", "timestamp": stamp,
         "message": {"role": "assistant", "content": [{"type": "text", "text": "retained answer"}],
                     "api": "openai-completions", "provider": "fixture", "model": "fixture",
                     "usage": {"input": 2, "output": 2, "cacheRead": 0, "cacheWrite": 0,
                               "totalTokens": 4, "cost": {"input": 0, "output": 0, "cacheRead": 0,
                                                         "cacheWrite": 0, "total": 0}},
                     "stopReason": "stop", "timestamp": epoch}},
    ]
    wire = "".join(json.dumps(row) + "\n" for row in records).encode()
    source.write_bytes(wire)
    return wire


def check(binary, root, api, fixture):
    project = root / "project"
    agent = root / "agent"
    project.mkdir()
    agent.mkdir()
    (agent / "models.json").write_text(json.dumps({"providers": {"fixture": {
        "api": "openai-completions", "apiKey": "test-only", "baseUrl": f"http://127.0.0.1:{api.server_port}/v1",
        "models": [{"id": "fixture", "name": "Fixture", "contextWindow": 32768, "maxTokens": 1024,
                    "input": ["text", "image"], "reasoning": False}],
    }}}), encoding="utf-8")
    (agent / "settings.json").write_text(json.dumps({
        "compaction": {"enabled": False, "keepRecentTokens": 24},
        "defaultProvider": "fixture", "defaultModel": "fixture",
    }), encoding="utf-8")
    env = {key: os.environ[key] for key in ("SYSTEMROOT", "WINDIR") if key in os.environ}
    env.update(HOME=str(root), USERPROFILE=str(root), TMPDIR=str(root), TEMP=str(root), TMP=str(root),
               SHOB_DATA_DIR=str(root), SHOB_CODING_AGENT_DIR=str(agent), NO_PROXY="127.0.0.1",
               HTTP_PROXY="http://127.0.0.1:1", HTTPS_PROXY="http://127.0.0.1:1", PATH="")
    provider_reply = subprocess.run([binary, "providers"], cwd=project, env=env,
                                    input='{"action":"catalog"}\n', capture_output=True,
                                    text=True, timeout=10, check=True)
    catalog = json.loads(provider_reply.stdout)
    assert catalog["type"] == "catalog", catalog
    for provider, host, path, needs_input in (
        ("cursor", "cursor.com", "/loginDeepControl", False),
        ("gitlab-duo", "gitlab.com", "/oauth/authorize", True),
        ("gitlab-duo-agent", "gitlab.com", "/oauth/authorize", True),
    ):
        check_oauth_cancel(binary, project, env, provider, host, path, needs_input)
    assert not (agent / "auth.json").exists()
    row = next(row for row in catalog["rows"] if row["provider"]["id"] == "fixture")
    assert row["provider"]["ready"] and row["models"] == [{"id": "fixture", "levels": []}], row
    def provider_action(action, **fields):
        response = subprocess.run([binary, "providers"], cwd=project, env=env,
                                  input=json.dumps({"action": action, **fields}) + "\n",
                                  capture_output=True, text=True, timeout=10, check=True)
        return json.loads(response.stdout)

    definition = {"name": "Custom fixture", "baseUrl": f"http://127.0.0.1:{api.server_port}/v1",
                  "api": "openai-completions", "authHeader": True,
                  "models": ["test-a", "test-b"], "fields": {"reasoning": False}}
    assert provider_action("add", provider="custom", definition=definition, key="!echo no") == {"type": "invalid_key"}
    assert provider_action("add", provider="custom", definition=definition, key="fixture-custom-key") == {"type": "done"}
    assert provider_action("add", provider="custom", definition=definition, key="fixture-replacement-key") == {"type": "model_error"}
    assert provider_action("update", provider="custom", models=["test-a", "missing"],
                           fields={"input": ["text", "image"]}) == {"type": "model_error"}
    assert provider_action("update", provider="custom", models=["test-b"],
                           fields={"input": ["text", "image"]}) == {"type": "done"}
    settings = json.loads((agent / "models.json").read_text(encoding="utf-8"))
    first, second = settings["providers"]["custom"]["models"]
    assert "input" not in first and second["input"] == ["text", "image"]
    assert "apiKey" not in settings["providers"]["custom"]

    reasoning = {"reasoning": True, "thinking": {
        "mode": "effort", "efforts": ["high", "max"],
        "effortMap": {"high": "vendor-high", "max": "vendor-max"}, "requiresEffort": False,
    }, "compat": {"thinkingFormat": "openai", "supportsReasoningEffort": True,
                  "reasoningDisableMode": "none-effort"}}
    assert provider_action("update", provider="custom", models=["test-a"],
                           fields=reasoning) == {"type": "done"}
    unsupported = {**reasoning, "compat": {"thinkingFormat": "qwen"}}
    assert provider_action("update", provider="custom", models=["test-a", "test-b"],
                           fields=unsupported) == {"type": "model_error"}
    catalog = provider_action("catalog")
    row = next(row for row in catalog["rows"] if row["provider"]["id"] == "custom")
    assert row["models"] == [{"id": "test-a", "levels": ["auto", "off", "high", "max"]},
                             {"id": "test-b", "levels": []}], row
    with Worker(binary, project, env, "--session-dir", root / "reasoning-session",
                model="custom/test-a") as worker:
        worker.until(lambda item: item["type"] == "ready")
        worker.send("negotiate_protocol", protocolVersion=2, id="protocol")
        assert worker.response("protocol")["success"]
        for level, expected in (("high", "vendor-high"), ("max", "vendor-max"), ("off", "none")):
            prompt = f"reasoning-{level}"
            worker.start(prompt, level=level)
            worker.settle(prompt, "completed")
            assert fixture.requests[-1][1]["reasoning_effort"] == expected
        worker.send("stop", id="stop")
        assert worker.response("stop")["success"]

    required = {**reasoning, "thinking": {**reasoning["thinking"], "requiresEffort": True},
                "compat": {"thinkingFormat": "openai", "supportsReasoningEffort": True}}
    assert provider_action("update", provider="custom", models=["test-a"],
                           fields=required) == {"type": "done"}
    subprocess.run([binary, "complete", "--model", "custom/test-a", "--title"], cwd=project,
                   env=env, input="Generate a title.", capture_output=True, text=True,
                   timeout=10, check=True)
    assert fixture.requests[-1][1]["reasoning_effort"] == "vendor-high"
    with Worker(binary, project, env, "--session-dir", root / "required-reasoning-session",
                model="custom/test-a") as worker:
        worker.until(lambda item: item["type"] == "ready")
        worker.send("negotiate_protocol", protocolVersion=2, id="protocol")
        assert worker.response("protocol")["success"]
        worker.send("get_available_thinking_levels", id="effort-levels")
        levels = worker.response("effort-levels")["data"]["levels"]
        assert levels == ["auto", "high", "max"], levels
        worker.start("reasoning-required", level="off")
        worker.settle("reasoning-required", "completed")
        assert fixture.requests[-1][1]["reasoning_effort"] == "vendor-high"
        worker.send("stop", id="stop")
        assert worker.response("stop")["success"]

    assert provider_action("remove", provider="custom") == {"type": "done"}
    assert not any(record["provider"]["id"] == "custom" for record in provider_action("catalog")["rows"])
    assert "custom" not in json.loads((agent / "auth.json").read_text(encoding="utf-8"))

    legacy = root / "legacy"
    legacy.mkdir()
    legacy_models = legacy / "models.yml"
    legacy_db = legacy / "agent.db"
    with closing(sqlite3.connect(legacy_db)) as db, db:
        db.executescript("""CREATE TABLE auth_credentials (
          id INTEGER PRIMARY KEY, provider TEXT, credential_type TEXT, data TEXT,
          salt TEXT, disabled_cause TEXT
        );""")
        db.executemany("INSERT INTO auth_credentials(provider, credential_type, data) VALUES (?, 'api_key', ?)", (
            (provider, json.dumps({"key": f"sk-{provider}-fixture"})) for provider in ("migrated", "ignored")
        ))
    config = f"""providers:
  migrated:
    name: Migrated fixture
    baseUrl: http://127.0.0.1:{api.server_port}/v1
    api: openai-completions
    authHeader: true
    auth: oauth
    models:
      - id: imported-model
        input: [text, image]
        reasoning: true
        thinking:
          mode: effort
          efforts: [high]
          effortMap: {{high: vendor-imported}}
          requiresEffort: false
        compat: {{thinkingFormat: openai, reasoningDisableMode: none-effort}}
  ignored:
    name: Hand-written route
    baseUrl: http://127.0.0.1:{api.server_port}/v1
    api: openai-completions
    authHeader: true
    auth: oauth
    headers: {{Authorization: "!command-credential"}}
    models: [{{id: ignored-model}}]
"""
    legacy_models.write_text(config, encoding="utf-8")
    cmd = [binary, "import-credentials", legacy_db, legacy, "--models", legacy_models]
    preexisting = legacy / "models.json"
    preexisting.write_text("preserve this", encoding="utf-8")
    assert subprocess.run(cmd, env=env, capture_output=True, timeout=5).returncode != 0
    assert preexisting.read_text(encoding="utf-8") == "preserve this"
    assert not (legacy / "auth.json").exists()
    preexisting.unlink()
    foreign_config = root / "models.yml"
    foreign_config.write_text(config, encoding="utf-8")
    assert subprocess.run([*cmd[:-1], foreign_config], env=env, capture_output=True, timeout=5).returncode != 0
    assert sorted(path.name for path in legacy.iterdir()) == ["agent.db", "models.yml"]
    imported = subprocess.run(cmd, env=env, capture_output=True, text=True, timeout=5, check=True)
    assert json.loads(imported.stdout) == {
        "imported": 1, "skipped": 1, "providersImported": 1, "providersSkipped": 1,
    }
    assert legacy_models.read_text(encoding="utf-8") == config
    auth = json.loads((legacy / "auth.json").read_text(encoding="utf-8"))
    assert set(auth) == {"migrated"}, set(auth)
    with Worker(binary, project, {**env, "SHOB_CODING_AGENT_DIR": str(legacy)},
                "--session-dir", root / "migration-session", model="migrated/imported-model") as worker:
        worker.until(lambda item: item["type"] == "ready")
        worker.send("negotiate_protocol", protocolVersion=2, id="protocol")
        assert worker.response("protocol")["success"]
        worker.start("migrated-model", level="high")
        worker.settle("migrated-model", "completed")
        assert fixture.requests[-1][1]["reasoning_effort"] == "vendor-imported"
        worker.send("stop", id="stop")
        assert worker.response("stop")["success"]

    for activation, status in ((b"", 0), (b"X", 1)):
        parked = subprocess.run([binary, "rpc", "--prewarm", "--model", "fixture/fixture",
                                 "--session-dir", root / "not-activated"],
                                cwd=project, env=env, input=activation, capture_output=True,
                                timeout=5)
        assert parked.returncode == status and not parked.stdout and not (root / "not-activated").exists()
    completed = subprocess.run(
        [binary, "complete", "--model", "fixture/fixture", "--system-prompt", "Return the marker."],
        cwd=project, env=env, input="Test an isolated completion.", capture_output=True,
        text=True, timeout=10, check=True,
    )
    assert completed.stdout.strip() == "shob-runtime-ok", completed
    title = subprocess.run(
        [binary, "complete", "--model", "fixture/fixture", "--title"],
        cwd=project, env=env, input="Title this test.", capture_output=True,
        text=True, timeout=10, check=True,
    )
    assert title.stdout.strip() == "shob-runtime-ok", title
    for prompt, request in fixture.requests[-2:]:
        assert not request.get("tools") and len(request["messages"]) == 2, (prompt, request)
    assert fixture.requests[-2][1]["messages"][0]["content"] == "Return the marker."
    assert "sidebar title" in fixture.requests[-1][1]["messages"][0]["content"]
    skill = project / ".agents" / "skills" / "fixture"
    skill.mkdir(parents=True)
    (skill / "SKILL.md").write_text(
        "---\nname: fixture\ndescription: Run the fixture workflow.\n---\n\nUse the fixture scope.\n",
        encoding="utf-8",
    )
    listed = subprocess.run([binary, "skills"], cwd=project, env=env, capture_output=True,
                            text=True, timeout=5, check=True)
    assert {"name": "fixture", "description": "Run the fixture workflow."} in json.loads(listed.stdout)["skills"]
    source = root / "pi.jsonl"
    session_id = str(uuid.uuid4())
    wire = pi_session(source, project, session_id)
    host_tools = root / "host-tools.json"
    host_tools.write_text(json.dumps([{
        "name": "host_fixture", "description": "Return fixture data from the desktop.",
        "inputSchema": {"type": "object", "properties": {"item": {"type": "string"}},
                        "required": ["item"], "additionalProperties": False},
    }]), encoding="utf-8")
    with Worker(binary, project, env, "--session-dir", root / "sessions", "--session", session_id,
                "--import-pi-session", source, "--host-tools", host_tools) as worker:
        worker.until(lambda item: item["type"] == "ready")
        worker.send("negotiate_protocol", protocolVersion=2, id="protocol")
        assert worker.response("protocol")["success"]
        worker.send("get_state", id="state")
        assert worker.response("state")["data"]["sessionId"] == session_id

        worker.start("resume-probe")
        delta = worker.until(lambda item: item.get("assistantMessageEvent", {}).get("type") == "text_delta")
        assert delta["assistantMessageEvent"]["delta"] == "shob-runtime-ok", delta
        worker.settle("resume-probe", "completed")
        assert source.read_bytes() == wire
        first = next(body for prompt, body in fixture.requests if prompt == "resume-probe")
        assert "saved before migration" in json.dumps(first["messages"])
        assert "retained answer" in json.dumps(first["messages"])

        for decision, file_exists in (("deny", False), ("allow", True), ("abort", False)):
            prompt = f"approval-{decision}"
            worker.start(prompt)
            request, payload = worker.host("before")
            target = project / f"{prompt}.txt"
            assert payload["name"] == "write" and Path(payload["input"]["path"]).name == target.name, payload
            assert not target.exists(), f"The tool wrote {target.name} before approval"
            if decision == "deny":
                worker.answer(request + "-unknown", value=None)
                worker.answer(request, error="Fixture denied this write")
            elif decision == "allow":
                worker.answer(request, value=None)
            else:
                worker.send("abort", id="stop-tool")
                assert worker.response("stop-tool")["success"]
                worker.answer(request, value=None)
            worker.settle(prompt, "aborted" if decision == "abort" else "completed")
            assert target.exists() == file_exists, (decision, target.exists())
            if file_exists:
                assert target.read_text(encoding="utf-8") == "fixture write"
        jpeg = (
            "/9j/4AAQSkZJRgABAgAAAQABAAD//gAQTGF2YzYzLjI0LjEwMAD/2wBDAAgEBAQEBAUFBQUFBQYGBgYG"
            "BgYGBgYHBwcICAgHBwcGBgcHCAgICAkJCQgICAgJCQoKCgwMCwsODg4RERT/xABLAAEBAAAAAAAAAAAA"
            "AAAAAAAACAEBAAAAAAAAAAAAAAAAAAAAABABAAAAAAAAAAAAAAAAAAAAABEBAAAAAAAAAAAAAAAAAAAA"
            "AP/AABEIABAAEAMBIgACEQADEQD/2gAMAwEAAhEDEQA/AJ/AB//Z"
        )
        for action in ("host-deny", "host-approve"):
            worker.start(action)
            approval, request = worker.host("before")
            assert request["name"] == "host_fixture" and request["input"] == {"item": action}
            if action == "host-deny":
                worker.answer(approval, error="Fixture denied the host tool")
            else:
                worker.answer(approval, value=None)
                execution, request = worker.host("execute")
                assert request["name"] == "host_fixture" and request["input"] == {"item": action}
                worker.answer(execution, value=[
                    {"type": "text", "text": "fixture host result"},
                    {"type": "image", "mimeType": "image/jpeg", "data": jpeg},
                ])
            worker.settle(action, "completed")
        assert any(
            any(message["role"] == "tool" and "fixture host result" in message["content"]
                for message in body["messages"])
            and any(part.get("image_url", {}).get("url", "").startswith("data:image/")
                    for message in body["messages"] if isinstance(message["content"], list)
                    for part in message["content"])
            for _, body in fixture.requests
        )
        attachment = {"type": "image", "mimeType": "image/jpeg", "data": jpeg}
        png = {"type": "image", "mimeType": "image/png", "data":
               "iVBORw0KGgoAAAANSUhEUgAAABAAAAAQCAIAAACQkWg2AAAACXBIWXMAAAABAAAAAQBPJcTW"
               "AAAAHElEQVR4nGNkIBGwjGogArAQowgZjGogBtA+lABiAAA+i8hokAAAAABJRU5ErkJggg=="}
        for prompt, images in (
            ("too-many-images", [attachment] * 5),
            ("invalid-image-encoding", [{**attachment, "data": "!bad"}]),
            ("mismatched-image-format", [{**attachment, "mimeType": "image/png"}]),
            ("oversized-images", [{**attachment, "data": "A" * ((8 * 1024 * 1024 // 3 + 2) * 4)}]),
        ):
            worker.start(prompt, images=images, expect_success=False)
            assert not any(prior == prompt for prior, _ in fixture.requests)
        worker.start("image-attachment", images=[attachment, png])
        worker.settle("image-attachment", "completed")
        check_mcp(worker, project, fixture)
        check_delegation(worker, project)
        worker.send("stop", id="stop")
        assert worker.response("stop")["success"]

    with Worker(binary, project, env, "--prewarm", "--session-dir", root / "sessions",
                "--session", session_id) as worker:
        worker.process.stdin.buffer.write(b"\n")
        worker.process.stdin.buffer.flush()
        worker.send("negotiate_protocol", protocolVersion=2, id="protocol")
        assert worker.response("protocol")["success"]
        worker.send("get_available_commands", id="capabilities")
        capabilities = worker.response("capabilities")["data"]
        assert capabilities["toolApproval"] == "host"
        assert {"name": "skill:fixture", "description": "Run the fixture workflow.",
                "source": "skill"} in capabilities["commands"]
        worker.send("get_state", id="state")
        assert worker.response("state")["data"]["sessionId"] == session_id
        worker.send("get_session_stats", id="usage-after-restore")
        usage = worker.response("usage-after-restore")["data"]
        assert usage["tokens"]["input"] >= 40 and usage["tokens"]["output"] >= 2, usage
        assert usage["contextUsage"]["contextWindow"] == 32768, usage
        assert usage["contextUsage"]["tokens"] > 0, usage
        worker.send("get_context_breakdown", id="context-after-restore")
        breakdown = worker.response("context-after-restore")["data"]
        assert breakdown["anchored"] and breakdown["usedTokens"] > 0, breakdown
        assert breakdown["contextWindow"] == 32768 and breakdown["conversationOnly"], breakdown
        worker.start("restart-probe")
        worker.settle("restart-probe", "completed")
        last = next(body for prompt, body in fixture.requests if prompt == "restart-probe")
        assert "retained answer" in json.dumps(last["messages"])
        assert "resume-probe" in json.dumps(last["messages"])
        def contains_user_images(body):
            return any(
                isinstance(message["content"], list)
                and any(part.get("text") == "image-attachment" for part in message["content"])
                and sum(part.get("image_url", {}).get("url", "").startswith("data:image/")
                        for part in message["content"]) == 2
                for message in body["messages"] if message["role"] == "user"
            )
        assert contains_user_images(next(body for prompt, body in fixture.requests
                                         if prompt == "image-attachment"))
        assert contains_user_images(last)
        assert not (project / "approval-abort.txt").exists()
        worker.send("compact", id="compact", customInstructions="keep the compaction marker")
        compacted = worker.response("compact")
        assert compacted["success"], compacted
        worker.send("get_session_stats", id="usage-after-compact")
        compacted_usage = worker.response("usage-after-compact")["data"]
        assert compacted_usage["tokens"]["input"] >= usage["tokens"]["input"], compacted_usage
        assert compacted_usage["contextUsage"]["tokens"] is None, compacted_usage
        worker.send("get_context_breakdown", id="context-after-compact")
        breakdown = worker.response("context-after-compact")["data"]
        assert not breakdown["anchored"] and breakdown["usedTokens"] > 0, breakdown
        worker.send("stop", id="stop")
        assert worker.response("stop")["success"]

    with Worker(binary, project, env, "--session-dir", root / "sessions",
                "--session", session_id) as worker:
        worker.until(lambda item: item["type"] == "ready")
        worker.send("negotiate_protocol", protocolVersion=2, id="protocol")
        assert worker.response("protocol")["success"]
        worker.start("post-compact-restart")
        worker.settle("post-compact-restart", "completed")
        last = next(body for prompt, body in fixture.requests if prompt == "post-compact-restart")
        assert "compacted-fixture-marker" in json.dumps(last["messages"])
        worker.send("stop", id="stop")
        assert worker.response("stop")["success"]

    rejected = subprocess.run(
        [binary, "rpc", "--session-dir", root / "unknown-model", "--model", "fixture/missing"],
        cwd=project, env=env, input="", capture_output=True, text=True, timeout=10,
    )
    assert rejected.returncode != 0 and not rejected.stdout, rejected

    with Worker(binary, project, env, "--session-dir", root / "empty-session", model=None) as worker:
        worker.until(lambda item: item["type"] == "ready")
        worker.send("negotiate_protocol", protocolVersion=2, id="protocol")
        assert worker.response("protocol")["success"]
        worker.send("get_state", id="default-model")
        state = worker.response("default-model")["data"]
        assert state["model"] == {"provider": "fixture", "id": "fixture"}, state
        worker.send("get_context_breakdown", id="empty-context")
        context = worker.response("empty-context")["data"]
        assert context["usedTokens"] == 0 and not context["anchored"], context
        worker.send("compact", id="nothing")
        declined = worker.response("nothing")
        assert not declined["success"] and "Not enough context" in declined["error"], declined
        worker.start("after-declined-compact")
        worker.settle("after-declined-compact", "completed")
        worker.send("stop", id="stop")
        assert worker.response("stop")["success"]


if __name__ == "__main__":
    worker = Path(sys.argv[1]).resolve(strict=True)
    suite = runpy.run_path(str(Path(__file__).with_name("check-desktop-runtime.py")))
    fixture = suite["Fixture"]
    fixture.usage_received.set()
    with tempfile.TemporaryDirectory(prefix="shob-rust-agent-") as directory, \
            ThreadingHTTPServer(("127.0.0.1", 0), fixture) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            check(worker, Path(directory).resolve(), server, fixture)
        finally:
            server.shutdown()
            thread.join(timeout=5)
    print("Rust worker loopback passed: session import and restore, tool approvals and cancellation, "
          "provider editing, skills, completions, image attachments, and context compaction.")
