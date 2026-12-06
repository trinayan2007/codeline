# Benchmark results: CTFd

**Corpus:** [CTFd](https://github.com/CTFd/CTFd) at commit
`2a917e925f61682e1fb5fd453772025f7ab8c56d` (Flask application, ~52k lines of
Python including tests).

**Method:** 8 tasks, 2 conditions, 3 repeats each (48 runs). Each run is a
fresh agent with the same model and the same prompt, in its own clean clone:

- **plain** — the agent's standard file tools (read, grep, glob, edit).
- **sharingan** — Sharingan tools only, called through a one-word shell
  command per run (`<repo>.sg <tool> '<json>'`).

Answers are graded against keys built with grep and by reading the code;
edits are graded from `git diff` (allowed files, required changes,
size limit, files still compile). Token counts come from the agents' own
transcripts. Tasks and keys: [`tasks.json`](tasks.json). Per-run data:
[`results-ctfd.csv`](results-ctfd.csv).

"Excl. fixed prompt" is total input minus the first turn's context × turns:
the part that tools affect (tool output and the conversation it grows),
excluding the host agent's own system prompt that is re-sent every turn.

## Results (medians of 3 runs)

| Task | Correct (plain / Sharingan) | Turns, median | Total input tokens, median | Excl. fixed prompt, median |
|---|---|---|---|---|
| Who reaches sendmail (multi-hop callers) | 3/3 · 3/3 | 6 → 4 | 323,003 → 214,296 (-34%) | 35,119 → 17,644 (-50%) |
| Admin-only endpoints in a 1.4k-line file | 3/3 · 3/3 | 2 → 2 | 103,112 → 103,042 (-0%) | 5,672 → 4,800 (-15%) |
| Two-file edit (new parameter + caller) | 3/3 · 3/3 | 5 → 4 | 267,839 → 213,482 (-20%) | 24,004 → 16,810 (-30%) |
| Module-level constant from env var | 3/3 · 3/3 | 4 → 3 | 210,367 → 157,118 (-25%) | 15,355 → 9,656 (-37%) |
| Rename across 4 files incl. tests | 3/3 · 3/3 | 5 → 2 | 275,067 → 102,636 (-63%) | 30,626 → 4,378 (-86%) |
| Trace register → SMTP connection | 3/3 · 3/3 | 3 → 5 | 160,226 → 270,903 (+69%) | 14,045 → 25,263 (+80%) |
| What an uncommitted change breaks | 3/3 · 3/3 | 5 → 3 | 263,977 → 156,661 (-41%) | 20,277 → 9,238 (-54%) |
| Edit one of two near-identical calls | 3/3 · 3/3 | 4 → 5 | 212,980 → 269,157 (+26%) | 17,808 → 23,187 (+30%) |

**All 48 runs:** every answer and edit correct in both conditions (24/24 each).
Total input tokens −16%, excluding the fixed prompt −30%, turns −16%.

## Where it helps and where it does not

- **Rename (−86%) and impact of a change (−54%)** are answered by one call
  (`rename`, `changes`) that also returns the evidence, so no follow-up reads.
- **Multi-hop callers (−50%)** come from one `impact` call instead of grepping
  each layer.
- **Tracing register → SMTP (+80%)** is slower with Sharingan. One step is a
  runtime lookup (`PROVIDERS.get(provider).sendmail(...)`) that static
  analysis cannot resolve, so `path` returns no chain and the agent reads the
  functions one by one. With plain tools the agent reads the two short files
  directly.
- **Editing one of two near-identical calls (+30%)** needs the surrounding
  code to pick the right call; agents read the whole function either way, and
  the Sharingan runs spent an extra turn looking around first.
- **Finding decorated endpoints in one file (−15%)** is a single grep in both
  conditions.

## Changes made during this benchmark

Building the tasks exposed one resolver gap, fixed before the runs and
covered by a test: `from pkg import module` followed by `module.func()` did
not resolve when `module` is a submodule file of a package. Without the fix,
`impact` on `sendmail` missed the three `auth.py` callers.

The grader was made whitespace-insensitive and two line limits were raised
after the first repeat, because correct answers formatted over several lines
were being marked wrong. Both conditions were re-graded with the same rules.

## Limitations

- One codebase, one language (Python), one model.
- The Sharingan condition forbids the agent's built-in file tools, to measure
  the tools themselves; with both toolsets available results may differ.
- Tool calls go through a shell wrapper that starts a server process per
  call. A real MCP client keeps one server running, which removes per-call
  startup but does not change the token counts.

## Reproduce

```bash
git clone https://github.com/CTFd/CTFd ctfd && git -C ctfd checkout 2a917e925f61682e1fb5fd453772025f7ab8c56d
cargo build --release
for r in 1 2 3; do python3 bench/bench.py prepare ctfd /tmp/sgbench$r base,sg; done
python3 bench/bench.py prompt /tmp/sgbench1 t1 sg    # prompt for one run
# run each prompt in a fresh agent, record "<task> <condition> <agent-id>" in /tmp/sgbenchN/runs.txt
python3 bench/summarize.py <transcript-dir> /tmp/sgbench1 /tmp/sgbench2 /tmp/sgbench3
```
