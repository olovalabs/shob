import argparse
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

import agent_benchmark as bench
import repository_tasks as repo


class RepositoryBenchmarkTest(unittest.TestCase):
    def start(self, turn, calls):
        message = {"role": "assistant", "content": [
            {"type": "toolCall", "id": identity, "name": name} for identity, name in calls]}
        for event in ["message_update", "message_end", "turn_end"]:
            turn.event({"type": event, "message": message}, 1)

    def emit(self, turn, identity, name, phase, elapsed=2, error=False):
        event = {"toolName": name, "toolCallId": identity}
        if phase == "result":
            event.update(role="toolResult", isError=error)
            turn.event({"type": "message_end", "message": event}, elapsed)
        else:
            event["type"] = "tool_execution_" + phase
            if phase == "start":
                event["args"] = {"path": "not retained"}
            if phase == "end":
                event["isError"] = error
            turn.event(event, elapsed)

    def test_events_measure_first_attempt_without_counting_stream_deltas_twice(self):
        turn = bench.Turn()
        turn.event({"type": "run_start", "toolDispatchEvents": True}, 0)
        calls = [("a", "read"), ("b", "read"), ("c", "edit"), ("d", "write")]
        self.start(turn, calls)
        for identity, name in calls:
            self.emit(turn, identity, name, "start")
        for identity, name in calls:
            if name != "edit":
                self.emit(turn, identity, name, "dispatch", 4 if name == "write" else 3)
        # Ends in reverse completion order. The denied edit and failed write
        # both get error results; only the latter counts as a local dispatch.
        for identity, name in reversed(calls):
            self.emit(turn, identity, name, "end", 5, name != "read")
        for identity, name in calls:
            self.emit(turn, identity, name, "result", 6, name != "read")
        message = {"role": "assistant", "content": [{"type": "thinking"}, {"type": "text", "text": "42"}],
                   "usage": {"input": 123, "cacheRead": 7}}
        for event in ["message_update", "message_end", "turn_end"]:
            turn.event({"type": event, "message": message}, 7)
        self.assertEqual(turn.answer, "42")
        self.assertEqual(turn.stats, dict(model_turns=2, tool_requests=4, tool_starts=4,
                                         tool_calls=3, tool_errors=2, pre_dispatch_errors=1,
                                         paired_results=4, paired_dispatches=3, successful_dispatches=2,
                                         invalid_identities=0, recorded_requests=0, unmatched_events=0,
                                         unpaired_requests=0, lost_events=0, repeated_reads=1, first_request_s=1,
                                         first_tool_s=3, first_edit_attempt_s=4, input=123, cacheRead=7,
                                         reasoning=None, reasoning_reported_turns=0))
        self.assertNotIn("not retained", repr(vars(turn)))

        row = dict(agent="shob", task="fixture", repeat=1, state="pass", seconds=1,
                   attempts=["pass"], measurements=[turn.stats])
        tools = bench.summary([row])["shob"]["tools"]
        self.assertEqual(tools["dispatch_pair_rate"], 1.0)
        self.assertEqual(tools["successful_dispatches"], 2)
        row["attempts"].append("timeout")
        self.assertIsNone(bench.summary([row])["shob"]["tools"]["dispatch_pair_rate"])

    def test_reasoning_token_coverage_is_distinct_from_zero(self):
        turn = bench.Turn()
        for usage in ({"reasoning": 0}, {"reasoningTokens": 7}, {}):
            turn.event({"type": "message_end", "message": {
                "role": "assistant", "usage": usage, "content": []}}, 1)
            if "reasoning" in usage:
                self.assertEqual(turn.stats["reasoning"], 0)
            if "reasoningTokens" in usage:
                self.assertEqual(turn.stats["reasoning"], 7)
        self.assertEqual(turn.stats["reasoning_reported_turns"], 2)
        self.assertIsNone(turn.stats["reasoning"])

    def test_timeout_preserves_observed_metrics_as_partial(self):
        payload = '{"type":"message_end","message":{"role":"assistant","usage":{"reasoning":2},"content":[]}}'
        command = [sys.executable, "-c",
                   f"import time; print({payload!r}, flush=True); time.sleep(10)", "--"]
        opts = argparse.Namespace(repairs=0, model="p/m", thinking="low",
                                  timeout=0.5, events=True)
        row = bench.run("shob", command, "lookup", 0, opts)
        self.assertEqual(row["state"], "timeout")
        self.assertEqual(row["measurements"][0]["model_turns"], 1)
        self.assertTrue(row["measurements"][0]["partial"])
        self.assertEqual(row["measurements"][0]["reasoning_reported_turns"], 1)
        self.assertIsNone(row["measurements"][0]["reasoning"])

    def test_unknown_dispatch_support_is_not_zero_and_denial_is_not_an_edit(self):
        for supported in (False, True):
            turn = bench.Turn()
            if supported:
                turn.event({"type": "run_start", "toolDispatchEvents": True}, 0)
            self.start(turn, [("a", "edit")])
            for phase in ("start", "end", "result"):
                self.emit(turn, "a", "edit", phase, error=True)
            self.assertEqual(turn.stats["tool_calls"], 0 if supported else None)
            self.assertEqual(turn.stats["pre_dispatch_errors"], 1 if supported else None)
            self.assertEqual(turn.stats["paired_results"], 1)
            self.assertNotIn("first_tool_s", turn.stats)
            self.assertNotIn("first_edit_attempt_s", turn.stats)

    def test_recorded_calls_duplicate_ids_and_late_results_never_inflate_completions(self):
        turn = bench.Turn()
        turn.event({"type": "run_start", "toolDispatchEvents": True}, 0)
        self.start(turn, [("x", "read"), ("x", "edit"), (" ", "read"), ({}, "read")])
        self.emit(turn, "x", "read", "end", error=True)
        self.assertEqual(turn.stats["invalid_identities"], 4)
        turn.event({"type": "message_end", "message": {"role": "assistant", "content": [
            {"type": "toolCall", "name": "read", "id": "up", "recorded": {}}
        ]}}, 3)
        for phase in ("start", "end", "result"):
            self.emit(turn, "up", "read", phase)
        self.assertEqual(turn.stats["recorded_requests"], 1)
        self.start(turn, [("z", "read")])
        for phase in ("start", "dispatch", "dispatch", "end"):
            self.emit(turn, "z", "read", phase)
        self.emit(turn, "z", "write", "result")
        self.emit(turn, "z", "read", "result", error=True)
        self.assertEqual(turn.stats["paired_dispatches"], 0)
        self.emit(turn, "z", "read", "result")
        self.emit(turn, "z", "read", "result")
        self.assertEqual(turn.stats["tool_calls"], 1)
        self.assertEqual(turn.stats["paired_results"], 2)
        self.assertEqual(turn.stats["successful_dispatches"], 1)
        self.assertEqual(turn.stats["unmatched_events"], 5)
        self.assertEqual(turn.stats["unpaired_requests"], 4)
        turn.event({"type": "events_lagged", "count": 3}, 9)
        self.assertIsNone(turn.stats["tool_calls"])
        self.assertEqual(turn.stats["lost_events"], 3)

    def test_baseline_fails_and_local_repair_passes(self):
        with tempfile.TemporaryDirectory() as temp:
            project = Path(temp).resolve()
            original = repo.checkout(project)
            for task in repo.TASKS:
                passed, message = repo.grade(project, task, original)
                self.assertFalse(passed)
                self.assertIn('1 failed', message)
            source = original.decode().replace('let cut = floor_char_boundary(&joined, max_bytes);',
                                               'let cut = floor_char_boundary(&joined, max_bytes.saturating_sub(80));')
            source = source.replace('stats.capped = true;',
                                    'joined.truncate(floor_char_boundary(&joined, max_bytes)); stats.capped = true;')
            (project / repo.SOURCE).write_text(source)
            passed, message = repo.grade(project, 'output-budget', original)
            self.assertTrue(passed, message)

    def test_repairs_are_bounded_and_keep_the_model_and_checkout(self):
        opts = argparse.Namespace(repairs=2, model='p/m', thinking='medium', timeout=10)
        with patch.object(repo, 'checkout'), patch.object(repo, 'grade', return_value=(False, 'diagnostic')), \
                patch.object(subprocess, 'run', return_value=subprocess.CompletedProcess([], 0)) as invoke:
            row = bench.run('shob', ['shob', 'tui'], 'path-noise', 0, opts)
        self.assertEqual(row['attempts'], ['incorrect'] * 3)
        self.assertEqual(invoke.call_count, 3)
        first, second, last = invoke.call_args_list
        self.assertEqual(first.args[0][:-1], last.args[0][:-1])
        self.assertEqual(first.kwargs['cwd'], last.kwargs['cwd'])
        self.assertNotIn('diagnostic', first.args[0][-1])
        self.assertIn('diagnostic', second.args[0][-1])


if __name__ == '__main__':
    unittest.main()
