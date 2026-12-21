import React, { useEffect, useMemo, useState } from 'react';
import Editor, { type BeforeMount } from '@monaco-editor/react';
import { baseName, fileOf, shortName, type ContextView, type EditReceipt, type HistoryEntry, type ImpactHit, type NodeView, type SymbolNode } from '../api';

const KIND_TAG: Record<string, string> = {
  Function: 'FN', Method: 'FN', Class: 'CLS', Struct: 'STR', Enum: 'ENM', Trait: 'TRT', Interface: 'IFC',
  Impl: 'IMP', Module: 'MOD', Constant: 'CON', Variable: 'VAR', Type: 'TYP', Loose: 'TXT', Heading: 'HDR', Rule: 'CSS',
};
const tag = (kind: string) => KIND_TAG[kind] ?? kind.slice(0, 3).toUpperCase();

/* ── left: the open file's symbols ─────────────────────────────────────── */
export const SymbolOutline: React.FC<{
  file: string;
  symbols: SymbolNode[];
  active: string | null;
  onOpen: (id: string) => void;
}> = ({ file, symbols, active, onOpen }) => {
  const rows = useMemo(() => {
    const ids = new Set(symbols.map(s => s.id));
    const kids = new Map<string | null, SymbolNode[]>();
    for (const s of symbols) {
      const p = s.parent && ids.has(s.parent) ? s.parent : null;
      (kids.get(p) ?? kids.set(p, []).get(p)!).push(s);
    }
    const out: { s: SymbolNode; depth: number }[] = [];
    const walk = (p: string | null, depth: number) => {
      for (const s of (kids.get(p) ?? []).sort((a, b) => (a.line ?? 0) - (b.line ?? 0))) {
        out.push({ s, depth });
        walk(s.id, depth + 1);
      }
    };
    walk(null, 0);
    return out;
  }, [symbols]);

  return (
    <>
      <div className="label section-label" title={file}>{file}</div>
      {rows.length === 0 && <div className="empty-note">No symbols in this file.</div>}
      {rows.map(({ s, depth }) => (
        <button key={s.id} ref={s.id === active ? el => el?.scrollIntoView({ block: 'nearest' }) : undefined} className={`row${s.id === active ? ' sel' : ''}${s.kind === 'Loose' || s.kind === 'Heading' ? ' dim' : ''}`}
                style={{ paddingLeft: 14 + depth * 14 }} onClick={() => onOpen(s.id)} title={s.signature || s.name}>
          <span className="k">{tag(s.kind)}</span><span className="name">{s.name}</span>
          {s.line !== undefined && <span className="n">{s.line + 1}</span>}
        </button>
      ))}
    </>
  );
};

/* ── centre: route diagram, then the code ──────────────────────────────── */
const ROW = 26;

