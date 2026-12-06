"""Combine repeated benchmark runs into per-task medians.

usage: summarize.py <transcript-dir> <workdir> [<workdir> ...]
Each workdir holds one repeat (from `bench.py prepare`) and its runs.txt.
"""
import os, statistics as st, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__))); import bench
if len(sys.argv) < 3:
    sys.exit(__doc__)
T = sys.argv[1]
rows = {}
for w in sys.argv[2:]:
    for line in open(f"{w}/runs.txt"):
        if not line.strip(): continue
        task, cond, aid = line.split()[:3]
        p = f"{T}/agent-{aid}.jsonl"
        if not os.path.exists(p): continue
        s = bench.transcript_stats(p)
        ok, _ = bench.grade(task, f"{w}/runs/{task}-{cond}", s["answer"])
        rows.setdefault((task, cond), []).append((ok, s))
names = {"t1":"Who reaches sendmail (multi-hop callers)","t2":"Admin-only endpoints in a 1.4k-line file","t3":"Two-file edit (new parameter + caller)","t4":"Module-level constant from env var","t5":"Rename across 4 files incl. tests","t6":"Trace register → SMTP connection","t7":"What an uncommitted change breaks","t8":"Edit one of two near-identical calls"}
print("| Task | Correct (plain / Sharingan) | Turns, median | Total input tokens, median | Excl. fixed prompt, median |")
print("|---|---|---|---|---|")
tot = {"base": [0,0,0,0], "sg": [0,0,0,0]}
for t in sorted(names):
    b, g = rows.get((t,"base"), []), rows.get((t,"sg"), [])
    if not b or not g: continue
    med = lambda xs, k: st.median(x[1][k] for x in xs)
    cb, cg = sum(x[0] for x in b), sum(x[0] for x in g)
    for cond, xs in (("base", b), ("sg", g)):
        tot[cond][0] += sum(x[0] for x in xs); tot[cond][1] += len(xs)
        tot[cond][2] += sum(x[1]["total"] for x in xs); tot[cond][3] += sum(x[1]["variable"] for x in xs)
    pct = lambda k: 100 * (med(g, k) / med(b, k) - 1)
    print(f"| {names[t]} | {cb}/{len(b)} · {cg}/{len(g)} | {med(b,'turns'):g} → {med(g,'turns'):g} | {med(b,'total'):,.0f} → {med(g,'total'):,.0f} ({pct('total'):+.0f}%) | {med(b,'variable'):,.0f} → {med(g,'variable'):,.0f} ({pct('variable'):+.0f}%) |")
b, g = tot["base"], tot["sg"]
print(f"\nAll runs: correct {b[0]}/{b[1]} plain, {g[0]}/{g[1]} Sharingan; total input {b[2]:,} → {g[2]:,} ({100*(g[2]/b[2]-1):+.0f}%); excluding fixed prompt {b[3]:,} → {g[3]:,} ({100*(g[3]/b[3]-1):+.0f}%)")
turns = lambda c: sum(x[1]["turns"] for (t,cc),xs in rows.items() if cc==c for x in xs)
print(f"Turns: {turns('base')} → {turns('sg')} ({100*(turns('sg')/turns('base')-1):+.0f}%)")
