<div align="center">

# Codeline

### Coding without Codex or Claude Code.

Connect any AI assistant that speaks [MCP](https://modelcontextprotocol.io) directly to your repository.<br>
It reads, navigates and edits your code like a coding agent: no shell, no file access, no extra product.

[![CI](https://github.com/trinayan2007/codeline/actions/workflows/ci.yml/badge.svg)](https://github.com/trinayan2007/codeline/actions/workflows/ci.yml)
![License: MIT](https://img.shields.io/badge/license-MIT-blue)
![Rust](https://img.shields.io/badge/built%20with-Rust-orange)
![MCP](https://img.shields.io/badge/protocol-MCP-purple)
![Languages](https://img.shields.io/badge/languages-10-green)

[Quick start](#quick-start) ·
[What it does](#what-it-does) ·
[Results](#measured-results) ·
[Tools](#tools) ·
[How it works](#how-it-works)

</div>

---

## At a glance

| | |
|---|---|
| **More accurate** | In our benchmark, agents working only through Codeline were more accurate than the same model using Claude Code's own file tools. |
| **~⅓ fewer steps** | About a third fewer tool calls per task. |
| **~98% less text per lookup** | Reading one function returns 97.5% less text on average than opening its file (CPython standard library). |
| **Edits can't break code silently** | Every edit is hash-checked and syntax-checked, atomic across files, and reports the callers it broke. |

## Why

A coding agent like Codex or Claude Code is an assistant plus a toolbox: a
shell, file access, and an editor. Codeline is that toolbox as an MCP server,
built for safety. Any MCP assistant becomes the agent.

| | Typical coding agent | Assistant + Codeline |
|---|---|---|
| Finds code by | grep, then reading files | asking for the symbol |
| Knows who calls a function | by searching for the name | from the graph, with "is this list complete?" |
| Edits | text replacement in a file | rejected if the code is stale or the result doesn't parse |
| Multi-file change | one file at a time | atomic, with undo |
| After changing a signature | runs tests to find breakage | told every call site that breaks, and why |
| Runs code and tests | yes | **no** (see [Limitations](#limitations)) |

## What it does

```text
$ changes          # after making get_ip()'s argument required

call sites into changed code (11): 5 raise TypeError with the new signature, 6 still match
  CTFd/utils/decorators/__init__.py#fn:ratelimit/.../fn:ratelimit_function  L169: ip_address = current_user.get_ip()
      BREAKS: does not pass required argument `req`
      `current_user` is bound by the import at L8 `from CTFd.utils import user as current_user` → CTFd/utils/user/__init__.py
  CTFd/plugins/challenges/__init__.py#class:BaseChallenge/method:solve  L289: ip=get_ip(req=request)
      ok: matches the new signature
  ...
```

This is the case that matters: `current_user` looks like an object, but it is
a module imported under an alias. An agent with plain file tools missed this
call every time. With Codeline it got it right every time, in one step.

Everything the assistant does goes through the **Mask**, the layer between the
assistant and your files:

| | |
|---|---|
| **Reads by symbol** | `read AuthService.login` returns that method, not a 2,000-line file. `context` gives its callers, callees and imports. `impact` gives everything that depends on it, and says whether that list is complete. |
| **Guarded writes** | Edits name a symbol or exact text. They are rejected if the code changed since it was read, or if the result doesn't parse. |
| **Atomic changes** | Multi-file edits and renames apply all together or not at all. The last edit can be undone. |
| **Consequences up front** | An edit that changes a Python signature lists every call site it broke and why. Functions stored as values (`staticmethod(mod.f)`) and calls the graph couldn't resolve are listed too. |
| **Never guesses** | A call is linked only when its target is certain. Everything else is reported as unresolved, never guessed. |
| **Always current** | Every call re-syncs with disk first, so changes from you, your editor or git are seen immediately. |

Languages: **Python, JavaScript, TypeScript, TSX, Rust, Go, Java, C, HTML, CSS.**
Other text files are indexed whole; binary and very large files appear in the tree.

## Quick start

**1. Install**

Download a binary for Linux, macOS or Windows from
[Releases](https://github.com/trinayan2007/codeline/releases), or build it:

```bash
git clone https://github.com/trinayan2007/codeline
cd codeline
cargo build --release          # binary: target/release/codeline
```

**2a. Connect a chat assistant** (ChatGPT and other remote MCP clients)

```bash
export CODELINE_TOKEN="$(openssl rand -hex 24)"   # or --token-file <path>
codeline serve /path/to/repo --http 7461          # http://127.0.0.1:7461/mcp
```

Put an HTTPS tunnel in front of it, then add it as a custom MCP connector in
your assistant. Clients that can send headers use the URL ending in `/mcp`
with `Authorization: Bearer <token>`. **ChatGPT** connectors offer only OAuth
or no authentication, so use the secret URL `https://<tunnel>/mcp/<token>`
with "No authentication": step by step in [docs/chatgpt.md](docs/chatgpt.md).

- The token comes from `--token-file`, then `CODELINE_TOKEN`; with neither, one
  is generated and printed once at startup. It must be at least 16 characters.
  `--token <value>` still works but is visible in the process list.
- Only `POST /mcp` and `POST /mcp/<token>` are served. A request with an `Origin` header that is not
  local is refused; clients that send no `Origin` are fine. A JSON-RPC batch
  may hold at most 50 calls.
- `--read-only` removes the change tools (`edit`, `replace_body`,
  `add_symbol`, `delete_symbol`, `rename`, `undo`) from the tool list and
  refuses them.

**2b. Or connect a local agent** (Claude Code, Cursor)

```bash
cd /path/to/repo
/path/to/codeline init .                     # writes .mcp.json, adds .codeline/ to .gitignore
```

`--no-gitignore` leaves `.gitignore` alone.

**3. Ask it to work.** For example: *"Find what breaks if `get_ip` requires its
argument, then fix every caller."*

The index is cached in `.codeline/` inside the repository; deleting it is safe.
The cache is checked on load: if it names a path the walker would not list, the
index is rebuilt, and a `.codeline` that is a symlink is ignored (the index is
then kept in memory only).
Requirements: a stable Rust toolchain, and `git` on `PATH` for `changes`.

## Tools

Every argument that names code accepts an id or a name such as `Class.method`.

| Read and navigate | | Change | |
|---|---|---|---|
| `search` | find symbols by name or keyword | `edit` | replace exact text in a node; several edits across files apply atomically |
| `grep` | regex search; each hit names its symbol | `replace_body` | replace a node's whole source (hash-checked) |
| `map` | directory tree with top-level symbols | `add_symbol` | insert code at the end of a file or after a node |
| `outline` | one file's symbols and regions with line ranges | `delete_symbol` | delete a node with its decorators and doc comments |
| `read` | source and hash of one or more symbols | `rename` | rename a symbol, its call sites and imports |
| `context` | callers, callees, members, imports, inheritance | `undo` | revert the last edit, or the last `steps` edits; refuses if a file changed since |
| `impact` | everything that transitively calls a symbol | `changes` | uncommitted changes as symbols, with every call site checked |
| `path` | shortest call chain between two symbols | `refresh` | force a re-sync with disk |
| | | `history` | recent edit transactions and the files each changed |

Every change tool takes `dry_run: true` to return the diff without writing.
With `--read-only`, the change tools are disabled.

## Measured results

**Accuracy on hard tasks.** We wrote 18 tasks on CTFd and on the CPython
standard library (325k lines): bugs far from their symptom, signature changes
reached through aliases and runtime class lookups, functions stored as values,
and same-named decoys. The same model did each task several times, once with
Claude Code's own file tools (read, grep, glob, edit) and once with Codeline
only. Edits were graded by hidden behaviour tests.

- **Agents using Codeline were more accurate.** Every miss happened with the
  file tools, on a hidden connection Codeline states directly: a module imported
  under an object-like alias, and a method defined by assignment.
- **About a third fewer tool calls** and about a fifth fewer input tokens per task.

**Less text per lookup.** One function read through Codeline is on average
**97.5% smaller** than its file (median 99%, all 16,324 functions in the CPython
standard library); 86% on CTFd, whose files are smaller.

Method, per-run data and rerun instructions: [bench/results-hard.md](bench/results-hard.md).

## How it works

```text
walk ──► hash ──► parse (tree-sitter) ──► extract ──► skeleton ──► resolve ──► graph ──► Mask ──► MCP
                    per file, parallel     symbols,     dirs, files,  certain calls,             guarded reads
                                           calls,       headings,     imports,                   and edits
                                           imports      loose code    inheritance
```

1. **Walk** the repository (respecting `.gitignore`) and hash every file.
2. **Parse** each file with tree-sitter and run a per-language query (`queries/*.scm`).
3. **Build nodes** with stable ids (`src/auth.py#class:Auth/method:login`). Imports
   and loose top-level code get nodes too, so every line has an owner.
4. **Resolve** calls only when certain: `self`/`super` → typed receiver → import
   path → same-file definition → unique name. Anything ambiguous gets no link.
5. **Update incrementally**: a changed file is re-parsed and only affected calls
   re-resolved. Tests check that the result equals a full rebuild.

More detail: [ARCHITECTURE.md](ARCHITECTURE.md).

<details>
<summary><b>Command line</b></summary>

```bash
codeline index <path>                       # build the index, print counts
codeline symbols <path>                     # list every node id
codeline impact <path> <id> --depth 3       # transitive callers
codeline context <path> <id>                # neighbours of one node (JSON)
codeline audit <path>                       # per language: calls linked vs refused, and why
codeline audit <path> --sample 50           # print linked calls with their call expression
codeline stats <path>                       # tokens returned through MCP vs reading the same files whole
codeline serve-web <path> --port 8080       # web dashboard (open the URL it prints)
```

</details>

<details>
<summary><b>Dashboard</b></summary>

```bash
cd dashboard && npm install && npm run build
codeline serve-web /path/to/repo            # add --read-only to disable edits
```

A local web view of what connects to what: a map of the files in a folder and
the calls and imports between them, the exact calls behind any link, each
symbol's callers, callees and impact, and edits made through the same guarded
operations, with a receipt for every check.

It listens on 127.0.0.1 and prints a URL such as
`http://localhost:8080/?token=...`; open that one. The token is new on every
run. The page only loads with the token in the URL, and every API request
must send it in the `X-Codeline-Token` header. Only the dashboard's own origin
is accepted, so pages on other localhost ports (including a Vite dev server)
cannot call the API. The dashboard can open the directory given on the
command line and its subdirectories, nothing else.

</details>

<details>
<summary><b>Manual MCP configuration</b></summary>

```json
{
  "mcpServers": {
    "codeline": { "command": "/path/to/codeline", "args": ["serve", "/path/to/repo"] }
  }
}
```

</details>

## Limitations

- **It doesn't run code.** There is no shell or test-runner tool, so an assistant
  using only Codeline can't execute tests or reproduce a bug at runtime.
  Changes are syntax-checked, not run.
- Method calls whose receiver type can't be determined from the source
  (untyped parameters, chained calls like `a().b()`) are not linked; they are
  reported as unresolved. `codeline audit` shows how many a repository has.
- Signature verdicts (breaks / still matches) are Python-only for now.
- Types come from the syntax tree only; there is no language-server integration.
- Each `serve` process holds the index in memory (about 100 MB for a 2,000-file repository).

## Development

```bash
cargo test
```

Adding a language: a tree-sitter grammar crate, a `queries/<lang>.scm` file, and
an entry in `src/lang.rs`. Keep grammar crates on one `tree-sitter` core version
(`cargo tree -i tree-sitter` should show a single version).

## License

MIT. See [LICENSE](LICENSE).
