#!/usr/bin/env python3
"""Gate the compiled desktop worker against a deterministic loopback provider."""

from collections import deque
import json
import os
from pathlib import Path
import queue
import re
import subprocess
import sys
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer


# Nine simultaneous runs put one child on a worker thread and the others inline.
PROBES = ("Alpha", "Bravo", "Charlie", "Delta", "Echo", "Foxtrot", "Golf")
CHILD_TASKS = [
    *({"name": name, "task": "Return child-stream-probe", "solutionSpace": "no files"} for name in PROBES),
    {"name": "Denied", "task": "Write child-denied.txt", "solutionSpace": "one file"},
    {"name": "Writer", "task": "Write child-marker.txt", "solutionSpace": "one file"},
]


class Fixture(BaseHTTPRequestHandler):
    requests = []
    unexpected_paths: list[str] = []
    usage_received = threading.Event()
    release_queue = threading.Event()
    release_children = threading.Event()
    child_timeout = threading.Event()

    def log_message(self, *_):
        pass

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers.get("Content-Length", "0"))))
        if self.path != "/v1/chat/completions":
            self.unexpected_paths.append(self.path)
            self.send_error(404)
            return
        messages = body["messages"]
        user_index = max(i for i, message in enumerate(messages) if message["role"] == "user")
        prompt = messages[user_index]["content"]
        if isinstance(prompt, list):
            prompt = "".join(part["text"] for part in prompt if part.get("type") == "text")
        attempt = 1 + sum(prior == prompt for prior, _ in self.requests)
        self.requests.append((prompt, body))

        failure = {
            "provider-auto-retry": (503, "server_error", "Fixture temporarily unavailable"),
            "provider-rate-limit": (429, "rate_limit_error", "Fixture rate limit exceeded"),
            "provider-auth": (401, "authentication_error", "Fixture rejected the API key"),
        }.get(prompt)
        if failure and (attempt == 1 or failure[0] == 401):
            status, kind, message = failure
            error = json.dumps({"error": {"message": message, "type": kind}}).encode()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(error)))
            if status != 401:
                self.send_header("Retry-After", "0")
            self.end_headers()
            self.wfile.write(error)
            return

        incomplete = prompt == "provider-replay" and attempt == 1
        hold_child = False
        continuation = b""
        reason = "stop"
        delta = {"role": "assistant", "content": "shob-runtime-ok"}
        if incomplete:
            delta["content"] = "partial-provider-output"
        elif "Additional focus: keep the compaction marker" in prompt:
            delta["content"] = "compacted-fixture-marker"
        elif prompt == "delegate-write" and attempt == 1:
            assert any(tool["function"]["name"] == "task" for tool in body["tools"])
            delta = {"role": "assistant", "tool_calls": [
                {"index": 0, "id": "launch", "type": "function", "function": {
                    "name": "task", "arguments": json.dumps({"context": "Desktop approval test", "tasks": CHILD_TASKS}),
                }},
            ]}
            reason = "tool_calls"
        elif "Return child-stream-probe" in prompt:
            hold_child = True
            delta["content"] = "child-stream-probe"
        elif "Write child-" in prompt and not any(
            message["role"] == "tool" for message in messages[user_index + 1:]
        ):
            target = "child-denied.txt" if "Write child-denied.txt" in prompt else "child-marker.txt"
            hold_child = True
            delta = {"role": "assistant", "reasoning_content": "Check the path.", "content": f"Writing {target}",
                     "tool_calls": [{"index": 0, "id": "child_write", "type": "function", "function": {
                         "name": "write", "arguments": '{"path": "' + target,
                     }}]}
            rest = {"tool_calls": [{"index": 0, "function": {"arguments": '", "content": "child write"}'}}]}
            continuation = ("data: " + json.dumps({"choices": [{"index": 0, "delta": rest}]}) + "\n\n").encode()
            reason = "tool_calls"
        elif prompt in ("approval-deny", "approval-allow", "approval-abort") and not any(
            message["role"] == "tool" for message in messages[user_index + 1:]
        ):
            assert any(tool["function"]["name"] == "write" for tool in body["tools"]), body["tools"]
            delta = {"role": "assistant", "tool_calls": [
                {"index": 0, "id": f"call_{prompt}", "type": "function", "function": {
                    "name": "write", "arguments": json.dumps({"path": f"{prompt}.txt", "content": "fixture write"}),
                }},
            ]}
            reason = "tool_calls"
        elif prompt in ("native-delegate-allow", "native-delegate-deny") and not any(
            message["role"] == "tool" for message in messages[user_index + 1:]
        ):
            assert any(tool["function"]["name"] == "subagent" for tool in body["tools"])
            delta = {"tool_calls": [
                {"index": 0, "id": f"launch-{prompt}", "type": "function", "function": {
                    "name": "subagent", "arguments": json.dumps({
                        "task": f"write delegated-{prompt}.txt", "role": "Writer",
                        "tools": ["write"], "background": False,
                    }),
                }},
            ]}
            reason = "tool_calls"
        elif prompt.startswith("You are a delegated ") and "Task:\nwrite delegated-native-delegate-" in prompt:
            if not any(message["role"] == "tool" for message in messages[user_index + 1:]):
                target = prompt.split("Task:\nwrite ", 1)[1]
                delta = {"tool_calls": [
                    {"index": 0, "id": "scoped-child-write", "type": "function", "function": {
                        "name": "write", "arguments": json.dumps({"path":target,"content":"delegated fixture"}),
                    }},
                ]}
                reason = "tool_calls"
            else:
                delta["content"] = "Child returned a scoped report."
        elif prompt == "native-mcp-call" and not any(
            message["role"] == "tool" for message in messages[user_index + 1:]
        ):
            assert any(tool["function"]["name"] == "shob_mcp" for tool in body["tools"])
            delta = {"tool_calls": [
                {"index": 0, "id": "mcp-fixture-call", "type": "function", "function": {
                    "name": "shob_mcp",
                    "arguments": json.dumps({"action":"call", "server":"fixture-mcp", "tool":"echo",
                                             "arguments":{"text":"mcp-fixture-result"}}),
                }},
            ]}
            reason = "tool_calls"
        elif prompt in ("host-approve", "host-deny") and not any(
            message["role"] == "tool" for message in messages[user_index + 1:]
        ):
            assert any(tool["function"]["name"] == "host_fixture" for tool in body["tools"])
            delta = {"tool_calls": [
                {"index": 0, "id": f"call_{prompt}", "type": "function", "function": {
                    "name": "host_fixture", "arguments": json.dumps({"item": prompt}),
                }},
            ]}
            reason = "tool_calls"
        chunks = [
            {"id": "fixture", "object": "chat.completion.chunk", "created": 1, "model": "fixture",
             "usage": {"prompt_tokens": 40, "completion_tokens": 2, "total_tokens": 42},
             "choices": [{"index": 0, "delta": delta, "finish_reason": None}]},
            {"choices": [{"index": 0, "delta": {}, "finish_reason": reason}],
             "usage": {"prompt_tokens": 40, "completion_tokens": 4, "total_tokens": 44}},
        ]
        first, last = [("data: " + json.dumps(chunk) + "\n\n").encode() for chunk in chunks]
        # Close cleanly at an SSE boundary, but before the provider's completion
        # frame. An HTTP success or visible text is not a completed turn.
        last = b"" if incomplete else continuation + last + b"data: [DONE]\n\n"
        try:
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Content-Length", str(len(first) + len(last)))
            self.end_headers()
            self.wfile.write(first)
            self.wfile.flush()
            if (len(self.requests) == 1 and not self.usage_received.wait(timeout=30)
                    or prompt == "queue-head" and not self.release_queue.wait(timeout=30)):
                return
            if hold_child and not self.release_children.wait(timeout=30):
                self.child_timeout.set()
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
    env.update(PATH="", HOME=str(root), USERPROFILE=str(root), TMPDIR=str(root), TMP=str(root), TEMP=str(root),
               XDG_CONFIG_HOME=str(root / "xdg-config"), XDG_DATA_HOME=str(root / "xdg-data"),
               XDG_STATE_HOME=str(root / "xdg-state"), XDG_CACHE_HOME=str(root / "xdg-cache"),
               APPDATA=str(root / "appdata"), LOCALAPPDATA=str(root / "localappdata"),
               SHOB_CODING_AGENT_DIR=str(agent), SHOB_CONFIG_DIR=str(root / "config"),
               SHOB_NATIVES_DIR=str(root / "natives"), OTEL_EXPORTER_OTLP_ENDPOINT=endpoint,
               SHOB_OFFLINE="1", OMP_OFFLINE="1", OMP_DAEMON_DIR=str(root / "daemon"),
               NO_PROXY="127.0.0.1",
               HTTP_PROXY="http://127.0.0.1:1", HTTPS_PROXY="http://127.0.0.1:1")

    def run(*args, data=None):
        out = subprocess.run([binary, *args], cwd=project, env=env, input=data, text=True,
                             capture_output=True, timeout=45, check=False)
        if out.returncode:
            raise AssertionError((args, out.returncode, out.stderr[-3500:], out.stdout[-3500:]))
        return out.stdout

    src = Path(__file__).resolve().parents[1]
    upstream, revision = (src / "runtime/UPSTREAM").read_text().splitlines()
    assert upstream == "https://github.com/can1357/oh-my-pi" and re.fullmatch(r"[0-9a-f]{40}", revision), (
        "runtime/UPSTREAM must identify the upstream repository and a full commit SHA"
    )
    version = json.loads((src / "runtime/packages/coding-agent/package.json").read_text())["version"]
    assert run("version").strip() == f"shob/{version}"
    print(f"Checking Shob runtime {version} (upstream {revision})", flush=True)

    for args in [[], ["--help"], ["tui"], ["settings"], ["models", "--json"], ["--mode", "rpc"], ["--print", "hello"]]:
        rejected = subprocess.run([binary, *args], cwd=project, env=env, input="",
                                  text=True, capture_output=True, timeout=10)
        assert rejected.returncode != 0, (args, rejected.stdout[:200])
    assert not Fixture.requests
    extension = root / "shob.mjs"
    extension.write_text(
        'import { Type as legacy } from "@oh-my-pi/pi-coding-agent";\n'
        'import { Type as current } from "@shob/coding-agent";\n'
        'if (legacy !== current || typeof current.String !== "function") throw new Error("Extension API mismatch");\n'
        'const hostTools=[];\n' + (src / "assets/integrations/shob-native.mjs").read_text()
    )
    session_dir = root / "sessions"
    session_dir.mkdir()
    rpc_args = ("rpc", "--model", "fixture/fixture", "--offline", "--session-dir", str(session_dir),
                "--thinking", "off", "--no-extensions", "--no-context-files",
                "--extension", str(extension))
    parked_dir = root / "unactivated-sessions"
    parked_args = (*rpc_args, "--session-dir", str(parked_dir), "--prewarm")
    parked_env = {**env, "SHOB_RUNTIME_PREWARM_TRACE": "1"}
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
    config.write_text("compaction:\n  enabled: false\nretry:\n  maxRetries: 1\n  baseDelayMs: 1\n"
                      "tools:\n  approvalMode: always-ask\n")
    with (root / "rpc.stderr").open("w+", encoding="utf-8", errors="replace") as diagnostics:
        child = subprocess.Popen([binary, *rpc_args, "--tools", "write,task", "--no-lsp"],
                                 cwd=project, env=env, text=True, encoding="utf-8",
                                 stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=diagnostics)
        events = queue.Queue()
        recent = deque(maxlen=8)

        def read():
            try:
                for line in child.stdout:
                    events.put(json.loads(line))
            except (ValueError, UnicodeError) as exc:
                events.put(exc)
            finally:
                events.put(None)

        threading.Thread(target=read, daemon=True).start()
        try:
            def send(command, request_id, **fields):
                child.stdin.write(json.dumps({"type": command, "id": request_id, **fields}) + "\n")
                child.stdin.flush()

            def receive():
                try:
                    event = events.get(timeout=30)
                except queue.Empty as exc:
                    diagnostics.seek(0)
                    raise AssertionError(([prompt for prompt, _ in Fixture.requests], list(recent),
                                          diagnostics.read())) from exc
                if event is None or isinstance(event, Exception):
                    diagnostics.seek(0)
                    raise AssertionError((event, list(recent), diagnostics.read()))
                if event["type"] == "response" and event.get("command") == "get_state":
                    recent.append({key: event[key] for key in ("type", "command", "id", "success")})
                else:
                    recent.append(event)
                assert event["type"] != "extension_error", event
                return event

            def until(predicate, frames=None, limit=400):
                for _ in range(limit):
                    event = receive()
                    if frames is not None:
                        frames.append(event)
                    if predicate(event):
                        return event
                raise AssertionError(("Missing RPC frame", list(recent)))

            def response(command, request_id, frames=None):
                event = until(lambda row: row["type"] == "response" and row.get("id") == request_id, frames)
                assert event["command"] == command and event["success"], event
                return event.get("data", {})

            def command(name, request_id, **fields):
                send(name, request_id, **fields)
                return response(name, request_id)

            def native_payload(event, action):
                assert event["title"] == "shob/native/v1", event
                payload = json.loads(event["placeholder"])
                assert payload["action"] == action, payload
                return payload

            def native(action, frames):
                event = until(lambda row: row["type"] == "extension_ui_request" and row["method"] == "input", frames)
                return event["id"], native_payload(event, action)

            def answer_start(request_id):
                send("extension_ui_response", request_id, value=json.dumps({"value": {"thinkingRpc": True}}))

            def start(request_id, message=None):
                frames = []
                prior_requests = len(Fixture.requests)
                send("prompt", request_id, message=message or request_id)
                if message != "/retry":  # Shob continues that turn without a new prompt-start hook.
                    request, _ = native("start", frames)
                    assert len(Fixture.requests) == prior_requests, "Provider request preceded the host start reply"
                    answer_start(request)
                return frames

            def settled(frames, *, queued_starts=0, **outcomes):
                def finish(row):
                    nonlocal queued_starts
                    if row["type"] == "extension_ui_request" and row["method"] == "input":
                        native_payload(row, "start")
                        assert queued_starts > 0, row
                        queued_starts -= 1
                        answer_start(row["id"])
                    return row["type"] == "session_settled"

                until(finish, frames)
                assert queued_starts == 0, queued_starts
                results = [row for row in frames if row["type"] == "prompt_result"]
                # Queued prompt outcomes need not be emitted in inference order, but each
                # ticket must settle exactly once before the session settles.
                assert len(results) == len(outcomes) and {row["id"]: row["status"] for row in results} == outcomes, results
                acks = {row["id"]: i for i, row in enumerate(frames)
                        if row["type"] == "response" and row["command"] == "prompt" and row["success"]}
                for result in results:
                    assert acks[result["id"]] < frames.index(result), result
                    assert result["agentInvoked"] is True and type(result["sessionSettled"]) is bool, result
                return results

            def text_delta(event):
                update = event.get("assistantMessageEvent", {})
                if event["type"] == "message_update" and update.get("type") == "text_delta":
                    assert "partial" not in update, update
                    return update["delta"]
                return ""

            ready = receive()
            assert ready["type"] == "ready" and 2 in ready["supportedProtocolVersions"], ready
            assert 0 < ready["maxFrameBytes"] < ready["maxReassembledFrameBytes"], ready
            assert command("negotiate_protocol", "protocol", protocolVersion=2)["protocolVersion"] == 2
            stream_events = ["agent_start", "message_start", "message_update", "message_end", "queue_update",
                             "tool_execution_start", "tool_execution_update", "tool_execution_end",
                             "auto_retry_start", "auto_retry_end", "retry_fallback_succeeded", "compaction_start",
                             "compaction_end", "extension_error"]
            assert command("set_event_filter", "stream", events=stream_events,
                           messageUpdates="delta")["messageUpdates"] == "delta"
            state = command("get_state", "state")
            assert state["model"]["id"] == "fixture" and state["autoCompactionEnabled"] is False, state
            commands = command("get_available_commands", "commands")["commands"]
            assert any(row["name"] == "shob-native-v1" and row["source"] == "extension" for row in commands), commands
            assert not Fixture.requests, "The worker contacted the provider before a prompt"

            panels = {}
            for panel in ("settings", "plugins", "mcp", "usage", "desktop", "goals", "voice"):
                result = command("shob_manage", f"manage-{panel}", action=panel, params={})
                assert result["kind"] == panel and len(result["context"]) == 64, result
                assert "fault" not in result, result
                panels[panel] = result
            voice = command("shob_manage", "voice-without-consent", action="voiceLive",
                            params={"context": panels["voice"]["context"], "session": state["sessionId"]})
            assert "recording settings" in voice["fault"], voice
            def goal(action, result, **params):
                return command("shob_manage", action, action=action,
                               params={"context": result["context"], "revision": result["revision"], **params})
            created = goal("goalsCreate", panels["goals"], objective="Verify the loopback fixture", budget="1500")
            assert created["goal"]["status"] == "active" and created.get("continuation") is None, created
            armed = goal("goalsContinue", created)
            assert armed["continuation"]["armed"] and 0 < armed["continuation"]["turnsLeft"] <= 8, armed
            paused = goal("goalsPause", armed)
            assert paused["goal"]["status"] == "paused" and paused.get("continuation") is None, paused
            dropped = goal("goalsDrop", paused)
            assert not dropped["tracking"] and dropped.get("continuation") is None, dropped
            stale = command("shob_manage", "stale-change", action="settingsSet", params={"context": "stale"})
            assert stale["fault"] == "This chat changed. Refresh first.", stale
            settings = command("shob_manage", "retry-setting", action="settings", params={"query": "retry.maxRetries"})
            permit = next(row for row in settings["rows"] if row["id"] == "retry.maxRetries")
            change = {"context": settings["context"], "id": permit["id"], "revision": permit["revision"],
                      "query": "retry.maxRetries", "value": "2"}
            changed = command("shob_manage", "retry-setting-edit", action="settingsSet", params=change)
            if "fault" in changed:
                diagnostics.seek(0)
                raise AssertionError(("Could not persist retry.maxRetries", changed, diagnostics.read()[-3500:]))
            after = next(row for row in changed["rows"] if row["id"] == permit["id"])
            assert after["global"] == "2", changed
            outdated = command("shob_manage", "retry-setting-outdated", action="settingsSet", params=change)
            assert "setting changed" in outdated["fault"], outdated
            restored = command("shob_manage", "retry-setting-restore", action="settingsSet",
                               params={**change, "revision": after["revision"], "value": "1"})
            assert next(row for row in restored["rows"] if row["id"] == permit["id"])["global"] == "1", restored
            send("set_fast_mode", "stale-fast", enabled=True, modelSelector="stale/model")
            rejected = until(lambda row: row["type"] == "response" and row.get("id") == "stale-fast")
            assert rejected["success"] is False and "model or turn changed" in rejected["error"], rejected
            assert command("get_state", "same-tier")["fastModeEnabled"] == state["fastModeEnabled"]
            assert not Fixture.requests, "Opening the native panels contacted the provider"

            for name, args in [("reload", ""), ("refresh", " tree keep")]:
                result = command("prompt", name, message=f"/{name}{args}")
                assert result["agentInvoked"] is False and not Fixture.requests, result

            first = start("turn", "Return the test marker.")
            usage = until(lambda row: row["type"] == "usage_update", first)["usage"]
            assert not any(row["type"] == "message_end" and row["message"]["role"] == "assistant"
                           for row in first), first
            Fixture.usage_received.set()
            settled(first, turn="completed")
            assert "".join(map(text_delta, first)) == "shob-runtime-ok", first
            assert usage["input"] == 40 and usage["output"] == 2, usage
            final = next(row["message"] for row in first
                         if row["type"] == "message_end" and row["message"]["role"] == "assistant")
            assert final["usage"]["output"] == 4, final
            assert len(Fixture.requests) == 1 and "You are Shob." in json.dumps(Fixture.requests[0][1]["messages"])
            history = command("shob_manage", "history", action="history", params={})
            assert history["kind"] == "history" and history["rows"] and history["source"] == state["sessionId"], history
            point = {"context": history["context"], "source": history["source"], "revision": history["revision"]}
            saved = command("shob_manage", "checkpoint", action="historyCheckpoint",
                            params={**point, "name": "After the first response"})
            assert any(row["type"] == "checkpoint" and row["text"] == "After the first response"
                       for row in saved["rows"]), saved
            fork = command("shob_manage", "checkpoint-fork", action="historyFork",
                           params={**point, "id": "", "revision": saved["revision"]})
            assert fork["session"] != history["source"] and fork["source"] == history["source"], fork
            request_point = next(row["id"] for row in saved["rows"] if row["type"] == "request")
            rewind = command("shob_manage", "checkpoint-rewind", action="historyRewind",
                             params={**point, "id": request_point, "revision": saved["revision"]})
            assert rewind["draft"] == "Return the test marker." and rewind["source"] == history["source"], rewind
            assert rewind["session"] not in (history["source"], fork["session"]), rewind
            travel = {"source": history["source"], "offset": "0", "prompt": "Return the test marker."}
            preview = command("shob_manage", "travel-preview", action="historyTravel",
                              params={**travel, "preview": "true"})
            assert preview["since"] > 0, preview
            moved = command("shob_manage", "travel-apply", action="historyTravel",
                            params={**travel, "revision": preview["revision"]})
            assert moved["draft"] == travel["prompt"] and moved["since"] == preview["since"], moved
            assert not moved["rows"] and moved["session"] != history["source"], moved
            assert command("get_state", "original-history")["sessionId"] == history["source"]

            for label, decision in [("approval-deny", "Deny"), ("approval-allow", "Approve"),
                                    ("approval-abort", None)]:
                path = project / f"{label}.txt"
                frames = start(label)
                native_id, payload = native("before", frames)
                assert payload["name"] == "write" and payload["input"]["path"] == path.name, payload
                assert payload["toolCallId"] == f"call_{label}", payload
                assert not path.exists(), path
                send("extension_ui_response", native_id, value=json.dumps({"value": None}))
                approval = until(lambda row: row["type"] == "extension_ui_request" and row["method"] == "select", frames)
                assert approval["approval"] is True and path.name in approval["title"], approval
                assert approval["toolCallId"] == payload["toolCallId"], approval
                assert not path.exists(), path
                if decision is None:
                    send("abort", "cancel-tool")
                    settled(frames, **{label: "aborted"})
                    abort_reply = next((row for row in frames
                                        if row["type"] == "response" and row.get("id") == "cancel-tool"), None)
                    if abort_reply is None:
                        response("abort", "cancel-tool")
                    else:
                        assert abort_reply["success"], abort_reply
                    # An answer from a dismissed dialog cannot authorize the interrupted write.
                    send("extension_ui_response", approval["id"], value="Approve")
                    state = command("get_state", "cancelled-state")
                    assert not state["isStreaming"] and not path.exists(), state
                    assert sum(prompt == label for prompt, _ in Fixture.requests) == 1
                else:
                    assert decision in approval["options"], approval
                    send("extension_ui_response", approval["id"], value=decision)
                    settled(frames, **{label: "completed"})
                    if decision == "Approve":
                        assert path.read_text(encoding="utf-8") == "fixture write"
                    else:
                        assert not path.exists(), path

            command("set_subagent_subscription", "subagents", level="events")
            frames = start("delegate-write")
            writes = {}
            marker = project / "child-marker.txt"
            denied = project / "child-denied.txt"
            live = {"text_delta": {}, "thinking_delta": {}, "toolcall_delta": {}}

            def observe_child(agent_id, event):
                if event["type"] != "message_update":
                    return
                update = event["assistantMessageEvent"]
                assert event["message"] == {"role": "assistant"} and "partial" not in update, event
                target = live.get(update["type"])
                if target is None or Fixture.release_children.is_set():
                    return
                target[agent_id] = target.get(agent_id, "") + update["delta"]
                if len(live["text_delta"]) == len(CHILD_TASKS) and len(live["toolcall_delta"]) == 2:
                    assert live["text_delta"] == {**dict.fromkeys(PROBES, "child-stream-probe"),
                                                  "Writer": f"Writing {marker.name}", "Denied": f"Writing {denied.name}"}, live
                    assert live["thinking_delta"] == {"Writer": "Check the path.", "Denied": "Check the path."}, live
                    assert live["toolcall_delta"] == {"Writer": '{"path": "' + marker.name,
                                                      "Denied": '{"path": "' + denied.name}, live
                    assert not Fixture.child_timeout.is_set() and not writes
                    Fixture.release_children.set()

            def handle_child(row):
                if row["type"] == "subagent_event":
                    observe_child(row["payload"]["id"], row["payload"]["event"])
                elif row["type"] == "extension_ui_request":
                    if row["method"] == "input":
                        payload = native_payload(row, "before")
                        reply = {"value": None}
                        if payload["name"] == "write":
                            agent_id = payload["agentId"]
                            assert row["agentId"] == agent_id and row["taskToolCallId"] == "launch", row
                            assert payload["toolCallId"] == "child_write" and agent_id not in writes, payload
                            writes[agent_id] = payload["input"]["path"]
                            if agent_id == "Denied":
                                reply = {"error": "The user denied the request."}
                            else:
                                assert agent_id == "Writer" and not marker.exists(), payload
                        send("extension_ui_response", row["id"], value=json.dumps(reply))
                    elif row["method"] == "select":
                        assert row["approval"] and "Approve" in row["options"], row
                        if row["toolCallId"] == "child_write":
                            assert row["agentId"] == "Writer" and row["taskToolCallId"] == "launch", row
                        else:
                            assert row["toolCallId"] == "launch" and "agentId" not in row, row
                        send("extension_ui_response", row["id"], value="Approve")
                return row["type"] == "session_settled"

            until(handle_child, frames, limit=400 * len(CHILD_TASKS))
            assert Fixture.release_children.is_set() and not Fixture.child_timeout.is_set(), live
            writer = [row["payload"]["event"] for row in frames
                      if row["type"] == "subagent_event" and row["payload"]["id"] == "Writer"]
            call = next(event for event in writer if event.get("assistantMessageEvent", {}).get("type") == "toolcall_start")
            assert call["assistantMessageEvent"]["block"]["name"] == "write", call
            message = [event for event in writer if event.get("messageId") == call["messageId"]]
            assert message[0]["type"] == "message_start" and message[-1]["type"] == "message_end", message
            updates = [event["assistantMessageEvent"] for event in message if event["type"] == "message_update"]
            args = json.loads("".join(update["delta"] for update in updates if update["type"] == "toolcall_delta"))
            assert args == {"path": marker.name, "content": "child write"}, updates
            assert any(update["type"] == "toolcall_end" and update["toolCall"]["arguments"] == args
                       for update in updates), updates
            tools = [event for event in writer if event.get("toolName") == "write"]
            assert tools[0]["type"] == "tool_execution_start" and tools[0]["args"] == args, tools
            assert any(event["type"] == "tool_execution_update" and event["partialResult"]["content"]
                       for event in tools[1:-1]), tools
            assert tools[-1]["type"] == "tool_execution_end" and not tools[-1]["isError"], tools
            assert {event["toolCallId"] for event in tools} == {"child_write"}, tools
            lifecycle = [row["payload"] for row in frames if row["type"] == "subagent_lifecycle"]
            assert writes == {"Writer": marker.name, "Denied": denied.name}, (writes, lifecycle, list(recent))
            assert marker.read_text() == "child write" and not denied.exists()
            for agent_id in writes:
                statuses = [frame["status"] for frame in lifecycle
                            if frame["parentToolCallId"] == "launch" and frame["id"] == agent_id]
                assert statuses[0] == "started" and statuses[-1] == "completed", lifecycle
            assert any(row["type"] == "subagent_progress" for row in frames)

            command("set_follow_up_mode", "one-at-a-time", mode="one-at-a-time")
            before_queue = len(Fixture.requests)
            frames = start("queue-head")
            until(lambda row: bool(text_delta(row)), frames)
            for request_id in ("queue-first", "queue-second"):
                send("prompt", request_id, message=request_id, streamingBehavior="followUp")
                response("prompt", request_id, frames)
            send("get_state", "queue-state")
            state = response("get_state", "queue-state", frames)
            assert state["isStreaming"] and state["queuedMessageCount"] == 2 and state["isSettled"] is False, state
            assert not any(row["type"] in ("prompt_result", "session_settled") for row in frames), frames
            Fixture.release_queue.set()
            settled(frames, queued_starts=2,
                    **{"queue-head": "completed", "queue-first": "completed", "queue-second": "completed"})
            assert [prompt for prompt, _ in Fixture.requests[before_queue:]] == [
                "queue-head", "queue-first", "queue-second",
            ], Fixture.requests[before_queue:]

            command("set_auto_retry", "disable-retry", enabled=False)
            frames = start("provider-replay")
            (failed,) = settled(frames, **{"provider-replay": "error"})
            assert failed["error"]["retryable"] is True and failed["error"]["provider"] == "fixture", failed
            assert "partial-provider-output" in "".join(map(text_delta, frames)), frames
            assert sum(prompt == "provider-replay" for prompt, _ in Fixture.requests) == 1
            assert not any(row["type"] == "tool_execution_start" for row in frames), frames

            # Explicit replay of this provider-only failure uses Shob's transcript instead of
            # submitting the user input twice. Never exercise /retry after an uncertain tool run.
            frames = start("manual-retry", "/retry")
            settled(frames, **{"manual-retry": "completed"})
            assert "".join(map(text_delta, frames)) == "shob-runtime-ok", frames
            replay = [body for prompt, body in Fixture.requests if prompt == "provider-replay"]
            assert len(replay) == 2, replay
            replay_messages = replay[-1]["messages"]
            assert sum(row["role"] == "user" and "provider-replay" in json.dumps(row["content"])
                       for row in replay_messages) == 1, replay_messages
            assert "partial-provider-output" not in json.dumps(replay_messages), replay_messages

            command("set_auto_retry", "enable-retry", enabled=True)
            prior_requests = len(Fixture.requests)
            for case in ("provider-auto-retry", "provider-rate-limit"):
                frames = start(case)
                settled(frames, **{case: "completed"})
                attempts = [prompt for prompt, _ in Fixture.requests[prior_requests:]]
                assert attempts == [case, case], attempts
                assert "".join(map(text_delta, frames)) == "shob-runtime-ok", frames
                prior_requests = len(Fixture.requests)

            frames = start("provider-auth")
            (failed,) = settled(frames, **{"provider-auth": "error"})
            assert failed["error"]["retryable"] is False, failed
            assert [prompt for prompt, _ in Fixture.requests[prior_requests:]] == ["provider-auth"]
        finally:
            Fixture.usage_received.set()
            Fixture.release_queue.set()
            Fixture.release_children.set()
            if child.poll() is None:
                child.terminate()
            try:
                child.wait(timeout=5)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait()
    sessions = {entry.stem.rsplit("_", 1)[1]: entry for entry in session_dir.glob("*.jsonl")}
    assert set(sessions) == {state["sessionId"], fork["session"], rewind["session"], moved["session"]}, sessions
    for session_id in sessions:
        history = run(*rpc_args, "--session", str(sessions[session_id]),
                      data='{"id":"history","type":"get_messages"}\n')
        reopened = next(row for line in history.splitlines() if line.startswith("{")
                        if (row := json.loads(line)).get("id") == "history")
        assert reopened["success"], reopened
        has_reply = session_id in (state["sessionId"], fork["session"])
        assert ("shob-runtime-ok" in json.dumps(reopened.get("data"))) == has_reply, reopened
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
    models_file = agent / "models.yml"
    saved = models_file.read_text()
    legacy = {key: value for key, value in definition.items() if key not in ("auth", "fields", "models")}
    legacy["models"] = [{"id": "fixture"}]
    models_file.write_text(json.dumps({"providers": {custom: legacy}}))
    old = models_file.read_bytes()
    recovered = providers("catalog")
    assert not recovered["configWarning"] and models_file.read_bytes() == old
    row = next(row for row in recovered["rows"] if row["provider"]["id"] == custom)
    assert row["provider"]["ready"] and any(m["id"] == "fixture" for m in row["models"]), row
    models_file.write_text(json.dumps({"providers": {custom: legacy, "broken": {"models": [{"id": "bad"}]}}}))
    partial = providers("catalog")
    assert partial["configWarning"] and any(row["provider"]["id"] == custom and row["models"]
                                            for row in partial["rows"])
    models_file.write_text("providers: [invalid")
    broken = models_file.read_bytes()
    fallback = providers("catalog")
    assert fallback["configWarning"] and any(row["provider"]["id"] == "openai" for row in fallback["rows"])
    assert providers("remove", provider=custom)["type"] == "config_error" and models_file.read_bytes() == broken
    models_file.write_text(saved)
    assert providers("remove", provider=custom)["type"] == "done"
    assert all(row["provider"]["id"] != custom for row in providers("catalog")["rows"])
    for directory, name in [(agent / "skills", "existing"), (root / "shob-skills", "added")]:
        folder = directory / name
        folder.mkdir(parents=True)
        (folder / "SKILL.md").write_text(f"---\nname: {name}\ndescription: Test {name}\n---\nTest\n")
    legacy = project / ".omp" / "skills" / "legacy-project"
    legacy.mkdir(parents=True)
    (legacy / "SKILL.md").write_text("---\nname: legacy-project\ndescription: Legacy project skill\n---\nTest\n")
    listing = json.loads(run("skills", "--skill", str(root / "shob-skills")))
    assert {"existing", "added", "legacy-project"} <= {skill["name"] for skill in listing["skills"]}, listing
    native = project / ".shob" / "skills" / "native-project"
    native.mkdir(parents=True)
    (native / "SKILL.md").write_text("---\nname: native-project\ndescription: Shob project skill\n---\nTest\n")
    listing = json.loads(run("skills", "--skill", str(root / "shob-skills")))
    assert {"existing", "added", "native-project"} <= {skill["name"] for skill in listing["skills"]}, listing
    before_complete = len(Fixture.requests)
    reply = run("complete", "--model", "fixture/fixture", "--system-prompt", "Return the test marker.",
                data="Return the marker.\n")
    assert reply.strip() == "shob-runtime-ok", reply
    assert len(Fixture.requests) == before_complete + 1 and not Fixture.requests[-1][1].get("tools")
    messages = Fixture.requests[-1][1]["messages"]
    assert len(messages) == 2 and messages[-1]["role"] == "user", messages
    assert messages[0]["content"] == "Return the test marker.", messages
    title = run("complete", "--model", "fixture/fixture", "--title",
                data="Fix the missing sidebar titles after restarting the application.")
    assert title.strip() == "shob-runtime-ok", title
    assert len(Fixture.requests) == before_complete + 2 and not Fixture.requests[-1][1].get("tools")
    assert "missing sidebar titles" in json.dumps(Fixture.requests[-1][1]["messages"])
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
    print("Desktop RPC v2, subagent streaming, approval, cancellation, queue ordering, provider recovery, resume, catalog, skills,"
          " isolated completion and CLI rejection passed.")
