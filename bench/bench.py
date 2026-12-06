#!/usr/bin/env python3
"""A/B benchmark: runs the same tasks with the same model using file tools or Sharingan.

  bench.py prepare <source-repo> <workdir> [conditions]   copy corpus, one clean clone per task x condition
  bench.py prompt  <workdir> <task> <condition>           print the exact agent prompt
  bench.py grade   <workdir> <runs.txt> <transcript-dir>  grade answers/diffs + token accounting

Conditions: base (Read/Grep/Edit only), sg (Sharingan only), hybrid (both).
runs.txt lines: <task> <condition> <agent-id>   (the agent id names its transcript)
Transcripts are Claude Code subagent JSONL files: <transcript-dir>/agent-<id>.jsonl.

Token columns:
  total     every input token the model read, summed over turns
  variable  total minus (first turn's input tokens x turns): tokens added by
            tool results and the growing conversation, excluding the fixed prompt
  tool_out  tokens of tool results (~4 chars/token)
"""
import json
import os
import re
import shutil
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
SG = os.path.join(HERE, "sg.py")
# Task file: $SHARINGAN_TASKS, else bench/tasks.json (format: bench/tasks.example.json).
TASKS_FILE = os.environ.get("SHARINGAN_TASKS") or os.path.join(HERE, "tasks.json")
_FILE = json.load(open(TASKS_FILE)) if os.path.exists(TASKS_FILE) else {"tasks": []}
TASKS = {t["id"]: t for t in _FILE["tasks"]}
CORPUS = _FILE.get("corpus", "CTFd, a Flask application")

SG_TOOLS = """search {query} · grep {pattern,path?} · map {path?,depth?} · outline {path} · read {symbol | [symbols]} · context {symbol} · impact {symbol,depth?,within?} (says if complete) · edit {symbol|file,old,new} or edit {edits:[{symbol|file,old,new},...]} (exact text, occurs once; atomic, syntax-checked) · changes {base?} (uncommitted changes → changed symbols, every call site into them with its arguments, all callers) · path {from,to} (shortest call chain, with the call expression at each hop) · replace_body {symbol,new_code,expected_hash} · add_symbol {file,code,anchor?} · delete_symbol {symbol,expected_hash} · rename {symbol,new_name} (all call sites + imports; verifies nothing is left).
`symbol` takes an id or a name like `Class.method`. Graph edges are certain, never guessed. Edits are syntax-checked and written by the tool — no need to re-read or compile."""


def run(cmd, **kw):
    return subprocess.run(cmd, capture_output=True, text=True, **kw)


def prepare(src, work, conditions=("base", "sg")):
    base = os.path.join(work, "base")
    if not os.path.isdir(base):
        shutil.copytree(src, base, ignore=shutil.ignore_patterns(
            ".git", ".venv", "venv", "node_modules", "__pycache__", "instance", ".sharingan"))
        run(["git", "init", "-q"], cwd=base)
        run(["git", "add", "-A"], cwd=base)
        run(["git", "-c", "user.email=b@x", "-c", "user.name=bench", "commit", "-qm", "base"], cwd=base)
    for t in TASKS:
        for c in conditions:
            d = os.path.join(work, "runs", f"{t}-{c}")
            shutil.rmtree(d, ignore_errors=True)
            run(["git", "clone", "-q", base, d])
            for f, (old, new) in TASKS[t].get("setup_patch", {}).items():  # an uncommitted change to start from
                path = os.path.join(d, f)
                src = open(path).read()
                assert src.count(old) == 1, f"setup_patch for {t} does not match {f}"
                open(path, "w").write(src.replace(old, new))
            if TASKS[t].get("setup_commit"):  # folded into the only commit, so history does not reveal it
                run(["git", "-c", "user.email=b@x", "-c", "user.name=bench", "commit", "-q", "--amend", "-am", "base"], cwd=d)
            if c != "base":  # per-run wrapper script: `<clone>.sg <tool> '<json>'`
                shim = d + ".sg"
                with open(shim, "w") as fh:
                    fh.write(f"#!/bin/sh\nexec {sys.executable} -I {SG} {d} \"$@\"\n")
                os.chmod(shim, 0o755)
            if c != "base":  # build the index up front, one process at a time
                run([sys.executable, "-I", SG, d, "search", '{"query":"x","limit":1}'])
    print(f"prepared {len(TASKS) * len(conditions)} clones under {work}/runs")


