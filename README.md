# Sharingan

A write-through code intelligence engine. It parses a repository into a graph of
**stable, code-bearing symbol nodes** — and, unlike read-only indexers, it's
designed so edits flow *through* the graph, which is what keeps it from going
stale. See [`ARCHITECTURE.md`](ARCHITECTURE.md) for the design and the thesis.

This repo currently contains the **indexing core** (walk → hash → parse →
extract → resolve → graph). The write layer and MCP server sit on top of it next.

## Status

| Layer | State |
|-------|-------|
| File walk (gitignore-aware, parallel) | ✅ |
| Content hashing + incremental diff | ✅ |
| Tree-sitter parse (Python, JS, TS, TSX/React, Rust, Go, Java, C, HTML, CSS) | ✅ |
| Go: methods nested under receiver types, package-qualified call resolution | ✅ |
| Java: implicit-`this` calls, typed fields (bare access), package imports | ✅ |
| TSX uses the real JSX grammar (not plain TypeScript) — markup isn't a syntax error | ✅ |
| HTML is one node per page (not per element), linked to the CSS rules it references (`class`/`id`) and the JS it calls (inline event handlers) — real cross-language edges, not guesses | ✅ |
| Per-language namespaces: name resolution never crosses an unrelated language boundary (a CSS rule and a C function can share a name safely) | ✅ |
| Symbol extraction + **stable identity** | ✅ |
| CONTAINS + CALLS edges — every edge is certain, not a confidence-weighted guess; ambiguous names refuse rather than resolve | ✅ |
| Import-aware resolution (module path → file; external → no fake edges) | ✅ |
| Aliased imports, Python relative imports, barrel/`__init__` re-export chasing | ✅ |
| Receiver inference: `self.x()` / `this.x()` / constructor bindings / **type annotations** (params, locals, fields) | ✅ |
| EXTENDS / IMPLEMENTS / OVERRIDES edges; dispatch-aware blast radius | ✅ |
| Rust `impl` blocks as containers (`impl:Foo/method:bar`), name-unified with their type | ✅ |
| BM25 search over camelCase/snake_case-split tokens, fused with name ranking | ✅ |
| Targeted incremental re-resolution (O(change), not O(repo)) | ✅ |
| mtime fast-path sync (no-op refresh = stat sweep) + on-disk snapshot warm start | ✅ |
| **The mask**: CAS-guarded `replace_body`, `add/delete_symbol`, graph-aware `rename`, `undo` | ✅ |
| MCP server — stdio (Claude Desktop/Code, Cursor) + HTTP w/ bearer auth (ChatGPT) | ✅ |
| Web dashboard API (`serve-web`) | ✅ |
| End-to-end tests (`tests/pipeline_test.rs`, `tests/mask_test.rs`) | ✅ |
| LSP-augmented resolution (seam open in `resolve.rs`), embedding search backend | ⛔ next |

## Connect an AI to the mask

**Claude Desktop / Claude Code / Cursor (local stdio):**

```json
{
  "mcpServers": {
    "sharingan": {
      "command": "C:/path/to/sharingan.exe",
      "args": ["serve", "C:/path/to/your/repo"]
    }
  }
}
```

**ChatGPT (developer-mode connector, remote HTTPS required):**

```bash
sharingan serve . --http 7461 --token YOUR_SECRET
cloudflared tunnel --url http://127.0.0.1:7461   # gives you an https URL
```

Add the tunnel URL as a custom MCP connector in ChatGPT → Settings →
Connectors (developer mode). Every request must carry
`Authorization: Bearer YOUR_SECRET`.

**Tools the AI gets:** `map`, `search`, `context`, `read`, `impact`,
`replace_body`, `add_symbol`, `delete_symbol`, `rename`, `undo`, `refresh`.
Edits are CAS-guarded (stale hash → rejected with fresh code), atomic, and
every write returns the blast radius of what it may have affected.

## Build & run

Requires the Rust toolchain (`rustup`).

```bash
cargo build --release

# index this repo and print stats
cargo run --release -- index .

# list every symbol id (find the exact id to query)
cargo run --release -- symbols .

# blast radius of a symbol
cargo run --release -- impact . "src/foo.py#fn:handler" --depth 3

# 360° neighborhood of a symbol, as JSON
cargo run --release -- context . "src/foo.py#class:Service/method:run"

cargo test
```

## ⚠️ One thing that may need a nudge: tree-sitter versions

The single most common build failure in this ecosystem is a **version mismatch**
between the `tree-sitter` core and the grammar crates: if two different
`tree-sitter` versions end up in the dependency tree, their `Language` types are
incompatible and you'll get a type error in `lang.rs`.

`Cargo.toml` pins a known-consistent set (core `0.22`, grammars `0.21`). If a
`cargo build` fails on `set_language` / `Query::new` types:

1. `cargo tree -i tree-sitter` — check only **one** version is present.
2. If two appear, bump the grammar crates so they all agree on the core, or pin
   the core to whatever the grammars want.
3. If you move the core to `0.24+`, you must also switch `extract.rs` to the
   streaming-iterator `matches` API and the grammars to their `LANGUAGE` consts.

## Layout

```
Cargo.toml
ARCHITECTURE.md      design + the "best of each tool" table
queries/*.scm        tags queries — add a language by adding one file
src/
  types.rs           the data model (Node, Edge, SymbolKind, Span)
  identity.rs        stable symbol ids — the keystone
  hashing.rs         blake3 digests + incremental diff
  lang.rs            language registry (extension → grammar + query)
  walk.rs            gitignore-aware parallel file discovery
  parse.rs           tree-sitter wrapper
  extract.rs         AST → scoped, code-bearing nodes + refs
  resolve.rs         call sites → CALLS edges (certain, or refused)
  graph.rs           in-memory graph + impact()/context() queries
  pipeline.rs        the orchestrator: build() + incremental update()
  main.rs            CLI driver
```
