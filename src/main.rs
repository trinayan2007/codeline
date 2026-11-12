//! `sharingan` CLI — a thin driver over the indexing core, enough to see the
//! engine work end to end. The real consumer will be an MCP server on top of
//! `Index`/`Graph`; this is for humans and smoke tests.

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};
use sharingan::Index;

#[derive(Parser)]
#[command(name = "sharingan", version, about = "Write-through code intelligence — indexing core")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Index a directory and print stats.
    Index { path: PathBuf },
    /// Blast radius: everything that transitively CALLS a symbol id.
    Impact {
        path: PathBuf,
        /// Exact symbol id, e.g. `src/auth.ts#class:AuthService/method:login`.
        symbol: String,
        #[arg(long, default_value_t = 3)]
        depth: u32,
    },
    /// 360° view of a symbol: signature, callers, callees, children (JSON).
    Context { path: PathBuf, symbol: String },
    /// List every symbol id (handy for finding the exact id to query).
    Symbols { path: PathBuf },
    /// Dump every node as JSON.
    Dump { path: PathBuf },
    /// Serve the mask over MCP. Default: stdio (Claude Desktop, Claude Code,
    /// Cursor). With --http: streamable HTTP for ChatGPT connectors (put a
    /// cloudflared/ngrok tunnel in front; add --token for auth).
    Serve {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Serve over HTTP on this port instead of stdio.
        #[arg(long)]
        http: Option<u16>,
        /// Require `Authorization: Bearer <token>` on HTTP requests.
        #[arg(long)]
        token: Option<String>,
    },
    /// Serve the interactive web UI and API
    ServeWeb {
        #[arg(default_value = ".")]
        path: PathBuf,
        #[arg(long, default_value_t = 8080)]
        port: u16,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Index { path } => {
            let t = std::time::Instant::now();
            let index = Index::build(&path)?;
            println!(
                "indexed {} files → {} symbols, {} edges in {:.2?}",
                index.digests.len(),
                index.graph.node_count(),
                index.graph.edge_count(),
                t.elapsed()
            );
            match index.save(&path) {
                Ok(()) => println!("snapshot written to .sharingan/index.json"),
                Err(e) => eprintln!("snapshot not written: {e}"),
            }
        }
        Cmd::Impact { path, symbol, depth } => {
            let index = Index::build(&path)?;
            let hits = index.graph.impact(&symbol, depth);
            if hits.is_empty() {
                eprintln!("no callers found for `{symbol}` — is the id exact? try `symbols`.");
            }
            for h in hits {
                println!("[d{} c{:.2}] {}", h.depth, h.confidence, h.id);
            }
        }
        Cmd::Context { path, symbol } => {
            let index = Index::build(&path)?;
            match index.graph.context(&symbol) {
                Some(ctx) => println!("{}", serde_json::to_string_pretty(&ctx)?),
                None => eprintln!("symbol not found: `{symbol}` — try `symbols`."),
            }
        }
        Cmd::Symbols { path } => {
            let index = Index::build(&path)?;
            let mut ids: Vec<&str> = index.graph.nodes().map(|n| n.id.as_str()).collect();
            ids.sort_unstable();
            for id in ids {
                println!("{id}");
            }
        }
        Cmd::Dump { path } => {
            let index = Index::build(&path)?;
            let mut nodes: Vec<_> = index.graph.nodes().collect();
            nodes.sort_by(|a, b| a.id.cmp(&b.id)); // stable output for diffing
            println!("{}", serde_json::to_string_pretty(&nodes)?);
        }
        Cmd::Serve { path, http, token } => match http {
            Some(port) => sharingan::mcp::serve_http(&path, port, token)?,
            None => sharingan::mcp::serve(&path)?,
        },
        Cmd::ServeWeb { path, port } => {
            sharingan::web_server::serve(&path, port)?;
        }
    }
    Ok(())
}
