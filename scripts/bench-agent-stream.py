#!/usr/bin/env python3
"""Run the Shob bridge benchmark against a deterministic local SSE endpoint.

Build with cargo test --locked --bin shob --no-run, then pass the printed
test executable. Use --tools-only for native tool baselines or --tool-workflow
to compare separate calls, grouped calls, and one-pass grep. Pass --cli
with the path to the pinned OMP binary to compare against direct OMP RPC.
"""

import argparse
import hashlib
import http.server
import json
import os
from pathlib import Path
import re
import resource
import socket
import subprocess
import tempfile
import threading
import time

PROMPT = "Say x sixteen times."
BURST_PROMPT = "Burst 512 tokens."
TOKENS = 16
BURST_TOKENS = 512
SAMPLES = 12
TOOL_SAMPLES = 5  # Must match loopback_tool_latency_benchmark.
TOOL_WORKLOADS = {
    "Benchmark short shell.": [("bash", {"command": "printf ready"})],
    "Benchmark independent reads.": [
        ("read", {"path": "alpha.txt"}), ("read", {"path": "beta.txt"}),
    ],
    "Benchmark noisy failure.": [("bash", {"command": (
        "i=0; while [ \"$i\" -lt 64 ]; do "
        "printf 'stdout-%s\\n' \"$i\"; printf 'stderr-%s\\n' \"$i\" >&2; "
        "i=$((i + 1)); done; exit 7"
    )})],
    # The bounded wait is the workload; the benchmark does not assert its timing.
    "Benchmark long shell.": [("bash", {"command": (
        "printf 'started\\n'; sleep 1; printf 'finished\\n'"
    )})],
}


WORKFLOW_PROMPTS = {
    "Benchmark separate search and read.": ("separate", 3),
    "Benchmark grouped search and read.": ("grouped", 2),
    "Benchmark one-pass context search.": ("context", 2),
    "Benchmark direct context search.": ("direct", 2),
}
WORKFLOW_SAMPLES = 21  # Includes one cold turn; must match loopback_tool_workflow_benchmark.
WORKFLOW_HIT = r"^# (workflow-\d{2}-[a-z]+\.txt)\n\*1\|workflow_marker$"


def workflow_files(sample):
    return {f"workflow-{sample}-alpha.txt": "engine=113", f"workflow-{sample}-beta.txt": "engine=127"}


def workflow_reply(messages, sample, variant):
    files = workflow_files(sample)
    answer = "\n".join(f"{path}:2 {value}" for path, value in files.items())
    user_index = next(i for i in range(len(messages) - 1, -1, -1) if messages[i]["role"] == "user")
    turn = messages[user_index + 1:]
    results = [message for message in turn if message["role"] == "tool"]
    if not results:
        # OMP scopes grep with a path glob. Compare fetching both lines by
        # alternation with a single multiline match that requires adjacency.
        pattern = {
            "context": r"workflow_marker|engine=\d+",
            "direct": "workflow_marker\n" + r"engine=\d+",
        }.get(variant, "workflow_marker")
        calls = [("grep", {"pattern": pattern, "path": f"workflow-{sample}-*.txt"})]
        if variant == "grouped":
            calls.extend(("read", {"path": path}) for path in files)
        return calls, None

    evidence = [result["content"].strip() for result in results]
    if variant in {"context", "direct"}:
        prefix = "*" if variant == "context" else " "
        expected = [f"# {path}\n*1|workflow_marker\n{prefix}2|{value}" for path, value in files.items()]
        if len(evidence) == 1 and sorted(evidence[0].split("\n\n")) == sorted(expected):
            return None, answer
    else:
        paths = sorted(re.findall(WORKFLOW_HIT, evidence[0], re.M))
        if paths == sorted(files):
            if variant == "separate" and len(evidence) == 1:
                return [("read", {"path": path}) for path in paths], None
            if evidence[1:] == ["workflow_marker\n" + files[path] for path in paths]:
                return None, answer
    raise ValueError(f"Unexpected workflow evidence: {results!r}")


def message_text(parts):
    # OMP injects a separate date/cwd reminder before the original user text.
    return "".join(part.get("text", "") for part in parts
                   if not part.get("text", "").startswith("<system-reminder>"))