const RouteDiagram: React.FC<{ ctx: ContextView; onOpen: (id: string) => void }> = ({ ctx, onOpen }) => {
  const callers = ctx.related.filter(r => r.relation === 'called_by');
  const callees = ctx.related.filter(r => r.relation === 'calls');
  const shownIn = callers.slice(0, 9), shownOut = callees.slice(0, 7);
  const rowsN = Math.max(shownIn.length + (callers.length > 9 ? 1 : 0), shownOut.length + (callees.length > 7 ? 1 : 0), 2);
  const H = rowsN * ROW + 44, W = 660, cy = (rowsN * ROW) / 2 + 14;
  const name = shortName(ctx.id);
  const yIn = (i: number) => 20 + i * ROW + ((rowsN - shownIn.length - (callers.length > 9 ? 1 : 0)) * ROW) / 2;
  const yOut = (i: number) => 20 + i * ROW + ((rowsN - shownOut.length - (callees.length > 7 ? 1 : 0)) * ROW) / 2;
  const mono = { fontFamily: 'var(--font-mono)' };
  const clip = (s: string, n: number) => (s.length > n ? s.slice(0, n - 1) + '…' : s);

  return (
    <svg width={W} height={H} viewBox={`0 0 ${W} ${H}`} role="img" aria-label={`${name}: ${callers.length} callers, calls ${callees.length}`}>
      {callers.length === 0 && <text x={204} y={cy + 4} textAnchor="end" fontSize={12} fill="#7d8386" style={mono}>no callers found</text>}
      {shownIn.map((r, i) => {
        const y = yIn(i);
        return (
          <g key={r.id} className="station" onClick={() => onOpen(r.id)}>
            <title>{r.id}</title>
            <text x={204} y={y + 4} textAnchor="end" fontSize={12} fill="#a5a9a9" style={mono}>{clip(shortName(r.id), 26)}</text>
            <path className="trk" style={{ ['--i' as any]: i, ['--len' as any]: 120 + Math.abs(y - cy) }} d={`M212 ${y} H244 V${cy} H270`} fill="none" stroke="#f2a93b" strokeWidth={2} />
            <circle cx={218} cy={y} r={3.5} fill="#f2a93b" />
          </g>
        );
      })}
      {callers.length > 9 && <text x={204} y={yIn(9) + 4} textAnchor="end" fontSize={12} fill="#7d8386" style={mono}>+{callers.length - 9} more callers</text>}
      <rect x={270} y={cy - 26} width={150} height={52} rx={2} fill="#22262a" stroke="#f2a93b" strokeWidth={2} />
      <text x={345} y={cy - 3} textAnchor="middle" fontSize={14} fontWeight={600} fill="#e7e5dd" style={{ fontFamily: 'var(--font-display)' }}>{clip(name, 18)}</text>
      <text x={345} y={cy + 14} textAnchor="middle" fontSize={10} fill="#a5a9a9" style={mono}>{baseName(ctx.file)} · L{ctx.lines.split('-')[0]}</text>
      {callees.length === 0 && <text x={470} y={cy + 4} fontSize={12} fill="#7d8386" style={mono}>calls nothing in the index</text>}
      {shownOut.map((r, i) => {
        const y = yOut(i);
        return (
          <g key={r.id} className="station" onClick={() => onOpen(r.id)}>
            <title>{r.id}</title>
            <path d={`M420 ${cy} H440 V${y} H462`} fill="none" stroke="#4d555b" strokeWidth={2} />
            <circle cx={458} cy={y} r={3.5} fill="#e7e5dd" />
            <text x={470} y={y + 4} fontSize={12} fill="#e7e5dd" style={mono}>{clip(shortName(r.id), 24)}</text>
          </g>
        );
      })}
      {callees.length > 7 && <text x={470} y={yOut(7) + 4} fontSize={12} fill="#7d8386" style={mono}>+{callees.length - 7} more</text>}
      <text x={16} y={H - 10} fontSize={10} letterSpacing={1.2} fill="#7d8386" style={{ fontFamily: 'var(--font-ui)' }}>CALLED BY {callers.length}</text>
      <text x={W - 16} y={H - 10} textAnchor="end" fontSize={10} letterSpacing={1.2} fill="#7d8386" style={{ fontFamily: 'var(--font-ui)' }}>CALLS {callees.length}</text>
    </svg>
  );
};

const language = (file: string) => {
  const ext = file.split('.').pop()?.toLowerCase();
  return ({ py: 'python', pyi: 'python', js: 'javascript', jsx: 'javascript', mjs: 'javascript', ts: 'typescript', tsx: 'typescript', mts: 'typescript', rs: 'rust', go: 'go', java: 'java', c: 'c', h: 'c', html: 'html', htm: 'html', css: 'css' } as Record<string, string>)[ext ?? ''] ?? 'plaintext';
};

const defineTheme: BeforeMount = monaco => {
  monaco.editor.defineTheme('interlocking', {
    base: 'vs-dark', inherit: true,
    rules: [
      { token: 'comment', foreground: '7d8386' },
      { token: 'keyword', foreground: 'd9a2e0' },
      { token: 'string', foreground: 'b5d49b' },
      { token: 'number', foreground: 'e9c27a' },
      { token: 'type', foreground: 'e9c27a' },
    ],
    colors: {
      'editor.background': '#191c1f',
      'editor.foreground': '#e7e5dd',
      'editorLineNumber.foreground': '#5d6468',
      'editorLineNumber.activeForeground': '#f2a93b',
      'editor.lineHighlightBackground': '#22262a',
      'editor.selectionBackground': '#5a4220',
      'editorCursor.foreground': '#f2a93b',
      'editorIndentGuide.background1': '#2f353a',
    },
  });
};

