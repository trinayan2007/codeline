# Sharingan benchmark

Same tasks, same model, three ways of working: plain file tools (`base`),
Sharingan only (`sg`), and both (`hybrid`). Every answer and diff is graded
automatically against keys built with grep, independently of Sharingan.

## Run it

```bash
python3 bench/bench.py prepare <source-repo> /tmp/sgbench base,sg,hybrid
python3 bench/bench.py prompt /tmp/sgbench t1 sg     # exact prompt for one run
```

Give each prompt to a fresh agent (one task per agent). Run at most two
Sharingan agents at a time: each `sg.py` call starts its own server process,
and many at once can exhaust RAM. Record each run in a `runs.txt` line:
`<task> <condition> <agent-id>`. Then:

```bash
python3 bench/bench.py grade /tmp/sgbench runs.txt <transcript-dir>
python3 bench/summarize.py <transcript-dir> /tmp/sgbench1 /tmp/sgbench2 /tmp/sgbench3   # medians over repeats
```

Published results:
- [results-hard.md](results-hard.md): correctness on 18 hard tasks (CTFd and the
  CPython standard library), 108 runs. Task files: `tasks-hard.json`,
  `tasks-stdlib.json`; select one with `SHARINGAN_TASKS=<file>`.
- [results.md](results.md): token cost on 8 easier CTFd tasks, 48 runs.

## Task file fields

- `kind`: `answer` (graded from the text after `ANSWER:`, up to the first blank
  line) or `edit` (graded from the repository).
- Answer keys: `must_mention` / `must_not_mention` (substrings, or regexes
  prefixed `re:`), `lines` (per-line keys for `label: ...` answers), `order`
  (regexes that must appear in this order).
- Edit checks: `check` (a script in `checks/` that exits 0 when the repo
  passes), or `files` / `added_regex` / `contains` / `absent` /
  `removed_all` / `max_changed_lines`.
- Setup: `setup_patch` (`{file: [old, new]}`, applied to each clone),
  `setup_commit` (fold the patch into the base commit, so history does not
  reveal it).

## What the numbers mean

- **total**: every input token the model read, summed over turns.
- **variable**: total minus the host's fixed prompt × turns. This is the part
  the tools control: tool output plus the conversation it grows.
- **tool_out**: tokens of tool results.

## Tasks

`bench/tasks.json` holds the CTFd tasks used for the published results.
Another task file can be used via `$SHARINGAN_TASKS`.
See `tasks.example.json` for the format:

- `kind: "answer"` — graded by `must_mention` / `must_not_mention` strings in
  the agent's final `ANSWER:` line.
- `kind: "edit"` — graded from `git diff`: only `files` may change, every
  `added_regex` must match an added line, `removed_all` must no longer occur,
  at most `max_changed_lines`, and changed Python files must compile.
- `setup_patch` — an uncommitted change applied to each clone before the run
  (`{file: [old, new]}`), for tasks about reviewing a change.

Build the answer keys with grep and by reading the code, not with Sharingan.

`sg.py <repo> <tool> '<json>'` calls one MCP tool from the shell. `prepare`
also writes a one-word shim `<repo>.sg` per run, which the prompts use.