def prompt(work, task, cond):
    t = TASKS[task]
    repo = os.path.join(work, "runs", f"{task}-{cond}")
    finish = "ANSWER: <your answer>" if t["kind"] == "answer" else "ANSWER: <one-paragraph summary of the change>"
    head = f"You are a coding agent being benchmarked. Repository: {repo} ({CORPUS}).\n\nTASK: {t['prompt']}\n\n"
    if cond == "base":
        rules = ("RULES: Use your standard tools — Read, Grep, Glob, Edit, and Bash (only for commands like "
                 "`python3 -m py_compile` or `git diff`). Do not use any script named sg.py. Work only inside the "
                 "repository; do not commit. Be accurate and complete; stop as soon as the task is done.")
    elif cond == "sg":
        rules = (f"TOOLS: use only the Sharingan code graph, via Bash: `{repo}.sg <tool> '<json>'`\n{SG_TOOLS}\n"
                 "Do not read or change repo files any other way (no Read/Grep/Glob/Edit, cat, grep, sed, git). "
                 "Don't commit. Stop as soon as the task is done.")
    else:
        rules = (f"TOOLS: you have your standard tools AND the Sharingan code graph, via Bash: "
                 f"`{repo}.sg <tool> '<json>'`\n{SG_TOOLS}\nUse whichever is cheaper for each step. "
                 "Work only inside the repository; don't commit. Stop as soon as the task is done.")
    return head + rules + f"\n\nFinish your reply with exactly:\n{finish}\nTOOL_CALLS: <how many tool calls you made>"


def transcript_stats(path):
    turns, seen, tool_out, calls, last_text = [], set(), 0, 0, ""
    for line in open(path):
        m = json.loads(line)
        msg = m.get("message") or {}
        if m.get("type") == "assistant":
            for c in msg.get("content") or []:
                if c.get("type") == "tool_use" and c.get("name") != "SubagentHandback":
                    calls += 1
                if c.get("type") == "tool_use" and c.get("name") == "SubagentHandback":
                    inp = c.get("input") or {}
                    last_text = "\n".join(v for v in inp.values() if isinstance(v, str)) if isinstance(inp, dict) else str(inp)
                if c.get("type") == "text":
                    last_text = c["text"] or last_text
            if msg.get("id") not in seen:
                seen.add(msg.get("id"))
                u = msg.get("usage") or {}
                turns.append((u.get("input_tokens", 0) + u.get("cache_read_input_tokens", 0)
                              + u.get("cache_creation_input_tokens", 0), u.get("output_tokens", 0)))
        if m.get("type") == "user" and isinstance(msg.get("content"), list):
            for c in msg["content"]:
                if c.get("type") == "tool_result":
                    x = c.get("content")
                    tool_out += len(x if isinstance(x, str) else "".join(i.get("text", "") for i in x or [])) // 4
    total = sum(t for t, _ in turns)
    return dict(turns=len(turns), calls=calls, total=total,
                variable=total - turns[0][0] * len(turns), tool_out=tool_out,
                out=sum(o for _, o in turns), answer=last_text)


