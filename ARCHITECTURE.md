# Sharingan — indexing core architecture

The goal is not "another knowledge graph." Every Tier-1 tool (GitNexus, CodeGraph)
already builds one. The thesis is different:

> Read-only indexes go stale because they *watch* the filesystem and chase it.
> Make the index the **editing surface** and it can't go stale — every change
> updates the graph in the same transaction that changes the code.

This crate builds the read/index half of that. The write half (edits flowing
*through* the graph back into files) is a later layer, but the design here is
shaped so that layer drops in without rework.

## What we took from each existing tool

| Idea | Taken from | Why |
|------|-----------|-----|
| Tree-sitter AST parsing, query-driven extraction (`.scm` files) | aider repo-map, GitNexus, everyone | Fastest multi-language parse; declarative, easy to add languages |
| Gitignore-aware parallel file walking | ripgrep (`ignore` crate) | The walk is never the bottleneck |
| Per-file content hashing for incremental diff | Cursor (Merkle tree) | Only re-parse what changed; the reason Cursor *feels* good |
| Blast-radius / impact as a single answer | GitNexus `impact` | Agents shouldn't chain 10 graph queries for one question |
| Refuse-rather-than-guess resolution | GitNexus (the hard way — they shipped a confidence score on ambiguous guesses, then had to retrofit refusal after finding it misled agents) | An edge means certain. Ambiguous name, several candidates, nothing to break the tie → no edge, not a number dressing up a guess |
| **Stable symbol identity across edits** | *nobody ships this* | The keystone. Without it, an edit looks like delete+add and every edge breaks |

## Pipeline (the "main algorithm")

```
                 root dir
                    │
   ┌────────────────▼────────────────┐
   │ 1. WALK      (walk.rs)          │  ignore::WalkBuilder, gitignore-aware,
   │              discover files      │  extension → language filter, size cap
   └────────────────┬────────────────┘
                    │  paths
   ┌────────────────▼────────────────┐
   │ 2. HASH      (hashing.rs)        │  blake3 per file → change detection,
   │              content digests     │  skip unchanged files on re-index
   └────────────────┬────────────────┘
                    │  (path, source, hash)     ── rayon: files parsed in parallel ──
   ┌────────────────▼────────────────┐
   │ 3. PARSE     (parse.rs)          │  tree-sitter → concrete syntax tree
   └────────────────┬────────────────┘
                    │  tree
   ┌────────────────▼────────────────┐
   │ 4. EXTRACT   (extract.rs)        │  run tags query → definitions + call sites,
   │              symbols + refs      │  nest by span containment → scope stack,
   │                                  │  emit code-bearing Nodes + CONTAINS edges
   └────────────────┬────────────────┘
                    │  Node needs an id ───────► 5. IDENTITY (identity.rs)
                    │                              file#kind:name/kind:name...
                    │                              stable across body edits & byte shifts
   ┌────────────────▼────────────────┐
   │ 6. RESOLVE   (resolve.rs)        │  import-aware: module path → target file;
   │              CALLS edges         │  external or ambiguous → NO edge, ever;
   │                                  │  deterministic — same repo, same graph
   └────────────────┬────────────────┘
                    │  nodes + edges
   ┌────────────────▼────────────────┐
   │ 7. GRAPH     (graph.rs)          │  in-memory property graph + in/out adjacency,
   │              store + queries     │  impact() reverse-BFS, context() 360° view
   └─────────────────────────────────┘
```

`pipeline.rs` wires these together into `Index::build(root)` (full) and
`Index::update(changed_paths)` (incremental — re-extract only changed files,
drop their old nodes, re-resolve).

## The keystone: stable node identity (`identity.rs`)

A symbol's id is **not** its byte range and **not** a hash of its body. It is its
*structural path*:

```
src/auth/service.ts#class:AuthService/method:login
```

Consequences, all of which are the point:

- Edit the body of `login` → **same id**. Its incoming CALLS edges survive.
- Insert code above it so every byte range shifts → **same id**.
- Rename `login` → id changes — but a rename is a *rename operation*, not a
  delete+add, so the write layer remaps it deliberately (v-next).

We separately store `span` (mutable location) and `content_hash` (blake3 of the
body, for "did this actually change") so identity and location are decoupled.

## Resolution: how we beat name-matching without an LSP

Every "partial support" language in the existing tools resolves calls by bare
name — which silently fabricates edges (`join()` linking to some random local
`join`). Ours is **import-aware, and every edge is a certainty, not a guess**:

1. If the calling file imported the name with a module path, map that path onto
   actual repo files (`auth.service` → `auth/service.py`, `../lib/util` resolved
   against the importer, `crate::graph` → `src/graph.rs`) and link there.
2. If the module resolves to nothing in the repo (stdlib, npm package, external
   crate) — or to *more than one* file with nothing to pick between them —
   emit **no edge at all**. A missing edge is recoverable; a false edge
   destroys agent trust, and a number attached to a guess doesn't make it less
   of a guess.
3. Otherwise: resolve if the name is unique repo-wide, or unique within the
   calling file. More than one candidate in either pool, with nothing else to
   break the tie, refuses rather than picking one. Fully deterministic — the
   same repo always produces the byte-identical graph.

There is deliberately no confidence score anywhere in the graph. An agent
reading the graph either finds an edge and follows it, or doesn't — a number
on a guess never changed which tokens it read, only what the graph claimed to
know. So every edge claims certainty, and the ones that aren't certain simply
don't exist.

## Incremental updates are targeted, not global

A change to file F re-resolves only: F's own calls, plus calls anywhere whose
callee name is defined in F (old or new version). Nothing else can change, so
nothing else is touched. Update cost scales with the change neighborhood, not
the repo — the property a live multi-editor codebase needs and the
re-index-everything tools lack.

## Deliberately deferred (not in this crate yet)

- On-disk store (this is in-memory). Slot: behind the `Graph` API.
- LSP-augmented resolution for Rust/C++/Go type inference. Slot: `resolve.rs`.
- Aliased imports (`import x as y`) and method receiver-type inference.
- The write path (`apply_edit`) and MCP server. Slot: on top of `Graph`.

## Language support in this cut

Python, JavaScript, TypeScript, Rust — the "strong support" core. Adding a
language is one `queries/<lang>.scm` file plus one line in `lang.rs`.
