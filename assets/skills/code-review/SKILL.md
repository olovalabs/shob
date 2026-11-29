---
name: code-review
description: Review a code diff for actionable regressions and missing coverage.
---
Read the diff and the nearby callers, tests, and project guidance. Prioritize correctness, data loss, and breaking changes over style. For each finding, give a severity, file and line, the conditions that trigger it, and a focused fix. Distinguish confirmed problems from assumptions. Do not modify files unless asked. If there are no findings, say so and note any remaining verification gaps.
