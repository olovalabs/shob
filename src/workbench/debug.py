"""Run a Python script to a line breakpoint or exception and report selected locals."""
import contextlib
import json
import pathlib
import reprlib
import runpy
import sys
import traceback

args = json.loads(sys.stdin.readline())
path = pathlib.Path(args["path"]).resolve(strict=True)
path.relative_to(pathlib.Path.cwd().resolve())
target = args["line"]
names = args.get("variables", [])[:20]
report = {"state": "finished without hitting breakpoint"}

class Paused(BaseException):
    pass

def capture(frame, reason):
    report.update(state=reason, line=frame.f_lineno,
                  stack=traceback.format_stack(frame, limit=10),
                  variables={k: reprlib.repr(frame.f_locals[k]) for k in names if k in frame.f_locals})

def trace(frame, event, arg):
    if frame.f_code.co_filename != str(path):
        return None
    if event == "line" and frame.f_lineno == target:
        capture(frame, "breakpoint")
        raise Paused()
    return trace

sys.argv = [str(path)]
sys.path.insert(0, str(path.parent))
with contextlib.redirect_stdout(sys.stderr):
    try:
        sys.settrace(trace)
        runpy.run_path(str(path), run_name="__main__")
    except Paused:
        pass
    except BaseException as error:
        tb = error.__traceback__
        while tb.tb_next:
            tb = tb.tb_next
        capture(tb.tb_frame, reprlib.repr(error))
    finally:
        sys.settrace(None)
print(json.dumps(report), flush=True)
