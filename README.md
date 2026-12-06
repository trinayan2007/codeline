# Codeline

**Coding without Codex or Claude Code.** Connect any AI assistant that speaks
[MCP](https://modelcontextprotocol.io) (ChatGPT through a custom connector, or
any other MCP client) directly to your repository, and it can work on your code
the way a coding agent does: find the function it needs, see who calls it and
what a change would break, and make safe multi-file edits. No shell, no file
access, no separate coding-agent product.

In our benchmark, agents working only through Codeline were **more accurate
than the same model using Claude Code's own file tools** (read, grep, edit), and
needed about a third fewer steps. A function lookup returns **about 98% less
text** than opening the file it lives in. Details:
[Measured results](#measured-results).

Underneath is a graph of the repository's code symbols, and the **Mask**: the
only way the assistant touches the code. Every read and write goes through it:

- **Reads by symbol, not by file.** `read AuthService.login` returns that
  method; `context` gives its callers, callees and imports; `impact` gives
  everything that transitively depends on it, and says whether that list is
  complete.
- **Writes are guarded.** An edit names a symbol (or exact text in a file). It
  is rejected if the code changed since the assistant read it, and rejected if
  the result no longer parses. Multi-file edits and renames apply atomically or
  not at all, and the last edit can be undone.
- **Edits report their consequences.** When an edit changes a Python
  signature, the result lists every call site it broke and why.
- **Always current.** Every call re-syncs with disk first, so edits made outside
  Codeline (by you, your editor, git) are seen immediately.

What it does not do: run code. There is no shell or test-runner tool, so an
assistant working only through Codeline can't execute tests or reproduce a
bug at runtime the way Codex or Claude Code can. Changes are syntax-checked,
not run.

## The graph

- **Symbols, not files.** Every function, class, method, constant and rule is a
  node with a stable id (`src/auth.py#class:Auth/method:login`). Code outside
  any symbol (imports, module-level statements) belongs to a `#heading` or
  `#loose:…` node, so every line of a parsed file has an owner.
- **Certain edges only.** A call is linked only when the target can be resolved
  without guessing (imports, receiver types, return types). Ambiguous calls get
  no edge rather than a likely one.

Languages: Python, JavaScript, TypeScript, TSX, Rust, Go, Java, C, HTML, CSS.
Other text files are indexed as whole-file nodes; binary and very large files
appear in the tree without content.

## How this differs from other code-graph tools

Repository maps and code-graph servers for agents usually do one of two
things: link calls by matching names (fast, but a call to `save()` gets linked
to every `save` in the repo), or wrap a language server (precise, but you need
one running per language). Most are also read-only helpers for an agent that
already has a shell and file access. Codeline works from the syntax tree
alone, and differs in a few ways:

- **It is a complete working surface, not a lookup helper.** Reading,
  navigation, impact analysis and editing all go through the Mask, so an
  assistant with nothing but MCP access can do coding-agent work on a repo.
- **It refuses rather than guesses.** A call is linked only when the target can
  be determined. Everything else is reported as unresolved, with a list of the
  same-named candidates. An agent can trust an empty "callers" list, because
  `impact` says whether the list is complete.
- **It states conclusions, not just evidence.** After a Python signature
  change, `changes` marks each call site as breaking (with the reason) or
  still matching. It explains what an aliased receiver is bound to, and lists
  places where the function is stored as a value. In testing, agents threw out
  raw call-site lists that contradicted their own reading of the code, but
  followed a stated verdict.
- **Edits cannot land on stale or broken code.** Every edit is checked against
  the code's current hash and must still parse. Multi-file edits and renames
  are atomic, and the edit result lists any callers the edit broke.
- **Every byte has an owner.** Imports, module-level statements and loose code
  are nodes too, so nothing in a file is invisible to the graph or impossible
  to edit through it.
- **The benchmark is public and graded.** Correctness is measured on hard
  tasks, with hidden behaviour tests and per-run data:
  [bench/results-hard.md](bench/results-hard.md). The results include what did
  not improve.

## Requirements

- Rust toolchain (stable) to build.
- Node.js 18+ only if you want to build the optional web dashboard.
- `git` on `PATH` for the `changes` tool.

## Install

```bash
git clone https://github.com/trinayan2007/codeline
cd codeline
cargo build --release
# binary: target/release/codeline
```

## Use it from a chat assistant (ChatGPT and other remote MCP clients)

Serve the repository over HTTP:

```bash
codeline serve /path/to/repo --http 7461            # prints a bearer token if --token is not given
```

Every request must send `Authorization: Bearer <token>`. Put an HTTPS tunnel
in front of it when the client is not on the same machine, then add the tunnel
URL as a custom MCP connector in the client. The assistant then has the full
tool set below, and every edit it makes goes through the Mask's checks.

## Use it with a coding agent (Claude Code, Cursor)

From the repository you want to work on:

```bash
/path/to/codeline init .              # writes/merges .mcp.json for Claude Code and Cursor
/path/to/codeline init . --claude-md  # also adds a short note to CLAUDE.md telling the agent to use the tools
```

Or configure the MCP server by hand:

```json
{
  "mcpServers": {
    "codeline": { "command": "/path/to/codeline", "args": ["serve", "/path/to/repo"] }
  }
}
```

The index is cached in `.codeline/` inside the repository (add it to
`.gitignore`, or run `init --gitignore`). Deleting it is safe; it is rebuilt.

## Tools

Every argument that names code accepts an id or a name such as
`Class.method`.

| Tool | What it does |
|------|--------------|
| `search` | Find symbols by name or keyword. |
| `grep` | Regex search; each hit names the node that owns the line. |
| `map` | Directory tree with each file's top-level symbols. |
| `outline` | One file's heading, symbols and loose code with line ranges, or a directory's entries. |
| `read` | Source and hash of one or more nodes. |
| `context` | A symbol's callers, callees, members, imports and inheritance. |
| `impact` | Everything that transitively calls a symbol, with hop counts. |
| `path` | Shortest call chain between two symbols, with the call expression at each hop. |
| `changes` | Uncommitted changes (or changes since a git ref) as changed symbols, with every call site into them and all callers. After a signature change (Python), each call site is marked as breaking (and why) or still matching; unresolved same-named calls and uses of the function as a value are listed too. |
| `edit` | Replace exact text inside a node (located by symbol or file); several edits across files apply atomically. If the edit changes a signature, the result lists the call sites it broke. |
| `replace_body` | Replace a node's whole source; requires the hash from `read`. |
| `add_symbol` | Insert code into a file at the end or after a given node. |
| `delete_symbol` | Delete a node, including its decorators and doc comments. |
| `rename` | Rename a symbol and every resolved call site and import. |
| `undo` | Revert the last edit. |
| `refresh` | Force a re-sync with disk. |

## Command line

```bash
codeline index <path>                       # build the index, print counts
codeline symbols <path>                     # list every node id
codeline impact <path> <id> --depth 3       # transitive callers
codeline context <path> <id>                # neighbours of one node (JSON)
codeline audit <path>                       # per language: calls linked vs refused, and why
codeline audit <path> --sample 50           # print linked calls with their call expression
codeline stats <path>                       # tokens returned through MCP vs reading the same files whole
codeline serve-web <path> --port 8080       # web dashboard (build it first, see below)
```

### Dashboard

```bash
cd dashboard && npm install && npm run build
codeline serve-web /path/to/repo
```

The dashboard shows the file tree with each file's heading, symbols and loose
code, a graph view of calls, symbol details and blast radius, and edits made
through the same guarded operations. It only accepts requests from localhost.

## How it works

1. **Walk** the repository (respecting `.gitignore`) and hash every file.
2. **Parse** each file with tree-sitter and run a per-language query
   (`queries/*.scm`) to find definitions, calls, imports, inheritance and
   type bindings.
3. **Build nodes**: nest definitions by span, assign ids from the scope path,
   attach decorators/doc comments to the symbol below them, and split the rest
   of the file into heading and loose regions.
4. **Resolve** calls in a fixed order: `self`/`this` → typed receiver
   (annotation, constructor, declared return type, field chain) → import path
   → same-file definition → unique name. Anything still ambiguous gets no edge.
5. **Update incrementally**: a changed file is re-parsed and only the calls
   that could have changed are re-resolved. Tests check that the result equals
   a full rebuild.

More detail: [ARCHITECTURE.md](ARCHITECTURE.md).

## Measured results

**Accuracy on hard tasks.** 18 tasks on CTFd and on the CPython standard library
(325k lines): bugs whose symptom is far from the cause, signature changes
reached through import aliases and runtime class lookups, functions stored as
values, same-named decoys. Each task was run several times by the same model in
two ways: with Claude Code's own file tools (read, grep, glob, edit), and with
Codeline only. Edits were graded by hidden behaviour tests.

- **Agents using Codeline were more accurate.** Every miss happened with the
  file tools, and each was the agent misreading a hidden connection in the
  code: a module imported under an object-like alias, and a method defined by
  assignment in a class body. Codeline states those connections directly, so
  the agent no longer had to infer them.
- **About a third fewer tool calls** per task, and about a fifth fewer input
  tokens.

**Less text per lookup.** Reading one function through Codeline returns on
average **97.5% less text** than opening the file it lives in (median 99%,
across all 16,324 functions in the CPython standard library). On CTFd, whose
files are smaller, the figure is 86%.

Full method, per-run data and how to rerun everything:
[bench/results-hard.md](bench/results-hard.md). An earlier cost-only benchmark
on CTFd: [bench/results.md](bench/results.md).

## Limitations

- Method calls whose receiver type cannot be determined from the source
  (untyped parameters, loop variables, chained calls like `a().b()`) are not
  linked. `codeline audit` shows how many such calls a repository has.
- No language-server integration yet; types come from the syntax tree only.
- Each `serve` process holds the index in memory (about 100 MB for a
  2,000-file repository).

## Development

```bash
cargo test                  # unit and end-to-end tests
```

Adding a language: a tree-sitter grammar crate, a `queries/<lang>.scm` file,
and an entry in `src/lang.rs`. Keep tree-sitter grammar crates on versions that
share one `tree-sitter` core (`cargo tree -i tree-sitter` should show a single
version).

## License

MIT — see [LICENSE](LICENSE).
