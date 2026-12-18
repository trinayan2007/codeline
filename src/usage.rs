//! Usage logging and repo setup.
//!
//! * Every MCP tool call appends one line to `.codeline/usage.jsonl`: the
//!   tool, bytes returned, duration, success, and for code-reading calls the
//!   total size of the files the returned code belongs to. `codeline stats`
//!   summarizes the log, estimating tokens as bytes / 4.
//! * `codeline init` writes the `codeline` server into `.mcp.json` and (by
//!   default) a `.codeline/` entry in `.gitignore`, and optionally a
//!   CLAUDE.md section.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

use anyhow::Result;
use serde_json::{json, Value};

const LOG: &str = ".codeline/usage.jsonl";

/// Appends one tool call to the usage log. Write errors are ignored.
pub fn log(root: &Path, tool: &str, returned_bytes: usize, millis: u128, ok: bool, whole_file_bytes: Option<usize>) {
    let line = json!({
        "ts": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
        "tool": tool,
        "bytes": returned_bytes,
        "ms": millis,
        "ok": ok,
        "file_bytes": whole_file_bytes,
    });
    // Never write through a symlinked .codeline or log file.
    if !crate::pipeline::Index::state_dir_usable(root) {
        return;
    }
    let path = root.join(LOG);
    if fs::symlink_metadata(&path).map_or(false, |m| !m.file_type().is_file()) {
        return;
    }
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{line}");
    }
}

/// Per-tool summary of the usage log (tokens estimated as bytes / 4).
pub fn stats(root: &Path) -> Result<String> {
    let text = fs::read_to_string(root.join(LOG))
        .map_err(|_| anyhow::anyhow!("no usage recorded yet in {} — connect an AI with `codeline serve` first", root.display()))?;
    #[derive(Default)]
    struct T { calls: usize, errors: usize, bytes: usize, ms: u128, file_bytes: usize, code_bytes: usize }
    let mut per: BTreeMap<String, T> = BTreeMap::new();
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        let t = per.entry(v["tool"].as_str().unwrap_or("?").to_string()).or_default();
        let bytes = v["bytes"].as_u64().unwrap_or(0) as usize;
        t.calls += 1;
        t.errors += usize::from(!v["ok"].as_bool().unwrap_or(true));
        t.bytes += bytes;
        t.ms += v["ms"].as_u64().unwrap_or(0) as u128;
        if let Some(fb) = v["file_bytes"].as_u64() {
            t.file_bytes += fb as usize;
            t.code_bytes += bytes;
        }
    }
    let mut out = format!("{:<14} {:>6} {:>7} {:>11} {:>9}\n", "tool", "calls", "errors", "~tokens out", "avg ms");
    let (mut calls, mut bytes, mut fb, mut cb) = (0, 0, 0, 0);
    for (tool, t) in &per {
        out.push_str(&format!(
            "{:<14} {:>6} {:>7} {:>11} {:>9}\n",
            tool, t.calls, t.errors, t.bytes / 4, t.ms / t.calls.max(1) as u128
        ));
        calls += t.calls;
        bytes += t.bytes;
        fb += t.file_bytes;
        cb += t.code_bytes;
    }
    out.push_str(&format!("total: {calls} calls, ~{} tokens returned\n", bytes / 4));
    if fb > 0 {
        out.push_str(&format!(
            "code reads: ~{} tokens returned vs ~{} tokens to read the same files whole ({:.0}% less)\n",
            cb / 4,
            fb / 4,
            100.0 * (1.0 - cb as f64 / fb as f64)
        ));
    }
    Ok(out)
}

const CLAUDE_MD_NOTE: &str = "<!-- codeline:start -->
## Code navigation and edits: use the `codeline` MCP tools

