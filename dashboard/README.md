# Codeline dashboard

Web UI for a Codeline index:

- **Map**: the files in a folder (`src/`, `tests/`, …) and the calls and imports
  between them, laid out callers above callees. Click a file to light up its
  links, or a link to list the calls behind it. Files with no link the index
  could confirm are grouped on their own.
- **Symbol view**: a symbol's callers and callees, its source, and everything
  that depends on it (impact, up to depth 3).
- **Guarded edits**: edit, rename, delete and undo, each with a receipt of the
  checks Codeline made (hash, parse, broken call sites).

The theme ("Interlocking") lives in `src/index.css` as CSS custom properties.

```bash
npm install
npm run build          # writes dist/, served by `codeline serve-web`
npm run dev            # development server; the API is served by `codeline serve-web`
```

Built with React, TypeScript, Vite and Monaco. Fonts (Overpass, Overpass Mono)
are bundled, so the page needs no network access except Monaco, which
`@monaco-editor/react` loads from a CDN.
