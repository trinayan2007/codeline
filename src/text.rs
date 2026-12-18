//! Compact plain-text rendering of mask tool results, returned by MCP
//! `tools/call`.
//!
//! Output is plain lines rather than JSON: each id once, hashes shortened to
//! 12 characters (the mask accepts any prefix of 8 or more), no repeated
//! field names. The web dashboard uses the JSON from `mcp::call_tool`.

use anyhow::{anyhow, Result};
use serde_json::Value;

use crate::graph::ImpactHit;
use crate::mask::{EditReceipt, MapDir, Mask, NodeView, OutlineEntry, RenameReceipt};

const LIST_CAP: usize = 40;
/// Sources up to this many lines are returned inline by search/context.
const INLINE_LINES: usize = 40;

/// The bare name at the end of an id: `a.py#class:A/method:go` -> `go`.
fn last_name(id: &str) -> &str {
    let chain = id.split_once('#').map_or(id, |(_, c)| c);
    let seg = chain.rsplit('/').next().unwrap_or(chain);
    seg.split_once(':').map_or(seg, |(_, n)| n)
}

/// Executes one mask tool by name and returns its result as compact text.
pub fn call_tool_text(mask: &mut Mask, name: &str, args: &Value) -> Result<String> {
    let dry = match args.get("dry_run") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(anyhow!("`dry_run` must be true or false")),
    } && matches!(name, "edit" | "replace_body" | "add_symbol" | "delete_symbol" | "rename");
    mask.set_dry_run(dry);
    let out = call_tool_inner(mask, name, args);
    mask.set_dry_run(false);
    let diff = mask.take_diff();
    match (out, diff) {
        (Ok(_), Some(d)) if dry => Ok(format!("dry run — nothing was written. The change would be:\n{d}")),
        (out, _) => out,
    }
}

