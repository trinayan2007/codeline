# Architecture

## Modules

| File | Responsibility |
|------|----------------|
| `src/walk.rs` | Find files under the root, respecting ignore files. |
| `src/hashing.rs` | blake3 digests per file; diff two digest sets. |
| `src/lang.rs` | Map extensions to tree-sitter grammars and `queries/*.scm`. |
| `src/parse.rs` | Run tree-sitter on one file. |
| `src/extract.rs` | Turn a syntax tree into nodes, containment, call sites, imports, inheritance and type bindings. |
| `src/identity.rs` | Build and parse node ids. |
| `src/resolve.rs` | Turn call sites, imports and inheritance into edges. |
| `src/graph.rs` | In-memory graph with adjacency, `impact` and `context` queries. |
| `src/pipeline.rs` | `Index`: full build, incremental update, refresh from disk, snapshot save/load. |
| `src/store.rs` | Snapshot format (`.sharingan/index.json`). |
| `src/search.rs` | BM25 over identifier-split tokens. |
| `src/mask.rs` | Read and edit operations used by every client: lookup, search, grep, outline, changes, path, guarded edits, rename, undo. |
| `src/arity.rs` | Checks a Python call against a parameter list (would it raise `TypeError`). |
| `src/text.rs` | Plain-text rendering of mask results for MCP clients. |
| `src/mcp.rs` | MCP server over stdio and HTTP. |
| `src/web_server.rs` | Dashboard HTTP server and JSON API. |
| `src/netguard.rs` | Request checks shared by the HTTP servers (host/origin, bearer token, body size). |
| `src/usage.rs` | Per-call usage log, `stats`, and `init`. |
| `src/main.rs` | Command-line interface. |

## Build pipeline

```
walk ─► hash ─► parse ─► extract ─► build skeleton ─► resolve ─► graph
          (parallel per file)          (dirs, files)   (heritage, overrides,
                                                         calls, imports)
```

`Index::build` runs every stage. `Index::update(changed, deleted)` re-extracts
only the given files and re-resolves the calls that can be affected (below).
`Index::refresh` finds changed files by comparing mtime and size first and
hashing only files whose stat changed.

## Nodes

Every node has an id, kind, name, file, span, signature and content hash.

- **Ids** are structural paths: `src/auth.py#class:Auth/method:login`. Editing
  a body or moving code within a file does not change the id. Renaming does.
  Same-named siblings are disambiguated with `$1`, `$2`, … in document order.
  Kind tags (`fn`, `class`, `method`, …) are part of the id format.
- **Skeleton**: one `Dir` node per directory (`src/`) and one `File` node per
  file (`src/auth.py`), linked by CONTAINS edges. Parsed files are containers;
  other text files carry their text; binary and files over 512 KB carry none.
- **Regions**: the part of a parsed file outside every top-level symbol is
  split into one `#heading` (the leading imports, package line, includes,
  module docstring and comments) and one `#loose:after:<previous>` node per
  remaining stretch of top-level code. Whitespace belongs to no node; every
  other byte belongs to exactly one top-level node (tested).
- **Attachments**: decorators, doc comments directly above a definition,
  `export`, and `#[...]` attributes are part of the symbol's span.
  `decl_byte` marks where the declaration itself starts.
- **Return types**: functions store their declared return type reduced to one
  name (`Optional[User]` → `User`, `Result<Graph, E>` → `Graph`).

## Resolution

A call becomes an edge only when the target is determined; otherwise no edge
is created.

Bare calls `f()` (never resolved to a method):
1. The name was imported from a module path that maps to one repo file (re-export
   chains through `index.ts`, `__init__.py` and `pub use` are followed up to 3 hops).
   Python absolute imports are anchored at the repo root or a source root (a
   directory holding top-level packages, or `src/`, `lib/`, `Lib/`), so `import json`
   never lands on a repo file `app/json.py`. Rust `crate::`, `self::` and `super::`
   are anchored at the crate root and the importing module.
