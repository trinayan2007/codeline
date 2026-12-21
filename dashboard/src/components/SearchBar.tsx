import React, { useEffect, useRef, useState } from 'react';
import { baseName, rpc, shortName } from '../api';

interface SearchHit {
  id: string;
  kind: string;
  signature: string;
  file: string;
  line: number;
}

/** Finds files (by name, locally) and symbols (through the index). Press / to focus. */
export const SearchBar: React.FC<{
  files: string[];
  onSelectFile: (file: string) => void;
  onSelectSymbol: (id: string) => void;
}> = ({ files, onSelectFile, onSelectSymbol }) => {
  const [query, setQuery] = useState('');
  const [hits, setHits] = useState<SearchHit[]>([]);
  const [open, setOpen] = useState(false);
  const [active, setActive] = useState(0);
  const box = useRef<HTMLDivElement>(null);
  const input = useRef<HTMLInputElement>(null);

  useEffect(() => {
    const outside = (e: MouseEvent) => { if (box.current && !box.current.contains(e.target as Node)) setOpen(false); };
    const slash = (e: KeyboardEvent) => {
      const t = e.target as HTMLElement;
      if (e.key === '/' && !(t instanceof HTMLInputElement) && !(t instanceof HTMLTextAreaElement) && !t.isContentEditable) {
        e.preventDefault();
        input.current?.focus();
      }
    };
    document.addEventListener('mousedown', outside);
    document.addEventListener('keydown', slash);
    return () => { document.removeEventListener('mousedown', outside); document.removeEventListener('keydown', slash); };
  }, []);

  useEffect(() => {
    const q = query.trim();
    if (!q) { setHits([]); return; }
    const t = setTimeout(async () => {
      try { setHits(JSON.parse(await rpc<string>('search', { query: q, limit: 10 }))); }
      catch { setHits([]); }
    }, 180);
    return () => clearTimeout(t);
  }, [query]);

  const q = query.trim().toLowerCase();
  const fileHits = q ? files.filter(f => baseName(f).toLowerCase().includes(q)).slice(0, 4) : [];
  const items = [
    ...fileHits.map(f => ({ key: 'f:' + f, label: baseName(f), sub: f, tag: 'FILE', go: () => onSelectFile(f) })),
    ...hits.filter(h => !['File', 'Dir', 'Heading', 'Loose'].includes(h.kind)).map(h => ({ key: h.id, label: shortName(h.id), sub: `${h.file}:${h.line}`, tag: h.kind.slice(0, 3).toUpperCase(), go: () => onSelectSymbol(h.id) })),
  ];
  const choose = (i: number) => { items[i]?.go(); setOpen(false); setQuery(''); input.current?.blur(); };

  return (
    <div ref={box} style={{ position: 'relative', margin: 12 }}>
      <label className="field">
        <span aria-hidden style={{ color: 'var(--t-lo)' }}>⌕</span>
        <input ref={input} value={query} placeholder="file or symbol" spellCheck={false} aria-label="Find a file or symbol"
               onChange={e => { setQuery(e.target.value); setOpen(true); setActive(0); }}
               onFocus={() => setOpen(true)}
               onKeyDown={e => {
                 if (e.key === 'ArrowDown') { e.preventDefault(); setActive(a => Math.min(a + 1, items.length - 1)); }
                 else if (e.key === 'ArrowUp') { e.preventDefault(); setActive(a => Math.max(a - 1, 0)); }
                 else if (e.key === 'Enter') choose(active);
                 else if (e.key === 'Escape') { setOpen(false); input.current?.blur(); }
               }} />
        <kbd>/</kbd>
      </label>
      {open && items.length > 0 && (
        <div role="listbox" style={{ position: 'absolute', zIndex: 30, top: 'calc(100% + 4px)', left: 0, right: 0, background: 'var(--bg-1)', border: '1px solid var(--line-2)', borderRadius: 'var(--r-s)', maxHeight: 340, overflowY: 'auto', boxShadow: '0 8px 24px rgba(0,0,0,.5)' }}>
          {items.map((it, i) => (
            <button key={it.key} role="option" aria-selected={i === active} className={`row${i === active ? ' sel' : ''}`}
                    style={{ flexDirection: 'column', alignItems: 'flex-start', gap: 3, padding: '7px 12px' }}
                    onMouseEnter={() => setActive(i)} onMouseDown={e => { e.preventDefault(); choose(i); }}>
              <span style={{ display: 'flex', width: '100%', gap: 8 }}><span className="name" style={{ color: 'var(--t-hi)' }}>{it.label}</span><span className="n">{it.tag}</span></span>
              <span className="name" style={{ fontSize: 11, color: 'var(--t-lo)', width: '100%' }}>{it.sub}</span>
            </button>
          ))}
        </div>
      )}
    </div>
  );
};