fn call_tool_inner(mask: &mut Mask, name: &str, args: &Value) -> Result<String> {
    // A bare string or array stands for the tool's main argument:
    // `read ["a","b"]`, `outline "src/x.py"`.
    let wrapped;
    let args = match args {
        Value::String(_) | Value::Array(_) => {
            let key = match name {
                "search" => "query",
                "grep" => "pattern",
                "map" | "outline" => "path",
                "changes" => "base",
                _ => "symbol",
            };
            wrapped = serde_json::json!({ key: args.clone() });
            &wrapped
        }
        other => other,
    };
    let s = |k: &str| -> Result<String> {
        args.get(k)
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| anyhow!("missing argument `{k}`"))
    };
    let opt = |k: &str| args.get(k).and_then(Value::as_str).map(str::to_string);

    match name {
        "search" => {
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(10) as usize;
            let query = s("query")?;
            let hits = mask.search(&query, limit)?;
            if hits.is_empty() {
                return Ok("no matches — try grep for text inside code".into());
            }
            let mut out = hits
                .iter()
                .map(|h| format!("{}  L{}  {}", h.id, h.line, h.signature))
                .collect::<Vec<_>>()
                .join("\n");
            // With exactly one exact name match, append its source if it has
            // no children and is at most INLINE_LINES long.
            let exact: Vec<&str> = hits
                .iter()
                .map(|h| h.id.as_str())
                .filter(|id| last_name(id) == query.rsplit(['.', '/', ':']).next().unwrap_or(&query))
                .collect();
            if let [only] = exact.as_slice() {
                let v = mask.read(only)?;
                if v.children.is_empty() && v.body.lines().count() <= INLINE_LINES {
                    out.push_str("\n\n");
                    out.push_str(&node_view(&v));
                }
            }
            Ok(out)
        }
        "grep" => {
            let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(30) as usize;
            let (hits, total) = mask.grep(&s("pattern")?, opt("path").as_deref(), limit)?;
            if hits.is_empty() {
                return Ok("no matches".into());
            }
            let mut out = hits
                .iter()
                .map(|h| format!("{}  L{}  {}", h.id, h.line, h.text))
                .collect::<Vec<_>>()
                .join("\n");
            if total > hits.len() {
                out.push_str(&format!("\n+{} more matches (narrow with path or a tighter pattern)", total - hits.len()));
            }
            Ok(out)
        }
        "read" => {
            let ids: Vec<String> = match (args.get("symbol"), args.get("symbols")) {
                (Some(Value::Array(a)), _) | (_, Some(Value::Array(a))) => {
                    a.iter().filter_map(Value::as_str).map(str::to_string).collect()
                }
                (Some(Value::String(one)), _) => vec![one.clone()],
                _ => return Err(anyhow!("missing argument `symbol`")),
            };
            let views = mask.read_many(&ids)?;
            Ok(views.iter().map(node_view).collect::<Vec<_>>().join("\n\n"))
        }
        "context" => {
            let c = mask.context(&s("symbol")?)?;
            let v = mask.read(&c.id)?;
            let small = v.children.is_empty() && v.body.lines().count() <= INLINE_LINES;
            let mut out = if small {
                // Show the source instead of the signature.
                format!("{}  L{}  hash {}\n{}", c.id, c.lines, &c.content_hash[..12], v.body)
            } else {
                format!("{}  L{}  hash {}\n{}", c.id, c.lines, &c.content_hash[..12], c.signature)
            };
            let mut groups: Vec<(String, Vec<String>)> = Vec::new();
            for r in &c.related {
                match groups.last_mut() {
                    Some((rel, ids)) if *rel == r.relation => ids.push(r.id.clone()),
                    _ => groups.push((r.relation.clone(), vec![r.id.clone()])),
                }
            }
            let refs = mask.value_references(&c.id);
            if !refs.is_empty() {
                groups.push(("used as a value (not called) at".into(), refs.iter().map(|r| format!("{}  L{}: {}", r.caller, r.line, r.text)).collect()));
            }
            for (rel, ids) in groups {
                out.push_str(&format!("\n{rel} ({}):", ids.len()));
                for id in ids.iter().take(LIST_CAP) {
                    out.push_str(&format!("\n  {id}"));
                }
                if ids.len() > LIST_CAP {
                    out.push_str(&format!("\n  +{} more", ids.len() - LIST_CAP));
                }
            }
            Ok(out)
        }
        "impact" => {
            let depth = args.get("depth").and_then(Value::as_u64).unwrap_or(3) as u32;
            let sym = s("symbol")?;
            let mut hits = mask.impact(&sym, depth)?;
            if let Some(within) = opt("within") {
                hits.retain(|h| h.id.starts_with(within.trim_start_matches("./")));
            }
            let mut out = impact_list(&hits, "affected", usize::MAX);
            let unconfirmed = mask.unconfirmed_callers(&sym)?;
            if unconfirmed.is_empty() {
                out.push_str("\ncomplete: no unresolved calls with this name exist in the repo");
            } else {
                out.push_str(&format!("\nunconfirmed ({}): same-named calls the graph could not resolve — check these, not the whole repo:", unconfirmed.len()));
                for (id, line) in unconfirmed.iter().take(LIST_CAP) {
                    out.push_str(&format!("\n  {id} L{line}"));
                }
            }
            Ok(out)
        }
        "outline" => {
            let o = mask.outline(&s("path")?)?;
            let mut out = format!("{}  {}", o.id, o.signature);
            for c in &o.children {
                outline_entry(&mut out, c, &o.id, 1);
            }
            Ok(out)
        }
        "map" => {
            let depth = args.get("depth").and_then(Value::as_u64).unwrap_or(1) as u32;
            let tree = mask.map(opt("path").as_deref(), depth)?;
            let mut out = String::new();
            map_dir(&mut out, &tree, 0);
            Ok(out.trim_end().to_string())
        }
        "edit" => {
            // Each edit is addressed by `symbol`, or by `file` + the exact
            // text (the owning node is found from where the text occurs).
            let target = |mask: &mut Mask, e: &Value| -> Result<(String, String, String)> {
                let f = |k: &str| e.get(k).and_then(Value::as_str).map(str::to_string);
                let old = f("old").ok_or_else(|| anyhow!("each edit needs old and new"))?;
                let new = f("new").ok_or_else(|| anyhow!("each edit needs old and new"))?;
                let sym = match (f("symbol"), f("file")) {
                    (Some(sym), _) => sym,
                    (None, Some(file)) => mask.owner_of_text(&file, &old)?,
                    (None, None) => return Err(anyhow!("each edit needs symbol or file")),
                };
                Ok((sym, old, new))
            };
            if let Some(Value::Array(list)) = args.get("edits") {
                let edits = list.iter().map(|e| target(mask, e)).collect::<Result<Vec<_>>>()?;
                return Ok(receipt(&mask.edit_many(&edits)?));
            }
            let (sym, old, new) = target(mask, args)?;
            let r = mask.edit(&sym, &old, &new, opt("expected_hash").as_deref())?;
            Ok(receipt(&r))
        }
        "changes" => {
            let depth = args.get("depth").and_then(Value::as_u64).unwrap_or(2) as u32;
            let c = mask.changes(opt("base").as_deref(), depth)?;
            if c.changed.is_empty() {
                return Ok("no changes vs the base".into());
            }
            let mut out = format!("changed ({}):", c.changed.len());
            for n in &c.changed {
                let flag = if n.signature_changed { "  [signature changed]" } else { "" };
                out.push_str(&format!("\n  {}{}\n    {}", n.id, flag, n.signature));
                for o in &n.overridden_by {
                    out.push_str(&format!("\n    overridden by {o}"));
                }
            }
            if !c.sites.is_empty() {
                let broken = c.sites.iter().filter(|s| matches!(s.breaks, Some(Some(_)))).count();
                let checked = c.sites.iter().filter(|s| s.breaks.is_some()).count();
                out.push_str(&format!("\ncall sites into changed code ({}):", c.sites.len()));
                if checked > 0 {
                    out.push_str(&format!(
                        " {broken} raise TypeError with the new signature, {} still match{}",
                        checked - broken,
                        if checked < c.sites.len() { format!(", {} not checked", c.sites.len() - checked) } else { String::new() }
                    ));
                }
                for site in &c.sites {
                    out.push_str(&site_line(site));
                }
            }
            if c.possible_total > 0 {
                out.push_str(&format!(
                    "\ncalls with the same name whose target is not resolved ({}{}) — they reach the changed code only if their receiver is that class or module at runtime:",
                    c.possible_total,
                    if c.possible.len() < c.possible_total { format!(", first {}", c.possible.len()) } else { String::new() }
                ));
                for site in &c.possible {
                    out.push_str(&site_line(site).replace("BREAKS:", "would break:").replace("ok: matches", "would match"));
                }
            }
            if !c.references.is_empty() {
                out.push_str(&format!(
                    "\nused as a value, not called ({}) — whatever later calls these is not checked; look at how they are called:",
                    c.references.len()
                ));
                for r in &c.references {
                    out.push_str(&format!("\n  {}  L{}: {}", r.caller, r.line, r.text));
                }
            }
            out.push('\n');
            out.push_str(&impact_list(&c.affected, "all callers, transitively", usize::MAX));
            Ok(out)
        }
        "path" => {
            let chain = mask.path(&s("from")?, &s("to")?)?;
            let mut out = String::new();
            for (i, (id, site)) in chain.iter().enumerate() {
                if i > 0 {
                    out.push_str("\n  -> ");
                }
                out.push_str(id);
                if let Some(site) = site {
                    out.push_str(&format!("\n       via L{}: {}", site.line, site.text));
                    if let Some(r) = &site.receiver {
                        out.push_str(&format!("\n       ({r})"));
                    }
                }
            }
            Ok(out)
        }
        "replace_body" => {
            let r = mask.replace_body(&s("symbol")?, &s("new_code")?, &s("expected_hash")?)?;
            Ok(receipt(&r))
        }
        "add_symbol" => {
            let anchor = opt("anchor").unwrap_or_else(|| "end".into());
            let r = mask.add_symbol(&s("file")?, &s("code")?, &anchor)?;
            Ok(receipt(&r))
        }
        "delete_symbol" => {
            let r = mask.delete_symbol(&s("symbol")?, &s("expected_hash")?)?;
            Ok(receipt(&r))
        }
        "rename" => {
            let r = mask.rename(&s("symbol")?, &s("new_name")?)?;
            Ok(rename_receipt(&r))
        }
        "undo" => {
            let steps = match args.get("steps") {
                None | Some(Value::Null) => 1,
                Some(v) => v.as_u64().filter(|n| (1..=50).contains(n)).ok_or_else(|| anyhow!("`steps` must be an integer from 1 to 50"))? as usize,
            };
            Ok(format!("restored: {}", mask.undo_steps(steps)?.join(", ")))
        }
        "history" => {
            let h = mask.history(20);
            if h.is_empty() {
                return Ok("no edits recorded".into());
            }
            Ok(h.iter()
                .map(|(seq, time, label, state, files)| format!("#{seq} {state} {label} — {} (t={time})", files.join(", ")))
                .collect::<Vec<_>>()
                .join("\n"))
        }
        "refresh" => {
            let (c, d) = mask.sync()?;
            Ok(format!("synced: {c} changed, {d} deleted"))
        }
        other => Err(anyhow!("unknown tool `{other}`")),
    }
}

