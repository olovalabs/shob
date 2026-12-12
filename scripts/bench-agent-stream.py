#!/usr/bin/env python3
"""Run the Shob bridge benchmark against a deterministic local SSE endpoint.

Build with cargo test --locked --bin shob --no-run, then pass the printed
test executable. Use --tools-only for native tool baselines or --tool-workflow
to compare separate calls, grouped calls, and one-pass grep. Pass --cli
with the path to a Shob binary to run a matching RPC workload or to select the
subprocess backend with --rpc.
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
        ("read", {"path": "alpha.txt", "fresh": True}), ("read", {"path": "beta.txt", "fresh": True}),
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
WORKFLOW_HIT = r"^(workflow-\d{2}-[a-z]+\.txt):(\d+): workflow_marker$"


def workflow_files(sample):
    return {f"workflow-{sample}-alpha.txt": "engine=113", f"workflow-{sample}-beta.txt": "engine=127"}


def workflow_reply(messages, sample, variant):
    files = workflow_files(sample)
    answer = "\n".join(f"{path}:2 {value}" for path, value in files.items())
    user_index = next(i for i in range(len(messages) - 1, -1, -1) if messages[i]["role"] == "user")
    turn = messages[user_index + 1:]
    results = [message for message in turn if message["role"] == "tool"]
    if not results:
        grep = {"pattern": "workflow_marker", "literal": True, "glob": f"workflow-{sample}-*.txt"}
        if variant in {"separate", "context", "direct"}:
            if variant != "separate":
                grep["afterContext"] = 1
            if variant == "direct":
                return [("grep", grep)], None
            return [("codemode", {"code": f"return await tools.grep({json.dumps(grep)});"})], None
        script = (
            '// @options: {"timeout_ms":5000}\n'
            f"const matches = await tools.grep({json.dumps(grep)});\n"
            f"const hits = [...matches.matchAll(/{WORKFLOW_HIT}/gm)];\n"
            "return (await Promise.all(hits.map(async ([, path, line]) => "
            "`${path}:${Number(line) + 1} ${(await tools.read({path})).trim().split('\\n')[Number(line)]}`)))"
            ".sort().join('\\n');"
        )
        return [("codemode", {"code": script})], None
    if variant != "separate" and len(results) == 1:
        output = re.sub(r"^Script completed \(\d+ ms\)\n", "", results[0]["content"]).strip()
        if variant in {"context", "direct"}:
            expected = "\n".join(f"{path}:1: workflow_marker\n{path}-2- {value}"
                                 for path, value in files.items())
        else:
            expected = answer
        if output == expected:
            return None, answer
    if variant == "separate":
        hits = re.findall(WORKFLOW_HIT, results[0]["content"], re.M)
        paths = sorted(path for path, line in hits if line == "1")
        if paths == sorted(files):
            if len(results) == 1:
                script = f"return await Promise.all({json.dumps(paths)}.map(path => tools.read({{path}})));"
                return [("codemode", {"code": script})], None
            if len(results) == 2:
                output = re.sub(r"^Script completed \(\d+ ms\)\n", "", results[1]["content"])
                if [part.strip() for part in json.loads(output)] == [
                    "workflow_marker\n" + files[path] for path in paths
                ]:
                    return None, answer
    raise ValueError(f"Unexpected workflow evidence: {results!r}")


class Fixture(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def do_POST(self):
        self.connection.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        request = self.rfile.read(int(self.headers["Content-Length"]))
        body = json.loads(request)
        canonical = json.dumps(body, sort_keys=True).encode()
        # Only the current (last) user prompt selects the fixture behavior;
        # history may still contain an earlier prompt with a different role.
        prompts = [
            message.get("content")
            for message in reversed(body.get("messages", []))
            if message.get("role") == "user"
            and isinstance(message.get("content"), str)
        ][:1]
        prompt = prompts[0] if prompts else None
        self.server.requests.append((hashlib.sha256(canonical).hexdigest(), prompt))
        burst = any(BURST_PROMPT in prompt for prompt in prompts)
        slow = any("Slow 200 tokens." in prompt for prompt in prompts)
        gemini = body.get("model") == "gemini-3.8-flash"
        run_tools = any("Run two benchmark tools." in prompt for prompt in prompts)
        messages = body.get("messages", [])
        request_tools = run_tools and messages and messages[-1]["role"] != "tool"
        workload = TOOL_WORKLOADS.get(prompt)
        tools = workload if workload and messages[-1]["role"] != "tool" else None
        answer = None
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
        elif "Plan the fixture change." in prompts:
            advertised = {tool["function"]["name"] for tool in body.get("tools", [])}
            if not {"codemode", "propose_plan", "read", "grep", "write", "batch", "ast_grep", "edit_many"} <= advertised:
                self.send_error(400, f"Unexpected Plan Mode tool declarations: {sorted(advertised)}")
                return
            system = "\n".join(message["content"] for message in messages if message["role"] == "system")
            standalone, _, _ = system.partition("\nGuidelines:")
            tool_lines = {line.partition(" — ")[0].strip() for line in standalone.splitlines()}
            if not {"- read", "- grep", "- write", "- batch"} <= tool_lines:
                self.send_error(400, "System prompt is missing direct workspace tools")
                return
            if messages[-1]["role"] == "tool":
                tools = [("propose_plan", {"markdown": "# Change the fixture\n\nWrite and verify the marker file."})]
            else:
                tools = [("codemode", {"code": (
                             '// @options: {"timeout_ms": 5000}\n'
                             "if (!describeTool('read')?.parameters || !(await searchTools('read')).length) "
                             "throw Error('missing tool discovery'); "
                             "const [a, b] = await Promise.all(["
                             "tools.read({path: 'alpha.txt'}), tools.read({path: 'beta.txt'})]); "
                             "if (typeof require !== 'undefined' || typeof fetch !== 'undefined' || tools.codemode) "
                             "throw Error('unexpected host capability'); "
                             "const path = a.length && b.length ? 'fixture.txt' : 'missing'; "
                             "text(await tools.read({path})); "
                             "try { await tools.write({path: 'plan-marker.txt', content: 'unauthorized'}); } "
                             "catch (error) { return error.message; }"
                         )})]
        elif any(prompt.startswith("Implement this approved plan.") for prompt in prompts):
            if messages[-1]["role"] != "tool":
                tools = [("write", {"path": "direct-marker.txt", "content": "approved"})]
            elif messages[-2]["tool_calls"][0]["function"]["name"] == "write":
                tools = [("codemode", {"code": "return await tools.write({path: 'plan-marker.txt', content: 'written'});"})]
        fail = any("Fail request." in prompt for prompt in prompts)
        if gemini and run_tools:
            fail = body.get("extra_body", {}).get("google", {}).get("thinking_config", {}).get("thinking_level") != "low"
            if not request_tools:
                assistant = next(message for message in reversed(messages) if message["role"] == "assistant")
                signatures = [call["extra_content"]["google"]["thought_signature"] for call in assistant["tool_calls"]]
                results = [message["content"] for message in messages[-2:] if message["role"] == "tool"]
                fail |= signatures != ["fixture-0", "fixture-1"] or not all(
                    any(value in result for result in results) for value in ("113", "127")
                )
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
        if request_tools or tools:
            tools = tools or ([("read", {"path": "alpha.txt"}), ("read", {"path": "beta.txt"})] if gemini else [
                ("read", {"path": "fixture.txt"}),
                ("bash", {"command": "printf ready"}),
            ])
            calls = [
                {
                    "index": index,
                    "id": f"call_bench_{len(messages)}_{index}",
                    "type": "function",
                    "function": {"name": name, "arguments": json.dumps(arguments)},
                }
                for index, (name, arguments) in enumerate(tools)
            ]
            if gemini:
                for index, call in enumerate(calls):
                    del call["index"]
                    call["extra_content"] = {"google": {"thought_signature": f"fixture-{index}"}}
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
        frame = ("data: " + json.dumps(token) + "\n\n").encode()
        if burst:
            if not send(frame * tokens):
                return
        else:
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
    source = Path(__file__).resolve().parent.parent / "src" / "agent_ui.rs"
    catalog = re.search(r'CATALOG_PROMPT: &str = r#"(.*?)"#;', source.read_text(), re.S)[1]
    args = [executable, "--mode", "rpc", "--offline", "--no-extensions",
            "--model", "bench/fixture", "--append-system-prompt", catalog]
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
                    cli.stdin.write(json.dumps({"type": "prompt", "message": PROMPT}) + "\n")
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
                        elif record["type"] == "agent_settled":
                            assert record["outcome"] == "completed", record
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
    env.pop("SHOB_AGENT_BACKEND", None)
    start = len(server.requests)
    subprocess.run([executable, "loopback_tool_latency_benchmark", "--ignored", "--nocapture"],
                   env=env, check=True, timeout=60)
    prompts = [prompt for _, prompt in server.requests[start:]]
    assert prompts == [prompt for prompt in TOOL_WORKLOADS for _ in range(2 * TOOL_SAMPLES)], prompts


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("test_executable", type=lambda value: str(Path(value).resolve()))
    parser.add_argument("--cli", metavar="SHOB", type=lambda value: str(Path(value).resolve()))
    parser.add_argument("--rpc", action="store_true", help="use the subprocess RPC bridge")
    parser.add_argument("--settle", action="store_true", help="allow baseline completion to settle between turns")
    only = parser.add_mutually_exclusive_group()
    only.add_argument("--plan-mode", action="store_true", help="run only the embedded Plan Mode tool-policy fixture")
    only.add_argument("--tools-only", action="store_true", help="run only the native tool latency baselines")
    only.add_argument("--tool-feedback", action="store_true", help="measure headless GPUI tool feedback")
    only.add_argument("--tool-workflow", action="store_true", help="compare separate calls, grouped calls, and context grep")
    parser.add_argument("--workflow-provider-delay-ms", type=int, default=0,
                        help="simulate 0–500 ms of model latency per request (default: 0)")
    args = parser.parse_args()
    if not 0 <= args.workflow_provider_delay_ms <= 500:
        parser.error("--workflow-provider-delay-ms must be between 0 and 500")
    if args.workflow_provider_delay_ms and not args.tool_workflow:
        parser.error("--workflow-provider-delay-ms requires --tool-workflow")
    if args.tool_workflow and (args.rpc or args.cli):
        parser.error("--tool-workflow measures the embedded backend only")
    if args.rpc and not args.cli:
        parser.error("--rpc requires --cli pointing to a built Shob binary")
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
                "models": [{"id": model}],
            }
            for name, model, route in (
                ("bench", "fixture", ""),
                ("bench-second", "switched", "/second"),
            )
        }
        providers["google"] = {
            "api": "openai-completions",
            "baseUrl": f"http://127.0.0.1:{server.server_port}/google/v1",
            "apiKey": "loopback",
            "models": [{"id": "gemini-3.8-flash", "reasoning": True}],
        }
        (config / "models.json").write_text(json.dumps({"providers": providers}))
        env = dict(os.environ, SHOB_CODING_AGENT_DIR=str(config),
                   SHOB_CODING_AGENT_SESSION_DIR=str(Path(tmp, "sessions")),
                   SHOB_DATA_DIR=str(Path(tmp, "shob")), SHOB_DISABLE_RESTORE="1",
                   SHOB_BENCH_CWD=str(cwd))
        for key in ("SHOB_AGENT_BACKEND", "SHOB_BENCH_SETTLE", "SHOB_STREAM_TIMINGS"):
            env.pop(key, None)
        if args.tool_feedback:
            env["SHOB_STREAM_TIMINGS"] = "1"
            subprocess.run([args.test_executable, "tool_feedback_frame_benchmark", "--ignored", "--nocapture"],
                           env=env, check=True, timeout=60)
            return
        if args.plan_mode:
            subprocess.run([args.test_executable, "loopback_plan_mode_blocks_writes_until_approval",
                            "--ignored", "--nocapture"], env=env, check=True, timeout=60)
            assert len(server.requests) == 5, server.requests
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
        # Keep the direct-tool latency and protocol baselines independent of Codemode.
        (config / "settings.json").write_text(json.dumps({"defaultTools": ["read", "bash"]}))
        if args.tools_only:
            benchmark_tools(args.test_executable, env, server)
            return
        if args.settle:
            env["SHOB_BENCH_SETTLE"] = "1"
        if args.rpc:
            env["SHOB_AGENT_BACKEND"] = "rpc"
            env["SHOB_BENCH_CLI"] = args.cli
        before = resource.getrusage(resource.RUSAGE_CHILDREN)
        subprocess.run([args.test_executable, "loopback_agent_stream_benchmark",
                        "--ignored", "--nocapture"], env=env, check=True, timeout=60)
        print_resources(before)
        before = resource.getrusage(resource.RUSAGE_CHILDREN)
        subprocess.run([args.test_executable, "slow_reader_writer_benchmark",
                        "--ignored", "--nocapture"], env=env, check=True, timeout=60)
        print_resources(before)
        if args.cli:
            expected = SAMPLES * 2 + 8 * 3 + 1 + 2
            assert len(server.requests) == expected
            before = resource.getrusage(resource.RUSAGE_CHILDREN)
            benchmark_cli(args.cli, env, cwd)
            print_resources(before)
            direct = server.requests[expected:]
            primary = SAMPLES * 2
            print(f"matching JSON requests: "
                  f"{sum(left[0] == right[0] for left, right in zip(server.requests[:primary], direct))}"
                  f"/{primary}")
        benchmark_tools(args.test_executable, env, server)
        subprocess.run([args.test_executable, "loopback_gemini_tool_round_trip",
                        "--ignored", "--nocapture"], env=env, check=True, timeout=60)
        subprocess.run([args.test_executable, "loopback_provider_switch_keeps_context",
                        "--ignored", "--nocapture"], env=env, check=True, timeout=60)


if __name__ == "__main__":
    main()