type Mode = 'read' | 'edit' | 'rename' | 'delete';

export const SymbolCenter: React.FC<{
  view: NodeView;
  ctx: ContextView | null;
  readOnly: boolean;
  busy: boolean;
  onOpen: (id: string) => void;
  onCommit: (code: string) => Promise<boolean>;
  onRename: (name: string) => Promise<boolean>;
  onDelete: () => Promise<boolean>;
}> = ({ view, ctx, readOnly, busy, onOpen, onCommit, onRename, onDelete }) => {
  const [mode, setMode] = useState<Mode>('read');
  const [code, setCode] = useState(view.body);
  const [newName, setNewName] = useState('');
  const name = shortName(view.id);

  useEffect(() => { setMode('read'); setCode(view.body); }, [view.id, view.content_hash, view.body]);

  const dirty = code !== view.body;
  const lineFrom = view.lines.split('-')[0];

  return (
    <>
      <div className="sym-head">
        <div style={{ minWidth: 0 }}>
          <span className="kind">{view.kind}{mode === 'edit' ? ' · editing' : ''}</span>
          <h2>{name}</h2>
        </div>
        <div className="meta"><span>{view.file}</span><span>L<b>{view.lines.replace('-', '–')}</b></span><span>hash <b>{view.content_hash.slice(0, 8)}</b></span></div>
        {!readOnly && mode === 'read' && (
          <div className="actions">
            <button className="btn" onClick={() => setMode('edit')}>Edit</button>
            <button className="btn" onClick={() => { setNewName(name.split('::').pop() ?? ''); setMode('rename'); }}>Rename</button>
            <button className="btn danger" onClick={() => setMode('delete')}>Delete</button>
          </div>
        )}
      </div>
      {ctx && mode === 'read' && <div className="route"><RouteDiagram ctx={ctx} onOpen={onOpen} /></div>}

      {mode === 'edit' && (
        <div className="editbar">
          <span className={`lamp ${dirty ? 'amber' : 'white'}`} />
          <span className="grow">{dirty ? 'Changed' : 'No changes yet'} · read at hash <b style={{ color: 'var(--t-hi)', fontWeight: 400 }}>{view.content_hash.slice(0, 8)}</b></span>
          <button className="btn" onClick={() => { setCode(view.body); setMode('read'); }} disabled={busy}>Cancel</button>
          <button className="btn primary" disabled={!dirty || busy} onClick={async () => { if (await onCommit(code)) setMode('read'); }}>{busy ? 'Checking…' : 'Commit'}</button>
        </div>
      )}
      {mode === 'rename' && (
        <form className="editbar" onSubmit={async e => { e.preventDefault(); if (newName.trim() && (await onRename(newName.trim()))) setMode('read'); }}>
          <label htmlFor="rename-input">Rename {name} to</label>
          <input id="rename-input" value={newName} onChange={e => setNewName(e.target.value)} autoFocus spellCheck={false} />
          <span className="grow">Every reference the index knows is rewritten in one transaction.</span>
          <button type="button" className="btn" onClick={() => setMode('read')} disabled={busy}>Cancel</button>
          <button type="submit" className="btn primary" disabled={!newName.trim() || busy}>{busy ? 'Renaming…' : 'Rename'}</button>
        </form>
      )}
      {mode === 'delete' && (
        <div className="editbar">
          <span className="lamp red" />
          <span className="grow">Delete {name}? This removes lines {view.lines.replace('-', '–')} from {view.file}. Undo restores it.</span>
          <button className="btn" onClick={() => setMode('read')} disabled={busy}>Cancel</button>
          <button className="btn primary" style={{ background: 'var(--neg)', borderColor: 'var(--neg)' }} disabled={busy} onClick={async () => { if (await onDelete()) setMode('read'); }}>{busy ? 'Deleting…' : 'Delete'}</button>
        </div>
      )}

      <div className="code">
        <Editor
          height="100%"
          language={language(view.file)}
          theme="interlocking"
          beforeMount={defineTheme}
          value={code}
          onChange={v => setCode(v ?? '')}
          options={{
            readOnly: mode !== 'edit',
            minimap: { enabled: false },
            fontSize: 13,
            lineHeight: 22,
            fontFamily: "'Overpass Mono', ui-monospace, monospace",
            lineNumbers: n => String(n + Number(lineFrom) - 1),
            scrollBeyondLastLine: false,
            automaticLayout: true,
            padding: { top: 10, bottom: 10 },
            renderLineHighlight: mode === 'edit' ? 'line' : 'none',
            domReadOnly: mode !== 'edit',
          }}
        />
      </div>
    </>
  );
};