fn node_view(v: &NodeView) -> String {
    let mut out = format!("{}  L{}  hash {}", v.id, v.lines, &v.content_hash[..12]);
    if v.children.is_empty() {
        out.push('\n');
        out.push_str(&v.body);
    } else {
        for c in &v.children {
            outline_entry(&mut out, c, &v.id, 1);
        }
    }
    out
}

/// Children shown relative to their file: `12-40 fn:run  def run():`.
fn outline_entry(out: &mut String, e: &OutlineEntry, parent: &str, depth: usize) {
    let short = e.id.strip_prefix(parent).map(|s| s.trim_start_matches('#')).unwrap_or(&e.id);
    let short = short.rsplit('/').next().filter(|_| depth > 1).unwrap_or(short);
    let indent = "  ".repeat(depth);
    if e.lines.is_empty() {
        out.push_str(&format!("\n{indent}{}  {}", e.id, e.signature));
    } else {
        out.push_str(&format!("\n{indent}{} {}  {}", e.lines, short, e.signature));
    }
    for m in &e.members {
        outline_entry(out, m, parent, depth + 1);
    }
}

fn map_dir(out: &mut String, d: &MapDir, depth: usize) {
    let indent = "  ".repeat(depth);
    match &d.collapsed {
        Some(note) if d.dirs.is_empty() && d.files.is_empty() => {
            out.push_str(&format!("{indent}{}  ({note})\n", d.dir));
            return;
        }
        Some(note) => out.push_str(&format!("{indent}{}  ({note})\n", d.dir)),
        None if d.dir != "." => out.push_str(&format!("{indent}{}\n", d.dir)),
        None => {}
    }
    let inner = if d.dir == "." { depth } else { depth + 1 };
    for sub in &d.dirs {
        map_dir(out, sub, inner);
    }
    let pad = "  ".repeat(inner);
    for f in &d.files {
        let name = f.file.rsplit('/').next().unwrap_or(&f.file);
        if f.contains.is_empty() {
            out.push_str(&format!("{pad}{name} [{}]\n", f.lang));
        } else {
            out.push_str(&format!("{pad}{name}: {}\n", f.contains.join(", ")));
        }
    }
}

