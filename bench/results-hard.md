# Hard-task benchmark: does the agent get it right?

This benchmark measures correctness, not cost. Each task is one an agent can
plausibly get wrong: an injected bug whose symptom is far from its cause, a
signature change whose callers reach it through an alias or a runtime class
lookup, a function stored in a class attribute and called later, two
same-named functions where only one may change.

## Setup

- **Model:** Claude Haiku, run as a subagent with no other context.
- **Conditions:**
  - *plain*: Read, Grep, Glob, Edit, and Bash for `py_compile` / `git diff`.
  - *codeline*: only the Codeline tools.
- **Runs:** 3 per task per condition, each on a fresh clone. 108 runs in total.
- **Corpora:**
  - [CTFd](https://github.com/CTFd/CTFd) at commit `2a917e9`: 10 tasks ([tasks-hard.json](tasks-hard.json)).
  - The pure-Python standard library of CPython 3.14 (`Lib/`, 325k lines, 723 files): 8 tasks ([tasks-stdlib.json](tasks-stdlib.json)).
- **Grading:**
  - Edit tasks on the standard library are graded by hidden behaviour checks in [checks/](checks/). Each one runs the same probe against the edited library and the unmodified one, and the outputs must match.
  - The other tasks are graded with answer keys built by reading the code.
  - A grader false negative found during the runs was fixed, and every run was then regraded the same way. One example: an answer mentioned a call site in order to say it still works.

## Results

| | Plain | Codeline |
|---|---|---|
| Correct | **50 / 54 (93%)** | **54 / 54 (100%)** |
| Tool calls per run | 8.2 | 5.4 (−34%) |
| Input tokens per run | 443k | 350k (−21%) |

Where the two conditions differ in correctness:

| Task | Plain | Codeline | What went wrong without it |
|---|---|---|---|
| CTFd h5: which callers break when `get_ip(req=None)` loses its default | 0 / 3 | 3 / 3 | One caller is `current_user.get_ip()`. In that file, `current_user` is the module `CTFd.utils.user`, imported under an alias. Every plain run decided it was a different method and left it out. |
| stdlib s7: which handler methods run, in order, for an HTTP request | 2 / 3 | 3 / 3 | `HTTPHandler.http_request` exists only as a class-body assignment (`http_request = AbstractHTTPHandler.do_request_`). One plain run concluded there was no request preprocessing. |

On the other 16 tasks both conditions were correct in every run. Plain tools
already handle them: a careful grep plus reading is enough. On those tasks
Codeline mostly saved steps. Examples of tool calls per run:

| Task | Plain | Codeline |
|---|---|---|
| stdlib s1: add a required keyword-only parameter, update every use (two are `staticmethod(...)` values) | 16.0 | 6.7 |
| stdlib s5: which of 10 callers across 6 files break | 5.0 | 2.0 |
| CTFd h8: callers through `super()` and a runtime class lookup | 6.3 | 2.7 |
| CTFd h10: renamed keyword parameter, mixed call styles | 7.0 | 2.7 |
| CTFd h3: fix a bug in one of two identical files | 7.3 | 9.3 |

## Text per lookup

Reading one function or method through Codeline returns only that symbol.
Measured over every function and method in each corpus, as one minus the
symbol's size divided by the size of the file it lives in:

| Corpus | Functions and methods | Mean reduction | Median |
|---|---|---|---|
| CPython 3.14 standard library | 16,324 | 97.5% | 99.2% |
| CTFd | 2,053 | 85.7% | 92.8% |

This compares against opening the whole file. An agent that reads a targeted
line range saves less, which is why the per-run token saving above (about a
fifth) is smaller than the per-lookup figure. Reproduce with
`codeline dump <repo>`, comparing each Function/Method node's `body` length
with its file's size.

## What made the difference

On h5, the first Codeline version listed the aliased call site, and Haiku
still threw it out in 3 of 3 runs: it trusted its own reading over the tool.
The fix was to have the tool state the conclusion and the reason:

```
call sites into changed code (11): 5 raise TypeError with the new signature, 6 still match
  CTFd/utils/decorators/__init__.py#fn:ratelimit/fn:ratelimit_decorator/fn:ratelimit_function  L169: ip_address = current_user.get_ip()
      BREAKS: does not pass required argument `req`
      `current_user` is bound by the import at L8 `from CTFd.utils import user as current_user` → CTFd/utils/user/__init__.py
```

With that output, h5 went from 0/3 to 3/3, answered in one tool call.

The same pattern runs through the other additions:

- **Calls the graph cannot resolve** are still listed, with the verdict each would get if it reaches the changed code (h8).
- **Functions used as values** are listed: `value_parser = staticmethod(parser.get_unstructured)` (s1, s6).
- **Edit results** include a BROKEN section naming the calls the edit just broke.

## Limits

- One model (Haiku). The plain-tool baseline is already strong on most tasks, so
  the headroom is in the traps.
- 18 tasks, written by the same person who built the tool. The keys and checks
  are in this directory so they can be inspected and rerun.
- Codeline's arity verdicts are Python only.

## Reproducing

```bash
CODELINE_TASKS=tasks-stdlib.json python3 bench/bench.py prepare <stdlib-copy-with-Lib/> <workdir> base,cl
CODELINE_TASKS=tasks-stdlib.json python3 bench/bench.py prompt <workdir> s1 cl   # prompt for one run
CODELINE_TASKS=tasks-stdlib.json python3 bench/bench.py grade <workdir> <runs.txt> <transcript-dir>
```

The standard-library corpus is any CPython 3.14 `Lib/` directory without
`site-packages`, committed once as the base. Per-run data:
[results-hard.csv](results-hard.csv).
