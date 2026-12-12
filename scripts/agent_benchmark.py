"""Paired CLI benchmark. Only --live invokes providers and can incur charges."""
import argparse
import json
import math
import os
from pathlib import Path
import shutil
import statistics
import subprocess
import tempfile
import time

TASKS = {
    "lookup": ("Follow the imports in app.py. What number does result() return? Reply with only the number.",
               {"app.py":"from lib import value\ndef result(): return value + 5\n", "lib.py":"value = 37\n"}, "42"),
    "edit": ("Change the one subtraction in add.py into addition. Preserve every other byte. Do not create files.",
             {"add.py":"def add(a, b):\n    return a - b\n"}, {"add.py":"def add(a, b):\n    return a + b\n"}),
    "multi": ("Rename the identifier blue to green in both Python files. Preserve all other bytes. Do not create files.",
              {"a.py":"blue = 4\n", "b.py":"from a import blue\nprint(blue)\n"},
              {"a.py":"green = 4\n", "b.py":"from a import green\nprint(green)\n"}),
    "search": ("In the numbered modules, find the sole file defining target_value. Reply only with its filename.",
               {f"m{i}.py": ("target_value" if i == 74 else "value") + f" = {i}\n" for i in range(120)}, "m74.py"),
}

def check(directory, files, expected, answer):
    wanted = expected if isinstance(expected, dict) else files
    return (isinstance(expected, dict) or answer.strip() == expected) and all(
        not (directory / name).is_symlink() and (directory / name).is_file()
        and (directory / name).read_bytes() == content.encode() for name, content in wanted.items()
    ) and {p.name for p in directory.iterdir() if p.name not in {".git", ".omp", ".shob", "__pycache__"}} == set(wanted)

def run(agent, cmd, name, repeat, opts):
    prompt, files, expected = TASKS[name]
    with tempfile.TemporaryDirectory(prefix="shob-pair-") as temp:
        root = Path(temp)
        project = root / "project"
        project.mkdir()
        for file, body in files.items():
            (project / file).write_bytes(body.encode())
        subprocess.run(["git", "init", "-q"], cwd=project, check=True)
        env = dict(os.environ, SHOB_DATA_DIR=str(root / "data"), SHOB_DISABLE_RESTORE="1")
        start = time.monotonic()
        try:
            p = subprocess.run(cmd + ["--no-session", "--model", opts.model, "--thinking", opts.thinking,
                                      "--print", prompt], cwd=project, env=env, stdin=subprocess.DEVNULL,
                               capture_output=True, timeout=opts.timeout)
            elapsed = time.monotonic() - start
            passed = p.returncode == 0 and check(project, files, expected, p.stdout.decode(errors="replace"))
            state = "pass" if passed else ("incorrect" if p.returncode == 0 else f"exit {p.returncode}")
        except subprocess.TimeoutExpired:
            elapsed, state = time.monotonic() - start, "timeout"
        return dict(agent=agent, task=name, repeat=repeat, seconds=round(elapsed, 4), state=state)

def summary(rows):
    report = {}
    for agent in ("shob", "omp"):
        subset = [r for r in rows if r["agent"] == agent]
        times = sorted(r["seconds"] for r in subset if r["state"] == "pass")
        report[agent] = dict(attempts=len(subset), passed=len(times),
                             median_s=statistics.median(times) if times else None,
                             p95_s=times[math.ceil(.95*len(times))-1] if times else None)
    pairs = {(r["agent"], r["task"], r["repeat"]):r["seconds"] for r in rows if r["state"]=="pass"}
    ratios = [t/pairs["omp",task,i] for (a,task,i),t in pairs.items()
              if a == "shob" and pairs.get(("omp",task,i),0)>0]
    report["matched_passes"] = len(ratios)
    report["median_shob_over_omp"] = statistics.median(ratios) if ratios else None
    return report

def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--model", required=True, help="same provider/model selector for both")
    parser.add_argument("--thinking", default="medium")
    parser.add_argument("--repeats", type=int, default=3)
    parser.add_argument("--timeout", type=int, default=180)
    parser.add_argument("--shob", default="shob")
    parser.add_argument("--omp", default="omp")
    parser.add_argument("--live", action="store_true")
    opts = parser.parse_args()
    if opts.repeats < 1 or opts.timeout < 1:
        parser.error("positive repeats and timeout required")
    if not opts.live:
        print(json.dumps({"tasks":list(TASKS), "planned_calls":len(TASKS)*2*opts.repeats, "live":False}))
        return
    bins = {}
    for agent in ("shob", "omp"):
        path = shutil.which(getattr(opts, agent))
        if not path:
            parser.error(f"Missing {agent} executable")
        bins[agent] = [os.path.abspath(path)] + (["tui"] if agent == "shob" else [])
    rows = []
    for i in range(opts.repeats):
        for index, name in enumerate(TASKS):
            for agent in (("shob","omp") if (i+index)%2==0 else ("omp","shob")):
                row = run(agent, bins[agent], name, i, opts)
                rows.append(row)
                print(json.dumps(row), flush=True)
    print(json.dumps({"model":opts.model, "thinking":opts.thinking, "summary":summary(rows)}))
    if any(row["state"] != "pass" for row in rows):
        raise SystemExit(1)

if __name__ == "__main__":
    main()