fn impact_list(hits: &[ImpactHit], label: &str, cap: usize) -> String {
    let mut out = format!("{label} ({})", hits.len());
    let cap = cap.min(LIST_CAP);
    for h in hits.iter().take(cap) {
        out.push_str(&format!("\n  d{} {}", h.depth, h.id));
    }
    if hits.len() > cap {
        out.push_str(&format!("\n  +{} more (use impact)", hits.len() - cap));
    }
    out
}

fn receipt(r: &EditReceipt) -> String {
    let mut out = if r.ok {
        match &r.new_hash {
            Some(h) => format!("ok {}  hash {} — syntax checked, written, index updated", r.symbol, &h[..12]),
            None => format!("ok {} — syntax checked, written, index updated", r.symbol),
        }
    } else {
        format!("FAILED {}", r.symbol)
    };
    if !r.new_ids.is_empty() {
        out.push_str(&format!("\nnow: {}", r.new_ids.join(", ")));
    }
    if !r.impact.is_empty() {
        out.push('\n');
        out.push_str(&impact_list(&r.impact, "may affect", 8));
    }
    if !r.broken.is_empty() {
        out.push_str(&format!(
            "\nBROKEN: {} call site{} no longer match the new signature (they raise TypeError):",
            r.broken.len(),
            if r.broken.len() == 1 { "" } else { "s" }
        ));
        for site in &r.broken {
            out.push_str(&site_line(site));
        }
    }
    if !r.references.is_empty() {
        out.push_str(&format!(
            "\nCHECK: the changed signature is also used as a value here ({}); calls through these are not checked:",
            r.references.len()
        ));
        for s in &r.references {
            out.push_str(&format!("\n  {}  L{}: {}", s.caller, s.line, s.text));
        }
    }
    for w in &r.warnings {
        out.push_str(&format!("\nwarning: {w}"));
    }
    out
}

/// One call site: caller, line, call text, then the verdict against the
/// current signature and what the receiver is, when known.
fn site_line(site: &crate::mask::CallSite) -> String {
    let mut out = format!("\n  {}  L{}: {}", site.caller, site.line, site.text);
    match &site.breaks {
        Some(Some(reason)) => out.push_str(&format!("\n      BREAKS: {reason}")),
        Some(None) => out.push_str("\n      ok: matches the new signature"),
        None => {}
    }
    if let Some(r) = &site.receiver {
        out.push_str(&format!("\n      {r}"));
    }
    out
}

fn rename_receipt(r: &RenameReceipt) -> String {
    let mut out = format!(
        "renamed — {} sites in {} files, syntax checked, every certain call site and import updated: {}",
        r.rewritten_sites,
        r.files_changed.len(),
        r.sites.join(", ")
    );
    if let Some(id) = &r.new_id {
        out.push_str(&format!("\nnew id: {id}"));
    }
    if r.remaining_total == 0 {
        out.push_str("\nverified: the old name no longer appears anywhere in the repo");
    } else {
        out.push_str(&format!("\nold name still appears {} times (strings/comments/other symbols — review):", r.remaining_total));
        for m in &r.remaining {
            out.push_str(&format!("\n  {m}"));
        }
    }
    for w in &r.warnings {
        out.push_str(&format!("\nwarning: {w}"));
    }
    out
}
