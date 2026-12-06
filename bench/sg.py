#!/usr/bin/env python3
"""sg — call one Sharingan MCP tool on a repo: sg.py <repo> <tool> ['<json args>']"""
import json, os, subprocess, sys
repo, tool = sys.argv[1], sys.argv[2]
try:
    args = json.loads(sys.argv[3]) if len(sys.argv) > 3 else {}
except ValueError:  # a bare word such as a path or a name
    args = sys.argv[3]
BIN = os.environ.get("SHARINGAN_BIN") or os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "target", "release", "sharingan")
p = subprocess.Popen([BIN, "serve", repo],
                     stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
out, _ = p.communicate(json.dumps({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                                   "params": {"name": tool, "arguments": args}}) + "\n", timeout=120)
res = json.loads(out.splitlines()[0])["result"]
print("".join(c.get("text", "") for c in res.get("content", [])))