def grade(task, repo, answer):
    t = TASKS[task]
    if t["kind"] == "answer":
        # The answer is the first block after the last "ANSWER:"; explanations
        # after a blank line (which may name call sites that still work) are not graded.
        tail = answer.split("ANSWER:")[-1].lstrip("\n ")
        block = re.split(r"\n\s*\n", tail, maxsplit=1)[0]
        ans = re.sub(r"[`*]", "", block)
        # A key is a literal substring, or a regex when it starts with "re:".
        has = lambda k, text: bool(re.search(k[3:], text)) if k.startswith("re:") else k in text
        missing = [k for k in t.get("must_mention", []) if not has(k, ans)]
        wrong = [k for k in t.get("must_not_mention", []) if has(k, ans)]
        for label, rule in t.get("lines", {}).items():  # per-line keys for answers given as `label: ...` lines
            parts = [x for l in ans.splitlines() for x in re.split(r";\s*(?=\w+:)", l)]  # lines or `a: x; b: y`
            line = next((l for l in parts if l.strip().lower().startswith(label + ":")), "")
            missing += [f"{label}:{k}" for k in rule.get("must", []) if not has(k, line)]
            wrong += [f"{label}:{k}" for k in rule.get("must_not", []) if has(k, line)]
            pos = [re.search(k[3:], line) if k.startswith("re:") else None for k in rule.get("order", [])]
            if rule.get("order") and (not all(pos) or [m.start() for m in pos] != sorted(m.start() for m in pos)):
                wrong.append(f"{label}: order")
        order = t.get("order", [])  # regexes that must appear in this order in the answer
        hits = [re.search(k, ans) for k in order]
        if order and (not all(hits) or [m.start() for m in hits] != sorted(m.start() for m in hits)):
            wrong.append("order")
        ok = not missing and not wrong
        return ok, ("" if ok else f"missing {missing} wrong {wrong}")
    if t.get("setup_patch") and not t.get("setup_commit"):  # the diff would include the setup patch
        return False, "edit grading of uncommitted setup_patch tasks is not supported"
    if t.get("check"):  # behavior test: a script that exits 0 when the repo passes
        r = run([sys.executable, os.path.join(HERE, t["check"]), repo])
        return r.returncode == 0, ("" if r.returncode == 0 else (r.stdout + r.stderr).strip().splitlines()[-1][:200])
    diff = run(["git", "diff", "-U0"], cwd=repo).stdout
    changed = run(["git", "diff", "--name-only"], cwd=repo).stdout.split()
    added = "\n".join(l[1:] for l in diff.splitlines() if l.startswith("+") and not l.startswith("+++"))
    n_lines = sum(1 for l in diff.splitlines() if l[:1] in "+-" and l[:3] not in ("+++", "---"))
    problems = []
    if set(changed) - set(t["files"]):
        problems.append(f"touched {sorted(set(changed) - set(t['files']))}")
    # Also match against the added code with whitespace collapsed, so a call
    # wrapped over several lines matches the same regex as a one-liner.
    flat = re.sub(r"\s*\n\s*", " ", added)
    flat = re.sub(r"\(\s+", "(", re.sub(r"\s+\)", ")", re.sub(r",\s*\)", ")", flat)))
    problems += [f"no '{r}'" for r in t.get("added_regex", []) if not (re.search(r, added) or re.search(r, flat))]
    if t.get("removed_all"):
        left = run(["git", "grep", "-n", t["removed_all"]], cwd=repo).stdout.strip()
        if left:
            problems.append(f"'{t['removed_all']}' still present")
    for f, pats in t.get("contains", {}).items():  # must hold in the final file
        text = open(os.path.join(repo, f)).read()
        problems += [f"{f} lacks '{r}'" for r in pats if not re.search(r, text)]
    for f, pats in t.get("absent", {}).items():
        text = open(os.path.join(repo, f)).read() if os.path.exists(os.path.join(repo, f)) else ""
        problems += [f"{f} still has '{r}'" for r in pats if re.search(r, text)]
    if n_lines > t["max_changed_lines"]:
        problems.append(f"{n_lines} changed lines > {t['max_changed_lines']}")
    for f in changed:
        if f.endswith(".py") and run([sys.executable, "-m", "py_compile", os.path.join(repo, f)]).returncode:
            problems.append(f"{f} does not compile")
    return not problems, "; ".join(problems)


def grade_all(work, runs_file, tdir):
    rows = [l.split() for l in open(runs_file) if l.strip() and not l.startswith("#")]
    agg = {}
    print(f"{'task':4} {'cond':7} {'ok':3} {'turns':>5} {'calls':>5} {'total':>9} {'variable':>9} {'tool_out':>8}  notes")
    for task, cond, aid, *_ in rows:
        s = transcript_stats(os.path.join(tdir, f"agent-{aid}.jsonl"))
        ok, note = grade(task, os.path.join(work, "runs", f"{task}-{cond}"), s["answer"])
        a = agg.setdefault(cond, dict(n=0, ok=0, turns=0, total=0, variable=0, tool_out=0))
        a["n"] += 1; a["ok"] += ok
        for k in ("turns", "total", "variable", "tool_out"):
            a[k] += s[k]
        with open(os.path.join(work, "results.csv"), "a") as fh:  # kept after the clones are deleted
            fh.write(f"{task},{cond},{aid},{int(ok)},{s['turns']},{s['calls']},{s['total']},{s['variable']}\n")
        print(f"{task:4} {cond:7} {'✓' if ok else '✗':3} {s['turns']:>5} {s['calls']:>5} {s['total']:>9,} "
              f"{s['variable']:>9,} {s['tool_out']:>8,}  {note}")
    print()
    base = agg.get("base")
    for cond, a in agg.items():
        line = (f"{cond:7} correct {a['ok']}/{a['n']}  turns {a['turns']}  total {a['total']:,}  "
                f"variable {a['variable']:,}  tool_out {a['tool_out']:,}")
        if base and cond != "base":
            pct = lambda k: f"{100 * (a[k] / base[k] - 1):+.0f}%"
            line += f"   vs base: total {pct('total')}, variable {pct('variable')}, tool_out {pct('tool_out')}, turns {pct('turns')}"
        print(line)


if __name__ == "__main__":
    cmd = sys.argv[1] if len(sys.argv) > 1 else ""
    if cmd == "prepare":
        prepare(sys.argv[2], sys.argv[3], tuple(sys.argv[4].split(",")) if len(sys.argv) > 4 else ("base", "sg"))
    elif cmd == "prompt":
        print(prompt(sys.argv[2], sys.argv[3], sys.argv[4]))
    elif cmd == "grade":
        if len(sys.argv) < 5:
            sys.exit("usage: bench.py grade <workdir> <runs.txt> <transcript-dir>")
        tdir = sys.argv[4]
        grade_all(sys.argv[2], sys.argv[3], tdir)
    else:
        print(__doc__)