/* ── right: receipt, impact, history ───────────────────────────────────── */
export type Outcome =
  | { kind: 'committed'; action: string; symbol: string; readHash: string; receipt: EditReceipt }
  | { kind: 'renamed'; symbol: string; to: string; sites: number; files: string[]; remaining: number; warnings: string[] }
  | { kind: 'deleted'; symbol: string; file: string }
  | { kind: 'undone'; files: string[] }
  | { kind: 'rejected'; action: string; symbol: string; message: string };

const Check: React.FC<{ lamp: string; title: string; detail?: string }> = ({ lamp, title, detail }) => (
  <div className="check enter"><span className={`lamp ${lamp}`} /><div><b>{title}</b>{detail && <span>{detail}</span>}</div></div>
);

export const ReceiptCard: React.FC<{ outcome: Outcome; undoReady: boolean; onReload: () => void; onOpen: (id: string) => void }> = ({ outcome, undoReady, onReload, onOpen }) => {
  if (outcome.kind === 'rejected') {
    const stale = /stale hash/i.test(outcome.message);
    return (
      <div className="receipt bad">
        <div className="panel-head" style={{ borderBottom: 0 }}>
          <div className="label">Edit receipt · {outcome.action}</div>
          <div className="title" style={{ color: 'var(--neg)' }}>Rejected</div>
          <div className="sub"><span>nothing was written</span></div>
        </div>
        <Check lamp="red" title={stale ? `${baseName(fileOf(outcome.symbol))} changed on disk` : 'Codeline refused the change'}
               detail={stale ? 'The symbol changed after you read it, from you, your editor or git. Writing now would overwrite that change.' : outcome.message.split('\n')[0]} />
        {stale && <div className="panel-foot" style={{ borderTop: 0 }}><button className="btn primary" onClick={onReload}>Reload symbol</button></div>}
      </div>
    );
  }
  if (outcome.kind === 'committed') {
    const r = outcome.receipt;
    return (
      <div className={`receipt ${r.broken.length ? 'bad' : 'good'}`}>
        <div className="panel-head" style={{ borderBottom: 0 }}>
          <div className="label">Edit receipt · {outcome.action}</div>
          <div className="title" style={{ color: r.ok ? 'var(--pos)' : 'var(--neg)' }}>{r.ok ? 'Committed' : 'Not committed'}</div>
        </div>
        <Check lamp="green" title="Hash matched" detail={`${outcome.readHash.slice(0, 8)}, unchanged since read`} />
        <Check lamp="green" title="Result parses" />
        <Check lamp="green" title="Written atomically" detail={r.new_hash ? `new hash ${r.new_hash.slice(0, 8)}` : undefined} />
        {r.broken.length === 0
          ? <Check lamp="green" title="No call sites broken" detail={r.impact.length ? `${r.impact.length} dependents checked where the language allows` : undefined} />
          : <Check lamp="red" title={`${r.broken.length} call ${r.broken.length === 1 ? 'site' : 'sites'} no longer match`} />}
        {r.broken.map(b => (
          <button key={`${b.file}:${b.line}`} className="row" onClick={() => onOpen(b.caller)} title={b.text}>
            <span className="lamp red" /><span className="name">{shortName(b.caller)} L{b.line}</span><span className="n">{baseName(b.file)}</span>
          </button>
        ))}
        {r.references.length > 0 && <Check lamp="amber" title={`${r.references.length} uses as a value`} detail="Calls through these are not checked." />}
        {r.id_changed && <Check lamp="amber" title="The name changed" detail={r.new_ids.map(shortName).join(', ') || 'old id is gone'} />}
        {r.warnings.map(w => <Check key={w} lamp="amber" title="Warning" detail={w} />)}
        {undoReady && <Check lamp="white" title="Undo ready" detail={`restores ${outcome.readHash.slice(0, 8)}`} />}
      </div>
    );
  }
  const title = outcome.kind === 'renamed' ? 'Renamed' : outcome.kind === 'deleted' ? 'Deleted' : 'Undone';
  return (
    <div className="receipt good">
      <div className="panel-head" style={{ borderBottom: 0 }}>
        <div className="label">Receipt</div>
        <div className="title" style={{ color: 'var(--pos)' }}>{title}</div>
      </div>
      {outcome.kind === 'renamed' && <>
        <Check lamp="green" title={`${shortName(outcome.symbol)} → ${outcome.to}`} detail={`${outcome.sites} sites in ${outcome.files.length} ${outcome.files.length === 1 ? 'file' : 'files'}`} />
        {outcome.remaining > 0 && <Check lamp="amber" title={`${outcome.remaining} mentions left`} detail="Strings, comments or unrelated code with the old name." />}
        {outcome.warnings.map(w => <Check key={w} lamp="amber" title="Warning" detail={w} />)}
      </>}
      {outcome.kind === 'deleted' && <Check lamp="green" title={`${shortName(outcome.symbol)} removed`} detail={outcome.file} />}
      {outcome.kind === 'undone' && <Check lamp="green" title="Files restored" detail={outcome.files.join(', ')} />}
      {undoReady && outcome.kind !== 'undone' && <Check lamp="white" title="Undo ready" />}
    </div>
  );
};

