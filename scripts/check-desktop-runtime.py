#!/usr/bin/env python3
"""Smoke-test the vendored backend without a real provider or Shob workspace."""

from collections import deque
import json
import os
from pathlib import Path
import queue
import subprocess
import sys
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


class Fixture(BaseHTTPRequestHandler):
    requests = 0
    last_request = {}
    unexpected_paths: list[str] = []
    usage_received = threading.Event()

    def log_message(self, *_):
        pass

    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("Content-Length", "0")))
        if self.path != "/v1/chat/completions":
            type(self).unexpected_paths.append(self.path)
            self.send_error(404)
            return
        type(self).requests += 1
        type(self).last_request = json.loads(body)
        chunks = [
            {"id": "fixture", "object": "chat.completion.chunk", "created": 1, "model": "fixture",
             "usage": {"prompt_tokens": 40, "completion_tokens": 2, "total_tokens": 42},
             "choices": [{"index": 0, "delta": {"role": "assistant", "content": "shob-runtime-ok"}, "finish_reason": None}]},
            {"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}],
             "usage": {"prompt_tokens": 40, "completion_tokens": 4, "total_tokens": 44}},
        ]
        first, last = [("data: " + json.dumps(chunk) + "\n\n").encode() for chunk in chunks]
        last += b"data: [DONE]\n\n"
        try:
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Content-Length", str(len(first) + len(last)))
            self.end_headers()
            self.wfile.write(first)
            self.wfile.flush()
            if type(self).requests == 1 and not self.usage_received.wait(timeout=10):
                return
            self.wfile.write(last)
            self.wfile.flush()
        except (BrokenPipeError, ConnectionResetError):
            pass



