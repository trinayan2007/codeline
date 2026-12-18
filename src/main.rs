//! `codeline` CLI: index inspection commands, the MCP server (`serve`),
//! the web UI (`serve-web`), repo setup (`init`), and token usage (`stats`).

use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};
use codeline::Index;

#[derive(Parser)]
#[command(name = "codeline", version, about = "Code graph and guarded edits for AI coding agents (MCP server and CLI)")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Index a directory and print stats.
    Index { path: PathBuf },
    /// List everything that transitively calls a symbol.
    Impact {
        path: PathBuf,
        /// Exact symbol id, e.g. `src/auth.ts#class:AuthService/method:login`.
        symbol: String,
        #[arg(long, default_value_t = 3)]
        depth: u32,
    },
    /// Show a symbol's signature, callers, callees, and children as JSON.
    Context { path: PathBuf, symbol: String },
    /// Report call resolution per language and why unresolved calls were not linked.
    Audit {
        path: PathBuf,
        /// Print this many linked call sites (evenly spaced) with their call
        /// expression and target, instead of the summary table.
        #[arg(long, default_value_t = 0)]
        sample: usize,
        /// Only sample call sites in files of this language (e.g. python).
        #[arg(long)]
        lang: Option<String>,
    },
    /// List every symbol id.
    Symbols { path: PathBuf },
    /// Dump every node as JSON.
    Dump { path: PathBuf },
    /// Serve the index over MCP. Default: stdio. With --http: streamable HTTP
    /// on 127.0.0.1:<port>/mcp; a bearer token is always required.
    Serve {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Serve over HTTP on this port instead of stdio.
        #[arg(long)]
        http: Option<u16>,
        /// HTTP: read the bearer token (16+ characters) from this file.
        /// Without it, the CODELINE_TOKEN environment variable is used; with
        /// neither, a token is generated and printed once at startup.
        #[arg(long)]
        token_file: Option<PathBuf>,
        /// HTTP: the bearer token on the command line. Visible to other
        /// users in the process list; prefer CODELINE_TOKEN or --token-file.
        #[arg(long)]
        token: Option<String>,
        /// Leave out and refuse every tool that writes files.
        #[arg(long)]
        read_only: bool,
    },
    /// Set up a repo for MCP clients: writes (merges) .mcp.json and adds
    /// .codeline/ to .gitignore.
    Init {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Also add a short "use the codeline tools" section to CLAUDE.md.
        #[arg(long)]
        claude_md: bool,
        /// Do not add .codeline/ to .gitignore.
        #[arg(long)]
        no_gitignore: bool,
        /// Accepted for compatibility; adding .codeline/ is now the default.
        #[arg(long, hide = true)]
        gitignore: bool,
    },
    /// Show token usage recorded for Codeline tool calls.
    Stats {
        #[arg(default_value = ".")]
        path: PathBuf,
    },
    /// Serve the interactive web UI and API on 127.0.0.1. Prints the URL to
    /// open, which carries a token generated for this run. Only <path> and
    /// its subdirectories can be opened.
    ServeWeb {
        #[arg(default_value = ".")]
        path: PathBuf,
        #[arg(long, default_value_t = 8080)]
        port: u16,
        /// Refuse every tool that writes files.
        #[arg(long)]
        read_only: bool,
    },
}

