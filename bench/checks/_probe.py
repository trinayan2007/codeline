"""Differential test helper for the standard-library tasks.

A probe is a Python snippet that prints a result. It runs twice: once against
the edited copy (`<repo>/Lib` first on sys.path) and once against the
unmodified system library. The task passes when both print the same output.
"""
import os
import subprocess
import sys


def run(code, lib=None):
    pre = ""
    if lib:
        pre = (f"import sys; sys.path.insert(0, {lib!r})\n"
               "import importlib.util as _u\n")
    r = subprocess.run([sys.executable, "-S", "-c", pre + code],
                       capture_output=True, text=True, timeout=120)
    return r.returncode, r.stdout, r.stderr.strip().splitlines()[-1:] if r.stderr.strip() else []


def same(repo, code, uses):
    """Runs `code` against the edited copy and the system library.
    `uses` is a module name that must load from the copy."""
    lib = os.path.join(os.path.abspath(repo), "Lib")
    where = run(f"import {uses}; print({uses}.__file__)", lib)[1].strip()
    if not where.startswith(lib):
        return False, f"{uses} did not load from the copy ({where})"
    got = run(code, lib)
    want = run(code)
    if want[0] != 0:
        return False, f"probe fails on the system library: {want[2]}"
    if got[0] != 0:
        return False, f"probe raised: {got[2]}"
    if got[1] != want[1]:
        a, b = got[1].splitlines(), want[1].splitlines()
        i = next((k for k in range(min(len(a), len(b))) if a[k] != b[k]), min(len(a), len(b)))
        return False, f"output differs at line {i + 1}: got {a[i:i+1]} want {b[i:i+1]}"
    return True, ""


def check_in_copy(repo, code):
    """Runs `code` against the copy only; it must exit 0. Returns (ok, note)."""
    lib = os.path.join(os.path.abspath(repo), "Lib")
    rc, out, err = run(code, lib)
    return rc == 0, (out.strip() or " ".join(err))[-300:] if rc else ""


def main(checks):
    repo = sys.argv[1]
    for c in checks:
        ok, note = c(repo)
        if not ok:
            print(note)
            sys.exit(1)
    print("ok")
