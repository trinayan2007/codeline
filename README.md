# Sharingan

Sharingan indexes a repository into a graph of code symbols and serves it to AI
coding agents over [MCP](https://modelcontextprotocol.io). The agent reads and
edits code through the graph: it asks for a function instead of a file, gets
callers and call chains in one call, and makes edits that are hash-checked and
syntax-checked before anything is written.

- **Symbols, not files.** Every function, class, method, constant and rule is a
  node with a stable id (`src/auth.py#class:Auth/method:login`). Code outside
  any symbol (imports, module-level statements) belongs to a `#heading` or
  `#loose:…` node, so every line of a parsed file has an owner.
- **Certain edges only.** A call is linked only when the target can be resolved
  without guessing (imports, receiver types, return types). Ambiguous calls get
  no edge rather than a likely one.
- **Guarded edits.** Edits are addressed by symbol id or exact text, rejected if
  the code changed since it was read, and rejected if the result does not
  parse. Renames rewrite every resolved call site and import across files in
  one transaction. The last edit can be undone.
- **Always current.** Every tool call first re-syncs with disk (unchanged files
  cost one `stat`), and edits update the graph in the same step that writes
  the file.

Languages: Python, JavaScript, TypeScript, TSX, Rust, Go, Java, C, HTML, CSS.
Other text files are indexed as whole-file nodes; binary and very large files
appear in the tree without content.

## How this differs from other code-graph tools

Repository maps and code-graph servers for agents usually do one of two
things: link calls by matching names (fast, but a call to `save()` gets linked
to every `save` in the repo), or wrap a language server (precise, but you need
one running per language). Sharingan works from the syntax tree alone, and
differs in a few ways:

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
git clone <this repo> sharingan
cd sharingan
cargo build --release
# binary: target/release/sharingan
```

## Use it with an AI agent

From the repository you want to work on:

```bash
/path/to/sharingan init .              # writes/merges .mcp.json for Claude Code and Cursor
/path/to/sharingan init . --claude-md  # also adds a short note to CLAUDE.md telling the agent to use the tools
```

Or configure the MCP server by hand:

```json
{
  "mcpServers": {
    "sharingan": { "command": "/path/to/sharingan", "args": ["serve", "/path/to/repo"] }
  }
}
```

For clients that need a remote HTTP endpoint (e.g. ChatGPT connectors):

```bash
sharingan serve . --http 7461            # prints a bearer token if --token is not given
```

Every request must send `Authorization: Bearer <token>`. Put an HTTPS tunnel
in front of it if the client is not on the same machine.

The index is cached in `.sharingan/` inside the repository (add it to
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
sharingan index <path>                       # build the index, print counts
sharingan symbols <path>                     # list every node id
sharingan impact <path> <id> --depth 3       # transitive callers
sharingan context <path> <id>                # neighbours of one node (JSON)
sharingan audit <path>                       # per language: calls linked vs refused, and why
sharingan audit <path> --sample 50           # print linked calls with their call expression
sharingan stats <path>                       # tokens returned through MCP vs reading the same files whole
sharingan serve-web <path> --port 8080       # web dashboard (build it first, see below)
```

### Dashboard

```bash
cd dashboard && npm install && npm run build
sharingan serve-web /path/to/repo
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

**Correctness on hard tasks** ([bench/results-hard.md](bench/results-hard.md)).
18 tasks on CTFd and on the CPython standard library (325k lines): injected
bugs far from their symptom, signature changes reached through aliases and
runtime class lookups, functions stored as values, same-named decoys. Claude
Haiku, 3 runs per task per condition, edits graded by hidden behaviour tests.

| | Plain file tools | Sharingan |
|---|---|---|
| Correct | 50 / 54 (93%) | 54 / 54 (100%) |
| Tool calls per run | 8.2 | 5.4 |
| Input tokens per run | 443k | 350k |

Both misses with plain tools were the agent misreading a hidden connection: a
module imported under an object-like alias (`current_user.get_ip()`), and a
method defined by assignment in a class body. On the other 16 tasks both
conditions were always right, and Sharingan mostly saved steps.

An earlier, easier benchmark on CTFd measured cost only (all 48 runs correct in
both conditions): [bench/results.md](bench/results.md).

## Limitations

- Method calls whose receiver type cannot be determined from the source
  (untyped parameters, loop variables, chained calls like `a().b()`) are not
  linked. `sharingan audit` shows how many such calls a repository has.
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