2. The import leads outside the repo, but exactly one definition in the same file shadows it.
3. The name is defined once in the repo, in a scope the calling file can see. A
   function nested inside another function is visible only inside its parent.
4. Several definitions repo-wide, exactly one in the same file.

Method calls `x.m()`:
1. `self` / `this` / `cls`: the enclosing class, then its bases in method
   resolution order (C3 for Python). `super().m()` starts after the class.
2. The receiver is an imported module (`import a.b`, a Go package, or a submodule
   imported with `from pkg import mod`): the member inside it. An imported class
   used as a receiver is looked up through that class.
3. The receiver is a type name: a static/class method.
4. The receiver has a known type. The binding used is the nearest one before the
   call in the same function (or an enclosing one) or at module level. Types come
   from annotations, constructors, declared return types of called functions, ORM
   lookups (`Model.query….first()`, `db.session.get(Model, …)`), and field chains
   (`self.index.graph` follows each class's field types). `self.x` bindings count
   only inside their own class and its bases. Parameters, loop/with/except targets
   and tuple targets shadow outer bindings. A binding inside a branch counts only
   if every candidate binding agrees on the type.

Methods are matched to their class by node id, not by class name.

Name resolution never crosses language boundaries, except within the
JavaScript family (JS, TS, TSX, HTML event handlers).

Other edges: EXTENDS / IMPLEMENTS from inheritance facts, OVERRIDES between a
method and the base-class method it shadows, IMPORTS from the node holding an
import statement to the imported symbol (or file, or package directory), and
IMPORTS from an HTML page to the CSS rules its `class`/`id` attributes use.

## Checks on signature changes

`changes`, and the receipt of any edit that changes a declaration, check every
resolved call site against the new parameter list (Python): each site is
reported as breaking (with the reason: a required argument not passed, an
unknown keyword, too many positional arguments) or still matching. Sites the
checker cannot read with certainty (`*args` unpacking, lambdas, decorators that
may change the signature) get no verdict. `changes` also lists:
- same-named calls the graph could not resolve, each with the verdict it would
  get if it reached the changed code;
- places where the changed function is used as a value (`staticmethod(mod.f)`,
  passed as an argument), whose eventual calls are not checked;
- methods that override the changed one.

A call through an imported module carries a note naming the import line that
binds the receiver.

`sharingan audit` reports, per language, how many call sites were linked and
classifies the rest (library/builtin, ambiguous name, unknown receiver).

## Incremental updates

For a set of touched files, the calls re-resolved are those in:
- the touched files;
- files that call any name defined in a touched file before or after the change;
- files containing a class whose inheritance chain passes through a touched file;
- files whose imports name an affected symbol or whose module paths match a touched file;
- files whose receivers use a field a touched file binds, or whose bindings come
  from a function whose declared return type is affected;
- every file with Python imports, when the set of Python source roots changes.

Inheritance and override edges are recomputed for the whole graph. The
skeleton is rebuilt from the file list. Tests compare the result of an
incremental update with a full rebuild.

## Edits

All edits go through `Mask`:
1. Re-sync with disk.
2. Check the caller's content hash (or, for `edit`, that the exact text still
   occurs once).
3. Splice the new bytes and parse the result; reject the edit if it no longer
   parses.
4. Write atomically (temp file + rename), update the index, save the snapshot.
5. Return the new hash and the callers that may be affected.

`rename` collects the definition, every resolved call site and matching import
lines, validates every file, then writes them together. `undo` restores the
files touched by the last edit.

## Adding a language

1. Add the grammar crate to `Cargo.toml` (same tree-sitter core version).
2. Write `queries/<lang>.scm` using the capture names documented in
   `queries/python.scm` (`@def.<kind>`, `@name`, `@ref.call`, `@ref.method`,
   `@ref.import`, `@bind.*`, `@heritage.*`).
3. Register it in `src/lang.rs`.
4. If the language has a package/import file, add its heading node kinds to
   `is_heading_unit` in `src/extract.rs`.
