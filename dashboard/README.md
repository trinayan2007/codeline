# Codeline dashboard

Web UI for a Codeline index: file tree (directories, files, and each file's
heading, symbols and loose code), call graph, symbol source and details,
blast radius, and guarded edits.

```bash
npm install
npm run build          # writes dist/, served by `codeline serve-web`
npm run dev            # development server; the API is served by `codeline serve-web`
```

Built with React, TypeScript, Vite, Monaco and vis-network.
