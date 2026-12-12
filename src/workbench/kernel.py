"""Line-delimited cells for one trusted Shob session. This is not a sandbox."""
import ast
import contextlib
import json
import sys
import traceback

class Output:
    def __init__(self):
        self.text = ""
        self.truncated = False
    def write(self, chunk):
        remaining = 16000 - len(self.text)
        self.truncated |= len(chunk) > remaining
        self.text += chunk[:remaining]
        return len(chunk)
    def flush(self):
        pass

sys.path.insert(0, ".")
scope = {"__name__": "__main__"}
for line in sys.stdin:
    out = Output()
    ok = True
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(out):
        try:
            tree = ast.parse(json.loads(line), "<cell>")
            last = tree.body.pop() if tree.body and isinstance(tree.body[-1], ast.Expr) else None
            exec(compile(tree, "<cell>", "exec"), scope)
            if last:
                value = eval(compile(ast.Expression(last.value), "<cell>", "eval"), scope)
                if value is not None:
                    print(repr(value))
        except BaseException:
            ok = False
            traceback.print_exc(limit=8)
    print(json.dumps({"ok": ok, "output": out.text, "truncated": out.truncated}), flush=True)