- Find code with `grep` (text) or `search` (names); hits name the owning symbol.
- Understand with `context` / `impact` — edges are certain; `impact` says if its answer is complete.
- Change code with `edit` (exact text, one or many places, atomic) and `rename` (all call sites).
- Edits are syntax-checked and the index is updated; no need to re-read, re-grep or compile to confirm.
<!-- codeline:end -->
";

/// A file's text, or `None` if it does not exist. Any other failure
/// (unreadable, not UTF-8) is an error, so such a file is never treated as
/// empty and overwritten.
fn read_optional(path: &Path) -> Result<Option<String>> {
    match fs::read(path) {
        Ok(bytes) => String::from_utf8(bytes).map(Some).map_err(|_| {
            anyhow::anyhow!("{} is not valid UTF-8 — not touching it", path.display())
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(anyhow::anyhow!("cannot read {}: {e}", path.display())),
    }
}

/// Sets up a repo for MCP clients. Returns a report of what changed.
pub fn init(root: &Path, claude_md: bool, gitignore: bool) -> Result<String> {
    let root = root.canonicalize()?;
    let exe = std::env::current_exe()?.canonicalize()?;
    let mut report = Vec::new();
    // Check every file that may be modified before writing any of them.
    if claude_md {
        read_optional(&root.join("CLAUDE.md"))?;
    }
    if gitignore {
        read_optional(&root.join(".gitignore"))?;
    }

    // Merge into .mcp.json, keeping other configured servers. A file that
    // does not parse is left untouched.
    let mcp_path = root.join(".mcp.json");
    let mut cfg: Value = match read_optional(&mcp_path)? {
        None => json!({}),
        Some(text) => serde_json::from_str(&text).map_err(|e| {
            anyhow::anyhow!(
                "{} isn't strict JSON ({e}) — not touching it; add the `codeline` server by hand or fix the file",
                mcp_path.display()
            )
        })?,
    };
    if !cfg.is_object() {
        anyhow::bail!("{} is not a JSON object; fix or remove it first", mcp_path.display());
    }
    let servers = cfg
        .as_object_mut()
        .expect("checked above")
        .entry("mcpServers")
        .or_insert_with(|| json!({}));
    if !servers.is_object() {
        anyhow::bail!("`mcpServers` in {} is not an object; fix it first", mcp_path.display());
    }
    servers["codeline"] = json!({
        "command": exe.to_string_lossy(),
        "args": ["serve", root.to_string_lossy()],
    });
    fs::write(&mcp_path, serde_json::to_string_pretty(&cfg)? + "\n")?;
    report.push(format!("wrote {} (server `codeline`)", mcp_path.display()));

    if claude_md {
        let path = root.join("CLAUDE.md");
        let current = read_optional(&path)?.unwrap_or_default();
        let updated = match (current.find("<!-- codeline:start -->"), current.find("<!-- codeline:end -->")) {
            (Some(a), Some(b)) if b > a => {
                let end = b + "<!-- codeline:end -->".len();
                format!("{}{}{}", &current[..a], CLAUDE_MD_NOTE.trim_end(), &current[end..])
            }
            _ if current.is_empty() => CLAUDE_MD_NOTE.to_string(),
            _ => format!("{}\n\n{}", current.trim_end(), CLAUDE_MD_NOTE),
        };
        fs::write(&path, updated)?;
        report.push(format!("updated {} (codeline section)", path.display()));
    }

    if gitignore {
        let path = root.join(".gitignore");
        let current = read_optional(&path)?.unwrap_or_default();
        if current.lines().any(|l| l.trim() == ".codeline/" || l.trim() == ".codeline") {
            report.push(".gitignore already ignores .codeline/".into());
        } else {
            let sep = if current.is_empty() || current.ends_with('\n') { "" } else { "\n" };
            fs::write(&path, format!("{current}{sep}.codeline/\n"))?;
            report.push(format!("added .codeline/ to {}", path.display()));
        }
    }

    report.push("next: restart your MCP client in this repo; check savings later with `codeline stats`".into());
    Ok(report.join("\n"))
}