def check(binary: Path, root: Path, endpoint: str) -> None:
    project = root / "project"
    project.mkdir()
    agent = root / "agent"
    agent.mkdir()
    (agent / "models.yml").write_text(json.dumps({"providers": {"fixture": {
        "api": "openai-completions", "apiKey": "test-only", "baseUrl": endpoint,
        "models": [{"id": "fixture", "name": "Local fixture", "contextWindow": 32768,
                    "maxTokens": 1024, "input": ["text"], "reasoning": False,
                    "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0}}],
    }}}))
    env = {key: os.environ[key] for key in ("SYSTEMROOT", "WINDIR") if key in os.environ}
    env.update(PATH="", HOME=str(root), USERPROFILE=str(root), TMPDIR=str(root), TEMP=str(root),
               PI_CODING_AGENT_DIR=str(agent), PI_CONFIG_DIR=str(root / "config"),
               PI_NATIVES_DIR=str(root / "natives"), OTEL_EXPORTER_OTLP_ENDPOINT=endpoint,
               PI_OFFLINE="1", OMP_OFFLINE="1", OMP_DAEMON_DIR=str(root / "daemon"),
               NO_PROXY="127.0.0.1",
               HTTP_PROXY="http://127.0.0.1:1", HTTPS_PROXY="http://127.0.0.1:1")

    def run(*args, data=None):
        out = subprocess.run([binary, *args], cwd=project, env=env, input=data, text=True,
                             capture_output=True, timeout=45, check=False)
        if out.returncode:
            raise AssertionError((args, out.returncode, out.stderr[-3500:], out.stdout[-3500:]))
        return out.stdout

    src = Path(__file__).resolve().parents[1]
    version = json.loads((src / "runtime/packages/coding-agent/package.json").read_text())["version"]
    assert run("version").strip() == f"shob/{version}"

    for args in [[], ["--help"], ["tui"], ["settings"], ["models", "--json"], ["--mode", "rpc"], ["--print", "hello"]]:
        rejected = subprocess.run([binary, *args], cwd=project, env=env, input="",
                                  text=True, capture_output=True, timeout=10)
        assert rejected.returncode != 0, (args, rejected.stdout[:200])
    assert not Fixture.requests
    extension = root / "shob.mjs"
    extension.write_text("const hostTools=[];\n" + (src / "assets/integrations/pi-native.mjs").read_text())
    session_dir = root / "sessions"
    session_dir.mkdir()
    rpc_args = ("rpc", "--model", "fixture/fixture", "--offline", "--session-dir", str(session_dir),
                "--thinking", "off", "--no-extensions", "--no-context-files",
                "--extension", str(extension))
    parked_dir = root / "unactivated-sessions"
    parked_args = (*rpc_args, "--session-dir", str(parked_dir), "--prewarm")
    parked_env = {**env, "SHOB_OMP_PREWARM_TRACE": "1"}
    closed = subprocess.run([binary, *parked_args], cwd=project, env=parked_env, input="",
                            text=True, capture_output=True, timeout=30, check=True)
    assert not closed.stdout and not parked_dir.exists() and not Fixture.requests, closed.stdout
    invalid = subprocess.run([binary, *parked_args], cwd=project, env=parked_env, input="{",
                             text=True, capture_output=True, timeout=30)
    assert invalid.returncode and "Invalid desktop RPC activation byte" in invalid.stderr
    assert not parked_dir.exists() and not Fixture.requests
    with subprocess.Popen([binary, *parked_args], cwd=project, env=parked_env,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as parked:
        markers = queue.Queue()
        startup_log = deque(maxlen=12)

        def read_markers():
            for line in parked.stderr:
                startup_log.append(line.decode("utf-8", errors="replace").rstrip())
                if b"[startup] desktop.rpc:waiting-for-activation" in line:
                    markers.put(True)
            markers.put(False)

        marker_thread = threading.Thread(target=read_markers, daemon=True)
        marker_thread.start()
        try:
            assert markers.get(timeout=30), "Worker did not reach its activation gate"
            assert not parked_dir.exists() and not Fixture.requests
            # Match the host's single LF even on Windows, with JSON in the same write.
            parked.stdin.write(b'\n{"id":"prewarmed","type":"get_state"}\n')
            parked.stdin.flush()
            parked_events = queue.Queue()

            def read_parked_events():
                for line in parked.stdout:
                    parked_events.put(json.loads(line))
                parked_events.put(None)

            threading.Thread(target=read_parked_events, daemon=True).start()
            for _ in range(100):
                state = parked_events.get(timeout=30)
                if state is None:
                    marker_thread.join(timeout=5)
                    raise AssertionError(("Worker closed before get_state", list(startup_log)))
                if state.get("id") == "prewarmed":
                    assert state["success"] and state["data"]["model"]["id"] == "fixture", state
                    assert state["data"]["autoCompactionEnabled"] is True, state
                    break
            else:
                raise AssertionError("No state from the prewarmed worker")
            assert not Fixture.requests
        finally:
            if parked.poll() is None:
                parked.terminate()
            try:
                parked.wait(timeout=5)
            except subprocess.TimeoutExpired:
                parked.kill()
                parked.wait()
            marker_thread.join(timeout=5)

    config = agent / "config.yml"
    config.write_text("compaction:\n  enabled: false\n")
    with (root / "rpc.stderr").open("w+") as diagnostics:
        child = subprocess.Popen([binary, *rpc_args], cwd=project, env=env,
                                 text=True, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=diagnostics)
        events = queue.Queue()
        recent = deque(maxlen=8)

        def read():
            for line in child.stdout:
                try:
                    events.put(json.loads(line))
                except ValueError:
                    continue
            events.put(None)

        threading.Thread(target=read, daemon=True).start()
        try:
            def send(message):
                child.stdin.write(json.dumps(message) + "\n")
                child.stdin.flush()

            def receive():
                try:
                    event = events.get(timeout=30)
                except queue.Empty as exc:
                    diagnostics.seek(0)
                    raise AssertionError((Fixture.requests, list(recent), diagnostics.read())) from exc
                if event is None:
                    diagnostics.seek(0)
                    raise AssertionError(diagnostics.read())
                recent.append(event)
                return event

            send({"id": "state", "type": "get_state"})
            for _ in range(100):
                event = receive()
                if event.get("id") == "state":
                    assert event["success"] and event["data"]["model"]["id"] == "fixture", event
                    assert event["data"]["autoCompactionEnabled"] is False, event
                    break
            else:
                raise AssertionError("No RPC state response")
            send({"id": "commands", "type": "get_available_commands"})
            for _ in range(100):
                event = receive()
                if event.get("id") == "commands":
                    assert event["success"] and any(
                        command["name"] == "shob-native-v1" and command["source"] == "extension"
                        for command in event["data"]["commands"]
                    ), event
                    break
            else:
                raise AssertionError("No RPC command list")
            send({"id": "turn", "type": "prompt", "message": "Return the test marker."})
            streamed = ""
            started = False
            live_usage = None
            final_usage = None
            for _ in range(300):
                event = receive()
                if event.get("type") == "usage_update":
                    assert final_usage is None
                    if live_usage is None:
                        live_usage = event["usage"]
                    Fixture.usage_received.set()
                if event.get("type") == "message_end" and event["message"]["role"] == "assistant":
                    final_usage = event["message"]["usage"]
                if event.get("type") == "message_update":
                    update = event["assistantMessageEvent"]
                    if update["type"] == "text_delta":
                        streamed += update["delta"]
                if event.get("type") == "extension_ui_request" and event.get("method") == "input":
                    assert event["title"] == "shob/native/v1"
                    assert json.loads(event["placeholder"])["action"] == "start"
                    started = True
                    send({"type": "extension_ui_response", "id": event["id"],
                          "value": json.dumps({"value": {"thinkingRpc": True}})})
                if event.get("type") == "prompt_result":
                    assert started and streamed == "shob-runtime-ok" and event["status"] == "completed", event
                    assert live_usage and live_usage["input"] == 40 and live_usage["output"] == 2, live_usage
                    assert final_usage and final_usage["output"] == 4, final_usage
                    break
            else:
                raise AssertionError("No terminal prompt event")
        finally:
            Fixture.usage_received.set()
            if child.poll() is None:
                child.terminate()
            try:
                child.wait(timeout=5)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait()
    assert Fixture.requests == 1, Fixture.requests
    assert "You are Shob." in json.dumps(Fixture.last_request["messages"])
    sessions = list(session_dir.rglob("*.jsonl"))
    assert len(sessions) == 1, sessions
    history = run(*rpc_args, "--session", str(sessions[0]), data='{"id":"history","type":"get_messages"}\n')
    response = next(row for line in history.splitlines() if line.startswith("{")
                    if (row := json.loads(line)).get("id") == "history")
    assert response["success"] and "shob-runtime-ok" in json.dumps(response.get("data")), response
    catalog = json.loads(run("providers", data='{"action":"catalog"}\n'))
    assert catalog["type"] == "catalog", catalog.get("type")
    row = next(row for row in catalog["rows"] if row["provider"]["id"] == "fixture")
    assert row["provider"]["ready"] and any(model["id"] == "fixture" for model in row["models"])
    def providers(action, **fields):
        request = json.dumps({"action": action, **fields}) + "\n"
        return json.loads(run("providers", data=request))

    custom = "desktop-test"
    definition = {"name": "Desktop test", "api": "openai-completions", "auth": "oauth",
                  "authHeader": True, "baseUrl": endpoint, "models": ["fixture"],
                  "fields": {"input": ["text"], "reasoning": False}}
    assert providers("add", provider=custom, key="isolated-test-credential", definition=definition)["type"] == "done"
    assert any(row["provider"]["id"] == custom and row["provider"]["ready"]
               for row in providers("catalog")["rows"])
    assert "isolated-test-credential" not in (agent / "models.yml").read_text()
    assert providers("remove", provider=custom)["type"] == "done"
    assert all(row["provider"]["id"] != custom for row in providers("catalog")["rows"])
    for directory, name in [(agent / "skills", "existing"), (root / "shob-skills", "added")]:
        folder = directory / name
        folder.mkdir(parents=True)
        (folder / "SKILL.md").write_text(f"---\nname: {name}\ndescription: Test {name}\n---\nTest\n")
    listing = json.loads(run("skills", "--skill", str(root / "shob-skills")))
    assert {"existing", "added"} <= {skill["name"] for skill in listing["skills"]}, listing
    reply = run("complete", "--model", "fixture/fixture", "--system-prompt", "Return the test marker.",
                data="Return the marker.\n")
    assert reply.strip() == "shob-runtime-ok", reply
    assert Fixture.requests == 2 and not Fixture.last_request.get("tools")
    messages = Fixture.last_request["messages"]
    assert len(messages) == 2 and messages[-1]["role"] == "user", messages
    assert messages[0]["content"] == "Return the test marker.", messages
    title = run("complete", "--model", "fixture/fixture", "--title",
                data="Fix the missing sidebar titles after restarting the application.")
    assert title.strip() == "shob-runtime-ok", title
    assert Fixture.requests == 3 and not Fixture.last_request.get("tools")
    assert "missing sidebar titles" in json.dumps(Fixture.last_request["messages"])
    assert not Fixture.unexpected_paths, Fixture.unexpected_paths


if __name__ == "__main__":
    exe = Path(sys.argv[1]).resolve(strict=True)
    with tempfile.TemporaryDirectory() as folder, ThreadingHTTPServer(("127.0.0.1", 0), Fixture) as api:
        server = threading.Thread(target=api.serve_forever, daemon=True)
        server.start()
        try:
            check(exe, Path(folder), f"http://127.0.0.1:{api.server_port}/v1")
        finally:
            api.shutdown()
    print("Desktop RPC, streaming, resume, catalog, skills, isolated completion and CLI rejection passed.")