/// Warns when a token file can be read by other users (Unix only).
fn warn_if_shared(path: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = std::fs::metadata(path) {
            if meta.permissions().mode() & 0o077 != 0 {
                eprintln!(
                    "codeline: warning: {} is readable by other users; consider `chmod 600`",
                    path.display()
                );
            }
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Audit { path, sample, lang } => {
            if sample > 0 {
                let mask = codeline::Mask::open(&path)?;
                let g = &mask.index.graph;
                let mut targets: Vec<&str> = g
                    .edges()
                    .filter(|e| e.kind == codeline::EdgeKind::Calls)
                    .map(|e| e.to.as_str())
                    .collect();
                targets.sort();
                targets.dedup();
                let mut sites = Vec::new();
                for t in targets {
                    if lang.as_deref().map_or(true, |l| g.node(t).map_or(false, |n| n.lang == l)) {
                        for s in mask.call_sites(t) {
                            sites.push((s, t.to_string()));
                        }
                    }
                }
                let step = (sites.len() / sample).max(1);
                println!("{} linked call sites; showing every {}th", sites.len(), step);
                for (i, (s, t)) in sites.iter().enumerate().filter(|(i, _)| i % step == 0).take(sample) {
                    println!("[{i}] {}:{}  {}\n      -> {t}", s.file, s.line, s.text);
                }
                return Ok(());
            }
            let index = Index::build(&path)?;
            println!(
                "{:<11} {:>7} {:>9} {:>12} {:>10} {:>13} {:>6}",
                "language", "calls", "resolved", "not in repo", "ambiguous", "untyped recv", "other"
            );
            let mut tot = [0usize; 6];
            for (lang, r) in index.resolution_audit() {
                for i in 0..6 {
                    tot[i] += r[i];
                }
                let pct = |n: usize| format!("{n} ({:.0}%)", 100.0 * n as f64 / r[0].max(1) as f64);
                println!(
                    "{:<11} {:>7} {:>9} {:>12} {:>10} {:>13} {:>6}",
                    lang, r[0], pct(r[1]), pct(r[2]), pct(r[3]), pct(r[4]), pct(r[5])
                );
            }
            let pct = |n: usize| format!("{n} ({:.0}%)", 100.0 * n as f64 / tot[0].max(1) as f64);
            println!(
                "{:<11} {:>7} {:>9} {:>12} {:>10} {:>13} {:>6}",
                "all", tot[0], pct(tot[1]), pct(tot[2]), pct(tot[3]), pct(tot[4]), pct(tot[5])
            );
            println!("not in repo = builtin/library calls (correctly unlinked); ambiguous = a bare name with several repo definitions; untyped recv = obj.method() whose receiver type is unknown");
        }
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
                Ok(()) => println!("snapshot written to .codeline/index.json"),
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
                println!("[d{}] {}", h.depth, h.id);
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
            nodes.sort_by(|a, b| a.id.cmp(&b.id)); // stable output order
            println!("{}", serde_json::to_string_pretty(&nodes)?);
        }
        Cmd::Serve { path, http, token_file, token, read_only } => match http {
            Some(port) => {
                use codeline::netguard::{resolve_token, TokenSource};
                let env = std::env::var("CODELINE_TOKEN").ok();
                let (token, source) = resolve_token(token.as_deref(), token_file.as_deref(), env.as_deref())?;
                match source {
                    TokenSource::Flag => eprintln!(
                        "codeline: warning: --token is visible to other users in the process list; \
                         use the CODELINE_TOKEN environment variable or --token-file instead"
                    ),
                    TokenSource::Generated => eprintln!(
                        "codeline: no token given (CODELINE_TOKEN or --token-file); generated one for this run:\n  {token}"
                    ),
                    TokenSource::File | TokenSource::Env => {}
                }
                if let Some(f) = &token_file {
                    warn_if_shared(f);
                }
                codeline::mcp::serve_http(&path, port, &token, read_only)?
            }
            None => {
                if token.is_some() || token_file.is_some() {
                    eprintln!("codeline: --token and --token-file only apply with --http; ignored");
                }
                codeline::mcp::serve(&path, read_only)?
            }
        },
        Cmd::Init { path, claude_md, no_gitignore, gitignore: _ } => {
            println!("{}", codeline::usage::init(&path, claude_md, !no_gitignore)?);
        }
        Cmd::Stats { path } => {
            print!("{}", codeline::usage::stats(&path)?);
        }
        Cmd::ServeWeb { path, port, read_only } => {
            codeline::web_server::serve(&path, port, read_only)?;
        }
    }
    Ok(())
}
