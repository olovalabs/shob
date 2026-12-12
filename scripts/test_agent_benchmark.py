import argparse
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import agent_benchmark as bench
import repository_tasks as repo


class RepositoryBenchmarkTest(unittest.TestCase):
    def test_events_measure_first_attempt_without_counting_stream_deltas_twice(self):
        turn = bench.Turn()
        for elapsed, name in enumerate(["read", "read", "edit", "write"], 1):
            turn.event({"type": "tool_execution_start", "toolName": name, "args": {"path": "x"}}, elapsed)
        turn.event({"type": "tool_execution_end", "isError": True}, 5)
        message = {"role": "assistant", "content": [{"type": "thinking"}, {"type": "text", "text": "42"}],
                   "usage": {"input": 123, "cacheRead": 7}}
        for event in ["message_update", "message_end", "turn_end"]:
            turn.event({"type": event, "message": message}, 6)
        self.assertEqual(turn.answer, "42")
        self.assertEqual(turn.stats, dict(model_turns=1, tool_calls=4, tool_errors=1,
                                         repeated_reads=1, first_tool_s=1, first_edit_attempt_s=3,
                                         input=123, cacheRead=7))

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
