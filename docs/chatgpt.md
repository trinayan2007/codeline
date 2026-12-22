# Connect ChatGPT to a repository

ChatGPT talks to remote MCP servers over HTTPS. Its custom connectors offer
OAuth or no authentication, not a bearer header, so Codeline gives it a
**secret URL**: the token is part of the path, and anyone with the URL has
access. Treat the URL like a password.

You need a ChatGPT plan that can add custom MCP servers (Plus, Pro, Business,
Enterprise or Education, on the web), and a tunnel that gives your machine a
public HTTPS address. The steps below use Cloudflare's free quick tunnel;
ngrok or Tailscale Funnel work the same way.

## 1. Start Codeline

```bash
export CODELINE_TOKEN="$(openssl rand -hex 24)"
codeline serve /path/to/repo --http 7461
```

Add `--read-only` if ChatGPT should only read and navigate, not edit.

## 2. Open a tunnel

```bash
cloudflared tunnel --url http://127.0.0.1:7461
```

It prints an address such as `https://random-words.trycloudflare.com`.

## 3. Add the connector in ChatGPT

In ChatGPT settings, add a custom MCP server (under Plugins, or Apps &
Connectors → Advanced → Developer mode on older layouts):

- **URL:** `https://random-words.trycloudflare.com/mcp/<your CODELINE_TOKEN>`
- **Authentication:** No authentication

Start a chat, enable the connector, and ask, for example: *"Use codeline to
find what breaks if `get_ip` requires its argument, then fix every caller."*

## What protects the repository

- Only the secret URL (or `Authorization: Bearer <token>` on `/mcp`) is
  accepted. The token must be at least 16 characters.
- Every edit is a checked transaction: never outside the repository, never
  in `.git/` or ignored files, syntax-checked, atomic across files, and
  undoable (`history`, `undo`). `dry_run: true` shows the diff first.
- `--read-only` disables every change tool.

The URL can appear in the tunnel provider's logs and in your browser
history. Stop the server or change the token to revoke access. OAuth support,
which avoids a secret URL, is not implemented yet.