export const ImpactList: React.FC<{ hits: ImpactHit[]; onOpen: (id: string) => void }> = ({ hits, onOpen }) => {
  const [all, setAll] = useState(false);
  const byDepth = [1, 2, 3].map(d => hits.filter(h => h.depth === d));
  const shown = all ? hits : hits.slice(0, 30);
  const lampOf = (d: number) => (d === 1 ? 'amber' : d === 2 ? 'amber-deep' : '');
  return (
    <>
      <div className="panel-head">
        <div className="impact-big num">{hits.length}<small>depend on this</small></div>
        {hits.length > 0 && (
          <>
            <div className="depth-bar">
              {byDepth.map((h, i) => h.length > 0 && <i key={i} style={{ flex: h.length, background: ['var(--accent)', 'var(--accent-deep)', 'var(--line-2)'][i] }} />)}
            </div>
            <div className="depth-legend">{byDepth.map((h, i) => h.length > 0 && <span key={i}>depth {i + 1} · {h.length}</span>)}</div>
          </>
        )}
      </div>
      {hits.length === 0 && <div className="empty-note" style={{ paddingTop: 10 }}>Nothing in the index calls this, directly or through others.</div>}
      {[1, 2, 3].map(d => {
        const rows = shown.filter(h => h.depth === d);
        if (!rows.length) return null;
        return (
          <div key={d}>
            <div className="label section-label">{d === 1 ? 'Depth 1 · direct callers' : `Depth ${d}`}</div>
            {rows.map((h, i) => (
              <button key={h.id} className="row enter" style={{ ['--i' as any]: Math.min(i, 20) }} onClick={() => onOpen(h.id)} title={h.id}>
                <span className={`lamp ${lampOf(d)}`} /><span className="name">{shortName(h.id)}</span><span className="n">{baseName(fileOf(h.id))}</span>
              </button>
            ))}
          </div>
        );
      })}
      {!all && hits.length > 30 && <button className="row dim" onClick={() => setAll(true)}>Show all {hits.length}</button>}
    </>
  );
};

export const HistoryList: React.FC<{ entries: HistoryEntry[] }> = ({ entries }) => (
  <div className="history">
    <div className="label section-label">History</div>
    {entries.length === 0 && <div className="empty-note">No edits yet in this repository.</div>}
    {entries.slice(0, 6).map(h => (
      <div key={h.seq} className="row" title={h.files.join(', ')}>
        <span className={`lamp ${h.state === 'committed' || h.state === 'done' ? 'green' : 'white'}`} />
        <span className="name">{h.label}</span>
        <span className="n">{new Date(h.time * 1000).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })}</span>
      </div>
    ))}
  </div>
);
