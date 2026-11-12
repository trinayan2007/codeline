# Sharingan - Requirements Documentation

## Project Overview
Sharingan is a write-through code intelligence engine that parses repositories into a graph of stable, code-bearing symbol nodes. Unlike read-only indexers, it's designed so edits flow through the graph, keeping it from going stale.

## System Requirements

### Backend (Rust)
- **Rust Toolchain**: 1.70+ (stable)
- **Cargo**: Package manager and build system
- **Operating System**: Windows, Linux, macOS (cross-platform)

### Frontend (Dashboard)
- **Node.js**: 18+ or 20+
- **npm**: Comes with Node.js
- **TypeScript**: 6.0.2
- **Vite**: 8.1.1
- **React**: 19.2.7

## Dependencies

### Rust Dependencies (Cargo.toml)
- **tree-sitter**: 0.22 (Core parsing library)
- **tree-sitter-python**: 0.21
- **tree-sitter-javascript**: 0.21
- **tree-sitter-typescript**: 0.21
- **tree-sitter-rust**: 0.21
- **tree-sitter-go**: 0.21
- **tree-sitter-java**: 0.21
- **ignore**: 0.4 (Gitignore-aware file walking)
- **rayon**: 1 (Data parallelism)
- **blake3**: 1 (Content hashing)
- **once_cell**: 1 (Lazy statics)
- **serde**: 1 (Serialization)
- **serde_json**: 1 (JSON support)
- **clap**: 4 (CLI parsing)
- **anyhow**: 1 (Error handling)
- **tiny_http**: 0.12 (HTTP server)

### Frontend Dependencies (package.json)
- **@monaco-editor/react**: 4.7.0 (Code editor)
- **lucide-react**: 1.23.0 (Icons)
- **react**: 19.2.7 (UI framework)
- **react-dom**: 19.2.7 (React DOM)
- **vis-network**: 10.1.0 (Graph visualization)

### Dev Dependencies
- **@types/node**: 24.13.2
- **@types/react**: 19.2.17
- **@types/react-dom**: 19.2.3
- **@vitejs/plugin-react**: 6.0.3
- **oxlint**: 1.71.0 (Linting)
- **typescript**: 6.0.2
- **vite**: 8.1.1

## Installation Instructions

### Prerequisites Setup

1. **Install Rust**:
   ```bash
   # Visit https://rustup.rs/ for installation
   curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
   ```

2. **Install Node.js**:
   ```bash
   # Visit https://nodejs.org/ for installation
   # Or use nvm: nvm install 20
   ```

### Backend Installation

```bash
# Navigate to project root
cd sharingan

# Build the Rust project
cargo build --release

# Run tests
cargo test

# Index a repository
cargo run --release -- index .
```

### Frontend Installation

```bash
# Navigate to dashboard directory
cd dashboard

# Install dependencies
npm install

# Run development server
npm run dev

# Build for production
npm run build

# Preview production build
npm run preview
```

## Build & Run Commands

### Backend (Rust)
```bash
# Build release version
cargo build --release

# Index a directory
cargo run --release -- index <path>

# List all symbols
cargo run --release -- symbols <path>

# Get blast radius
cargo run --release -- impact <path> <symbol_id> --depth 3

# Get context
cargo run --release -- context <path> <symbol_id>

# Serve MCP server (stdio)
cargo run --release -- serve <path>

# Serve MCP server (HTTP)
cargo run --release -- serve <path> --http 7461 --token YOUR_SECRET

# Serve web dashboard
cargo run --release -- serve-web <path> --port 8080
```

### Frontend (Dashboard)
```bash
cd dashboard

# Development mode
npm run dev

# Production build
npm run build

# Lint code
npm run lint

# Preview build
npm run preview
```

## Language Support

Currently supported languages with tree-sitter grammars:
- Python
- JavaScript
- TypeScript
- TSX (React) — uses the dedicated JSX-aware grammar, not plain TypeScript
- Rust
- Go
- Java
- C — functions, structs, unions, enums, typedefs; no import/module resolution (C has none)
- HTML — one node per page, linked to the CSS rules (`class`/`id`) and JS functions (inline event handlers) it actually uses
- CSS — rules keyed by selector; no call graph

## Architecture Components

### Core Modules
- **types.rs**: Data model (Node, Edge, SymbolKind, Span)
- **identity.rs**: Stable symbol IDs
- **hashing.rs**: Blake3 content hashing
- **lang.rs**: Language registry
- **walk.rs**: Gitignore-aware file discovery
- **parse.rs**: Tree-sitter wrapper
- **extract.rs**: AST to symbol extraction
- **resolve.rs**: Call site resolution
- **graph.rs**: In-memory graph + queries
- **pipeline.rs**: Build orchestrator
- **mask.rs**: CAS-guarded edit operations
- **mcp.rs**: MCP server implementation
- **web_server.rs**: Web dashboard API
- **search.rs**: BM25 search implementation
- **store.rs**: On-disk persistence

### Dashboard Components
- **App.tsx**: Main application
- **CodeEditor.tsx**: Monaco editor integration
- **GraphView.tsx**: Graph visualization
- **SearchBar.tsx**: Symbol search
- **ContextPanel.tsx**: Symbol context display
- **BlastRadius.tsx**: Impact visualization
- **FileTree.tsx**: Repository file tree
- **TelemetryPanel.tsx**: Statistics display
- **TransactionLogs.tsx**: Edit history

## MCP Integration

### Claude Desktop / Claude Code / Cursor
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

### ChatGPT (with tunnel)
```bash
sharingan serve . --http 7461 --token YOUR_SECRET
cloudflared tunnel --url http://127.0.0.1:7461
```

## Testing

### Backend Tests
```bash
cargo test
```

Test files:
- `tests/pipeline_test.rs`: End-to-end pipeline tests
- `tests/mask_test.rs`: Mask operation tests

### Frontend Testing
Currently uses linting:
```bash
cd dashboard
npm run lint
```

## Known Issues & Considerations

### Tree-sitter Version Compatibility
The project pins tree-sitter core to 0.22 and grammar crates to 0.21 for consistency. If build fails:
1. Check versions: `cargo tree -i tree-sitter`
2. Ensure only one version is present
3. If upgrading to 0.24+, update `extract.rs` to streaming-iterator API

## Performance Optimizations

### Rust Release Profile
- Opt-level: 3
- LTO: thin
- Codegen-units: 1

### Parallel Processing
- Rayon for parallel file parsing
- Incremental re-resolution (O(change), not O(repo))
- Content hashing for fast change detection

## Security Considerations

- HTTP server supports bearer token authentication
- CAS-guarded edit operations prevent stale edits
- No external network dependencies for core indexing

## Deployment

### Binary Distribution
```bash
cargo build --release
# Binary located at target/release/sharingan.exe (Windows)
# or target/release/sharingan (Linux/macOS)
```

### Web Dashboard
```bash
# Build dashboard
cd dashboard
npm run build

# Serve with backend
cd ..
cargo run --release -- serve-web . --port 8080
```

## Development Workflow

1. Make changes to Rust code
2. Run `cargo test` to verify
3. Run `cargo build --release` to build
4. Test CLI commands
5. For dashboard changes: `cd dashboard && npm run dev`

## Contributing Guidelines

- Follow Rust coding standards
- Use `cargo fmt` for formatting
- Run `cargo clippy` for linting
- Add tests for new features
- Update documentation

## License
MIT License