class Fixture(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def gemini(self, body, digest):
        # Use Google's native transport: the model must receive each tool
        # result alongside its original signed function call on the next hop.
        contents = body["contents"]
        parts = contents[-1]["parts"]
        signatures = ["YWxwaGE=", "YmV0YQ=="]
        if not body.get("tools"):
            reply = [{"text": "Fixture"}]
        elif body["generationConfig"]["thinkingConfig"].get("thinkingLevel") != "LOW":
            self.send_error(400, "Expected low Gemini thinking")
            return
        elif "functionResponse" not in parts[0]:
            prompt = message_text(parts)
            if prompt != "Run two benchmark tools.":
                self.send_error(400, "Unexpected Gemini prompt")
                return
            self.server.requests.append((digest, prompt))
            reply = [
                {"functionCall": {"name": "read", "args": {"path": path}}, "thoughtSignature": signature}
                for path, signature in zip(("alpha.txt", "beta.txt"), signatures)
            ]
        else:
            self.server.requests.append((digest, message_text(contents[-3]["parts"])))
            calls = contents[-2]["parts"]
            results = [part["functionResponse"] for part in parts]
            if ([call.get("thoughtSignature") for call in calls] != signatures
                    or [call["functionCall"]["id"] for call in calls] != [result["id"] for result in results]
                    or [result["response"]["output"] for result in results] != ["113", "127"]):
                self.send_error(400, "Missing signed Gemini calls or incorrect read results")
                return
            reply = [{"text": "x" * TOKENS}]
        candidate = {"index": 0, "content": {"role": "model", "parts": reply}, "finishReason": "STOP"}
        frame = ("data: " + json.dumps({"candidates": [candidate]}) + "\n\n").encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(frame)))
        self.end_headers()
        self.wfile.write(frame)

    def do_POST(self):
        self.connection.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        request = self.rfile.read(int(self.headers["Content-Length"]))
        body = json.loads(request)
        digest = hashlib.sha256(json.dumps(body, sort_keys=True).encode()).hexdigest()
        if self.path.startswith("/google/models/gemini-3.8-flash:streamGenerateContent"):
            return self.gemini(body, digest)
        for message in body.get("messages", []):
            content = message.get("content")
            if isinstance(content, list):
                message["content"] = message_text(content)
        # Only the current (last) user prompt selects the fixture behavior;
        # history may still contain an earlier prompt with a different role.
        prompts = [
            message.get("content")
            for message in reversed(body.get("messages", []))
            if message.get("role") == "user"
            and isinstance(message.get("content"), str)
        ][:1]
        # Capability probes and auxiliary title requests carry no tool
        # declarations and are not foreground turns.
        if body.get("tools"):
            self.server.requests.append((digest, prompts[0]))
        else:
            prompts = []
        prompt = prompts[0] if prompts else None
        burst = any(BURST_PROMPT in prompt for prompt in prompts)
        slow = any("Slow 200 tokens." in prompt for prompt in prompts)
        messages = body.get("messages", [])
        workload = TOOL_WORKLOADS.get(prompt)
        tools = workload if workload and messages[-1]["role"] != "tool" else None
        answer = None if prompts else "Fixture"
        workflow, _, sample = (prompt or "").rpartition(" ")
        if workflow in WORKFLOW_PROMPTS:
            try:
                tools, answer = workflow_reply(messages, sample, WORKFLOW_PROMPTS[workflow][0])
            except (ValueError, KeyError) as error:
                print(f"{prompt} {error}", flush=True)
                self.send_error(400)
                return
            # Artificial provider wait is part of the workload, not a timing assertion.
            if self.server.workflow_provider_delay:
                time.sleep(self.server.workflow_provider_delay)
        elif prompt == "Plan the Rust fixture change.":
            advertised = {tool["function"]["name"] for tool in body.get("tools", [])}
            system = "\n".join(message["content"] for message in messages
                               if message["role"] in ("system", "developer"))
            if "propose_plan" not in advertised or "Plan Mode is active." not in system:
                self.send_error(400, "Missing the desktop Plan Mode tool or instructions")
                return
            last = messages[-1]
            if last["role"] != "tool":
                tools = [("write", {"path": "rust-plan-marker.txt", "content": "unauthorized"})]
            elif "Plan Mode only permits" in last["content"]:
                tools = [("propose_plan", {"markdown": "# Rust fixture\n\nWrite and verify the Rust marker."})]
            elif "Write and verify the Rust marker." in last["content"]:
                answer = "Ready for approval."
            else:
                self.send_error(400, "Unexpected Rust Plan Mode tool result")
                return
        elif prompt is not None and prompt.startswith("Implement this approved plan."):
            if "# Rust fixture\n\nWrite and verify the Rust marker." not in prompt:
                self.send_error(400, "Missing the approved Rust plan")
                return
            if messages[-1]["role"] != "tool":
                tools = [("write", {"path": "rust-plan-marker.txt", "content": "approved"})]
            else:
                answer = "Done."
        elif "Plan the fixture change." in prompts:
            advertised = {tool["function"]["name"] for tool in body.get("tools", [])}
            if not {"propose", "read", "grep", "write", "edit", "lsp"} <= advertised or {
                    "propose_plan", "bash", "eval", "task"} & advertised:
                self.send_error(400, f"Unexpected OMP Plan tool declarations: {sorted(advertised)}")
                return
            system = "\n".join(message["content"] for message in messages if message["role"] in ("system", "developer"))
            context = "\n".join(message["content"] for message in messages if message["role"] in ("system", "developer", "user"))
            if "You are Shob." not in system or "Plan mode active." not in context:
                self.send_error(400, "Missing Shob identity or native OMP Plan instructions")
                return
            if messages[-1]["role"] == "tool":
                batch = next(m["tool_calls"] for m in reversed(messages) if m.get("tool_calls"))
                last_call = batch[0]["function"]["name"]
                if last_call == "propose":
                    answer = "Ready for approval."
                elif last_call == "write":
                    tools = [("propose", {"title": "fixture-change"})]
                else:
                    # A denied call may not publish a ToolStart in chat. Confirm the actual
                    # tool results that OMP fed back, not only the absence of side effects.
                    denied = [call for call in batch if call["function"]["name"] in ("edit", "write")]
                    for call in denied:
                        result = next((m["content"] for m in messages if m.get("tool_call_id") == call["id"]), "")
                        if "plan mode" not in result.lower():
                            self.send_error(400, "Plan write/edit was not explicitly blocked")
                            return
                    tools = [("write", {"path": "local://fixture-change-plan.md",
                                       "content": "# Change the fixture\n\nWrite and verify the marker file."})]
            else:
                tools = [
                    ("read", {"path": "alpha.txt"}),
                    ("read", {"path": "beta.txt"}),
                    ("read", {"path": "fixture.txt"}),
                    ("edit", {"path": "fixture.txt", "old_string": "benchmark fixture", "new_string": "changed"}),
                    ("write", {"path": "plan-marker.txt", "content": "unauthorized"}),
                ]
        elif any(prompt.startswith("Implement the approved plan now.") for prompt in prompts):
            context = "\n".join(message["content"] for message in messages if message["role"] in ("system", "developer", "user"))
            if messages[-1]["role"] != "tool" and (
                    "Approved plan inlined below" not in context or "Write and verify the marker file." not in context):
                self.send_error(400, "Missing the approved OMP plan")
                return
            if messages[-1]["role"] != "tool":
                tools = [("write", {"path": "direct-marker.txt", "content": "approved"})]
            elif json.loads(messages[-2]["tool_calls"][0]["function"]["arguments"])["path"] == "direct-marker.txt":
                tools = [("write", {"path": "plan-marker.txt", "content": "written"})]
        fail = "Fail request." in prompts
        if "Check switched provider history." in prompts:
            prior_turn = any(
                message["role"] == "user" and message.get("content") == "Remember the switch fixture."
                for message in messages
            )
            prior_answer = any(
                message["role"] == "assistant" and message.get("content") == "x" * TOKENS
                for message in messages
            )
            fail = (
                body.get("model") != "switched"
                or not self.path.startswith("/second/")
                or not prior_turn
                or not prior_answer
            )
        if fail:
            self.send_response(400)
            self.send_header("Content-Type", "text/plain")
            self.send_header("Content-Length", "4")
            self.end_headers()
            self.wfile.write(b"boom")
            return
        tokens = BURST_TOKENS if burst else (200 if slow else TOKENS)
        delay = 0.0 if burst else (0.01 if slow else 0.003)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Transfer-Encoding", "chunked")
        self.end_headers()

        def send(data):
            try:
                self.wfile.write(f"{len(data):x}\r\n".encode() + data + b"\r\n")
                self.wfile.flush()
                return True
            except (BrokenPipeError, ConnectionResetError):
                return False

        token = {
            "id": "bench",
            "object": "chat.completion.chunk",
            "created": 0,
            "model": body["model"],
            "choices": [{"index": 0, "delta": {"content": "x"}, "finish_reason": None}],
        }
        if tools:
            calls = [
                {
                    "index": index,
                    "id": f"call_bench_{len(messages)}_{index}",
                    "type": "function",
                    "function": {"name": name, "arguments": json.dumps(arguments)},
                }
                for index, (name, arguments) in enumerate(tools)
            ]
            token["choices"][0]["delta"] = {"tool_calls": calls}
            frame = ("data: " + json.dumps(token) + "\n\n").encode()
            end = (
                b'data: {"choices":[{"index":0,"delta":{},"finish_reason":"tool_calls"}]}\n\n'
                b"data: [DONE]\n\n"
            )
            if send(frame) and send(end):
                self.wfile.write(b"0\r\n\r\n")
            return
        if answer is not None:
            token["choices"][0]["delta"]["content"] = answer
            tokens, delay = 1, 0
        if burst:
            # Repeating one character trips OMP's repetition guard. A numbered
            # sequence also catches lost, duplicated and reordered deltas.
            data = bytearray()
            for char in "".join(f"{i:04}" for i in range(tokens // 4)):
                token["choices"][0]["delta"]["content"] = char
                data.extend(("data: " + json.dumps(token) + "\n\n").encode())
            if not send(data):
                return
        else:
            frame = ("data: " + json.dumps(token) + "\n\n").encode()
            for _ in range(tokens):
                if not send(frame):
                    return
                time.sleep(delay)
        if send(b'data: {"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}\n\ndata: [DONE]\n\n'):
            self.wfile.write(b"0\r\n\r\n")


def print_resources(before):
    after = resource.getrusage(resource.RUSAGE_CHILDREN)
    print(f"cpu user={after.ru_utime - before.ru_utime:.4f}s "
          f"sys={after.ru_stime - before.ru_stime:.4f}s "
          f"children_peak_rss_kib={after.ru_maxrss}", flush=True)


def benchmark_cli(executable, env, cwd):
    args = [executable, "--mode", "rpc", "--offline", "--no-extensions",
            "--model", "bench/fixture", "--no-title", "--no-session", "--no-lsp"]
    for sample in range(SAMPLES):
        cold_start = time.perf_counter_ns()
        with subprocess.Popen(args, cwd=cwd, env=env, stdin=subprocess.PIPE,
                              stdout=subprocess.PIPE, text=True) as cli:
            spawn = (time.perf_counter_ns() - cold_start) // 1000
            timeout = threading.Timer(15, cli.kill)
            timeout.start()
            try:
                for turn in range(2):
                    start = cold_start if turn == 0 else time.perf_counter_ns()
                    cli.stdin.write(json.dumps({"type": "prompt", "id": str(turn), "message": PROMPT}) + "\n")
                    cli.stdin.flush()
                    first = last = max_gap = count = 0
                    for line in cli.stdout:
                        record = json.loads(line)
                        if record["type"] == "message_update":
                            delta = record["assistantMessageEvent"]
                            if delta["type"] == "text_delta":
                                count += len(delta["delta"])
                                now = (time.perf_counter_ns() - start) // 1000
                                first = first or now
                                if last:
                                    max_gap = max(max_gap, now - last)
                                last = now
                        elif record["type"] == "prompt_result" and record["id"] == str(turn):
                            assert record["status"] == "completed", record
                            break
                        elif record["type"] == "response" and not record["success"]:
                            raise RuntimeError(record.get("error", "RPC failed"))
                    assert count == TOKENS, (sample, turn, count)
                    total = (time.perf_counter_ns() - start) // 1000
                    print(f"cli sample={sample} turn={turn} spawn_us={spawn} "
                          f"ttft_us={first} last_us={last} total_us={total} max_gap_us={max_gap}")
            finally:
                timeout.cancel()
                cli.terminate()
                cli.wait(timeout=5)


def benchmark_tools(executable, env, server):
    # These baselines exercise the native bridge, even in a run comparing RPC.
    env = dict(env, SHOB_STREAM_TIMINGS="1")
    start = len(server.requests)
    subprocess.run([executable, "loopback_tool_latency_benchmark", "--ignored", "--nocapture"],
                   env=env, check=True, timeout=60)
    prompts = [prompt for _, prompt in server.requests[start:]]
    assert prompts == [prompt for prompt in TOOL_WORKLOADS for _ in range(2 * TOOL_SAMPLES)], prompts


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("test_executable", type=lambda value: str(Path(value).resolve()))
    parser.add_argument("--cli", metavar="OMP", type=lambda value: str(Path(value).resolve()))
    parser.add_argument("--settle", action="store_true", help="allow baseline completion to settle between turns")
    only = parser.add_mutually_exclusive_group()
    only.add_argument("--plan-mode", action="store_true", help="run only the native Plan Mode tool-policy fixture")
    only.add_argument("--tools-only", action="store_true", help="run only the native tool latency baselines")
    only.add_argument("--tool-feedback", action="store_true", help="measure headless GPUI tool feedback")
    only.add_argument("--tool-workflow", action="store_true", help="compare separate calls, grouped calls, and context grep")
    only.add_argument("--rust-worker", metavar="WORKER", type=lambda value: str(Path(value).resolve()),
                      help="verify actual desktop bridge prewarming and session restore with the Rust worker")
    only.add_argument("--rust-bundled", action="store_true",
                      help="verify a desktop test executable with a bundled Rust worker")
    parser.add_argument("--workflow-provider-delay-ms", type=int, default=0,
                        help="simulate 0–500 ms of model latency per request (default: 0)")
    args = parser.parse_args()
    if not 0 <= args.workflow_provider_delay_ms <= 500:
        parser.error("--workflow-provider-delay-ms must be between 0 and 500")
    if args.workflow_provider_delay_ms and not args.tool_workflow:
        parser.error("--workflow-provider-delay-ms requires --tool-workflow")
    if args.tool_workflow and args.cli:
        parser.error("--tool-workflow measures native chat only")
    with tempfile.TemporaryDirectory() as tmp, http.server.ThreadingHTTPServer(
        ("127.0.0.1", 0), Fixture
    ) as server:
        server.requests = []
        server.workflow_provider_delay = args.workflow_provider_delay_ms / 1000
        threading.Thread(target=server.serve_forever, daemon=True).start()
        config = Path(tmp, "config")
        config.mkdir()
        cwd = Path(tmp, "project")
        cwd.mkdir()
        (cwd / "fixture.txt").write_text("benchmark fixture\n")
        (cwd / "alpha.txt").write_text("113\n")
        (cwd / "beta.txt").write_text("127\n")
        providers = {
            name: {
                "api": "openai-completions",
                "baseUrl": f"http://127.0.0.1:{server.server_port}{route}/v1",
                "apiKey": "loopback",
                "models": [{"id": model, "reasoning": False}],
            }
            for name, model, route in (
                ("bench", "fixture", ""),
                ("bench-second", "switched", "/second"),
            )
        }
        providers["bench-gemini"] = {
            "api": "google-generative-ai",
            "baseUrl": f"http://127.0.0.1:{server.server_port}/google",
            "apiKey": "loopback",
            "models": [{"id": "gemini-3.8-flash", "reasoning": True}],
        }
        (config / "models.yml").write_text(json.dumps({"providers": providers}))
        home = Path(tmp, "home")
        home.mkdir()
        # Start from an allowlist: neither Shob nor any child may discover
        # user credentials, auth brokers, extensions, profiles or user config.
        env = {key: os.environ[key] for key in (
            "PATH", "LANG", "LC_ALL", "TZ", "SYSTEMROOT", "WINDIR", "LD_LIBRARY_PATH",
        ) if key in os.environ}
        env.update(HOME=str(home), USERPROFILE=str(home), TMPDIR=tmp,
                   SHOB_CODING_AGENT_DIR=str(config), SHOB_CONFIG_DIR=".shob-provider",
                   SHOB_OFFLINE="1", OMP_OFFLINE="1", NO_PROXY="127.0.0.1",
                   OMP_DAEMON_DIR=str(Path(tmp, "daemon")),
                   HTTP_PROXY="http://127.0.0.1:1", HTTPS_PROXY="http://127.0.0.1:1",
                   PI_CODING_AGENT_SESSION_DIR=str(Path(tmp, "sessions")),
                   SHOB_DATA_DIR=str(Path(tmp, "shob")), SHOB_DISABLE_RESTORE="1",
                   SHOB_BENCH_CWD=str(cwd))
        if args.rust_worker or args.rust_bundled:
            (config / "models.json").write_text(json.dumps({"providers": {
                name: providers[name] for name in ("bench", "bench-second")
            }}), encoding="utf-8")
            if args.rust_worker:
                env["SHOB_RUST_AGENT_WORKER"] = args.rust_worker
            subprocess.run([args.test_executable, "loopback_provider_switch_keeps_context",
                            "--ignored", "--nocapture"], env=env, check=True, timeout=30)
            prompts = [prompt for _, prompt in server.requests]
            assert prompts == ["Remember the switch fixture.", "Check switched provider history."], prompts
            print("Desktop bridge prewarming, switching providers, and resuming Rust history passed.")
            subprocess.run([args.test_executable, "loopback_rust_plan_uses_desktop_approval",
                            "--ignored", "--nocapture"], env=env, check=True, timeout=30)
            print("Desktop Plan Mode blocked writes until approval with the Rust worker.")
            return
        if args.tool_feedback:
            env["SHOB_STREAM_TIMINGS"] = "1"
            subprocess.run([args.test_executable, "tool_feedback_frame_benchmark", "--ignored", "--nocapture"],
                           env=env, check=True, timeout=60)
            return
        if args.plan_mode:
            (config / "config.yml").write_text("edit:\n  mode: replace\n")
            subprocess.run([args.test_executable, "loopback_plan_mode_blocks_writes_until_approval",
                            "--ignored", "--nocapture"], env=env, check=True, timeout=60)
            prompts = [prompt for _, prompt in server.requests]
            assert prompts[:4] == ["Plan the fixture change."] * 4, prompts
            assert len(prompts) == 7 and all(
                prompt.startswith("Implement the approved plan now.") for prompt in prompts[4:]
            ), prompts
            return
        if args.tool_workflow:
            for sample in range(WORKFLOW_SAMPLES):
                for path, value in workflow_files(f"{sample:02}").items():
                    (cwd / path).write_text(f"workflow_marker\n{value}\n", encoding="utf-8")
            print(f"workflow simulated_provider_delay_ms={args.workflow_provider_delay_ms}", flush=True)
            subprocess.run([args.test_executable, "loopback_tool_workflow_benchmark", "--ignored", "--nocapture"],
                           env=env, check=True, timeout=120)
            prompts = [prompt for _, prompt in server.requests]
            expected = [f"{prompt} {sample:02}" for sample in range(WORKFLOW_SAMPLES)
                        for prompt, (_, count) in WORKFLOW_PROMPTS.items() for _ in range(count)]
            assert prompts == expected, prompts
            for variant, count in WORKFLOW_PROMPTS.values():
                print(f"workflow variant={variant} provider_requests_per_turn={count} samples={WORKFLOW_SAMPLES}")
            return
        if args.tools_only:
            benchmark_tools(args.test_executable, env, server)
            return
        if args.settle:
            env["SHOB_BENCH_SETTLE"] = "1"
        before = resource.getrusage(resource.RUSAGE_CHILDREN)
        subprocess.run([args.test_executable, "loopback_agent_stream_benchmark",
                        "--ignored", "--nocapture"], env=env, check=True, timeout=60)
        print_resources(before)
        before = resource.getrusage(resource.RUSAGE_CHILDREN)
        subprocess.run([args.test_executable, "slow_reader_writer_benchmark",
                        "--ignored", "--nocapture"], env=env, check=True, timeout=60)
        print_resources(before)
        expected = SAMPLES * 2 + 8 * 3 + 1 + 2 + 2  # cancellation, concurrent panes, failure/recovery
        assert len(server.requests) == expected, server.requests
        if args.cli:
            before = resource.getrusage(resource.RUSAGE_CHILDREN)
            benchmark_cli(args.cli, env, cwd)
            print_resources(before)
            direct = server.requests[expected:]
            primary = SAMPLES * 2
            assert len(direct) == primary, direct
            print(f"matching JSON requests: "
                  f"{sum(left[0] == right[0] for left, right in zip(server.requests[:primary], direct))}"
                  f"/{primary}")
        benchmark_tools(args.test_executable, env, server)
        start = len(server.requests)
        subprocess.run([args.test_executable, "loopback_gemini_tool_round_trip",
                        "--ignored", "--nocapture"], env=env, check=True, timeout=60)
        subprocess.run([args.test_executable, "loopback_provider_switch_keeps_context",
                        "--ignored", "--nocapture"], env=env, check=True, timeout=60)
        prompts = [prompt for _, prompt in server.requests[start:]]
        assert prompts == ["Run two benchmark tools."] * 4 + [
            "Remember the switch fixture.", "Check switched provider history."
        ], prompts


if __name__ == "__main__":
    main()
