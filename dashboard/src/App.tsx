import React, { useCallback, useEffect, useMemo, useState } from 'react';
import { fileOf, rpc, tool, type ContextView, type EditReceipt, type HistoryEntry, type ImpactHit, type IndexState, type NodeView } from './api';
import { buildMap, scopesOf, type FileLink, type LinkKind } from './model';
import { MapView } from './components/MapView';
import { FileList, FilePanel } from './components/MapPanels';
import { SearchBar } from './components/SearchBar';
import { HistoryList, ImpactList, ReceiptCard, SymbolCenter, SymbolOutline, type Outcome } from './components/SymbolView';

type Stage = 'checking' | 'start' | 'indexing' | 'ready';

interface OpenSymbol {
  id: string;
  view: NodeView;
  ctx: ContextView | null;
  impact: ImpactHit[];
}

const LANGS = 'Python · JavaScript · TypeScript · TSX · Rust · Go · Java · C · HTML · CSS';
const NON_CODE = new Set(['Loose', 'Heading']);

export const App: React.FC = () => {
  const [stage, setStage] = useState<Stage>('checking');
  const [root, setRoot] = useState('');
  const [path, setPath] = useState('');
  const [openError, setOpenError] = useState('');
  const [activePath, setActivePath] = useState('');
  const [elapsed, setElapsed] = useState(0);

  const [state, setState] = useState<IndexState | null>(null);
  const [history, setHistory] = useState<HistoryEntry[]>([]);
  const [syncing, setSyncing] = useState(false);
  const [offline, setOffline] = useState(false);

  const [scopes, setScopes] = useState<Set<string>>(new Set());
  const [kinds, setKinds] = useState<Set<LinkKind>>(new Set(['calls', 'imports']));
  const [selFile, setSelFile] = useState<string | null>(null);
  const [selLink, setSelLink] = useState<FileLink | null>(null);

  const [view, setView] = useState<'map' | 'symbol'>('map');
  const [sym, setSym] = useState<OpenSymbol | null>(null);
  const [symError, setSymError] = useState('');
  const [outcome, setOutcome] = useState<Outcome | null>(null);
  const [busy, setBusy] = useState(false);
  const [drawer, setDrawer] = useState(false);

  // ── loading ────────────────────────────────────────────────────────────
  const loadState = useCallback(async (): Promise<IndexState | null> => {
    setSyncing(true);
    try {
      const s = await rpc<IndexState>('web/state');
      setState(s);
      setOffline(false);
      setScopes(prev => {
        const all = scopesOf(s).map(x => x.scope);
        const kept = new Set([...prev].filter(p => all.includes(p)));
        return kept.size ? kept : new Set(all.slice(0, 1));
      });
      tool<HistoryEntry[]>('history').then(setHistory).catch(() => setHistory([]));
      return s;
    } catch {
      setOffline(true);
      return null;
    } finally {
      setSyncing(false);
    }
  }, []);

  useEffect(() => {
    rpc<{ open: boolean; root?: string }>('web/open', {})
      .then(async r => {
        setRoot(r.root ?? '');
        setPath(p => p || r.root || '');
        if (r.open) {
          setActivePath(r.root ?? '');
          if (await loadState()) setStage('ready');
          else setStage('start');
        } else setStage('start');
      })
      .catch(() => { setOffline(true); setStage('start'); });
  }, [loadState]);

  const openRepo = async (p: string) => {
    if (!p.trim()) return;
    setOpenError('');
    setStage('indexing');
    setActivePath(p.trim());
    try {
      const r = await rpc<{ path: string }>('web/open', { path: p.trim() });
      setActivePath(r.path);
      setSelFile(null); setSelLink(null); setSym(null); setView('map'); setOutcome(null); setScopes(new Set());
      if (await loadState()) setStage('ready');
      else { setOpenError('The repository opened, but its index could not be loaded. Check the terminal running codeline serve-web.'); setStage('start'); }
    } catch (e: any) {
      setOpenError(e.message || 'Could not open that folder.');
      setStage('start');
    }
  };

  useEffect(() => {
    if (stage !== 'indexing') return;
    const t0 = performance.now();
    setElapsed(0);
    const t = setInterval(() => setElapsed((performance.now() - t0) / 1000), 100);
    return () => clearInterval(t);
  }, [stage]);

  // ── the map ────────────────────────────────────────────────────────────
  const allScopes = useMemo(() => (state ? scopesOf(state) : []), [state]);
  const map = useMemo(() => (state ? buildMap(state, scopes, kinds) : null), [state, scopes, kinds]);

  useEffect(() => {
    if (map && selFile && !map.files.has(selFile)) { setSelFile(null); setSelLink(null); }
    if (map && selLink && !map.links.some(l => l.from === selLink.from && l.to === selLink.to)) setSelLink(null);
  }, [map, selFile, selLink]);

  const selectFile = (f: string | null) => { setSelFile(f); setSelLink(null); setDrawer(false); };
  const selectLink = (l: FileLink) => {
    if (l.from !== selFile && l.to !== selFile) setSelFile(l.from);
    setSelLink(l);
  };
  const toggle = <T,>(set: Set<T>, v: T, keepOne = true) => {
    const next = new Set(set);
    if (next.has(v)) { if (!keepOne || next.size > 1) next.delete(v); } else next.add(v);
    return next;
  };

  // ── symbols ────────────────────────────────────────────────────────────
  const openSymbol = useCallback(async (id: string, keepOutcome = false) => {
    setView('symbol');
    setDrawer(false);
    setSymError('');
    if (!keepOutcome) setOutcome(null);
    try {
      const [view, ctx, impact] = await Promise.all([
        tool<NodeView>('read', { symbol: id }),
        tool<ContextView>('context', { symbol: id }).catch(() => null),
        tool<ImpactHit[]>('impact', { symbol: id, depth: 3 }).catch(() => []),
      ]);
      setSym({ id: view.id, view, ctx, impact });
    } catch (e: any) {
      setSymError(e.message || 'Could not read that symbol.');
    }
  }, []);

  const openFile = (file: string) => {
    if (!state) return;
    const syms = (state.files[file] ?? []).filter(s => !NON_CODE.has(s.kind));
    if (!syms.length) return;
    const degree = new Map<string, number>();
    for (const e of state.edges) {
      if (e.kind === 'Contains') continue;
      degree.set(e.from, (degree.get(e.from) ?? 0) + 1);
      degree.set(e.to, (degree.get(e.to) ?? 0) + 1);
    }
    const best = [...syms].sort((a, b) => (degree.get(b.id) ?? 0) - (degree.get(a.id) ?? 0))[0];
    openSymbol(best.id);
  };

  const backToMap = () => {
    if (sym) { setSelFile(fileOf(sym.id)); setSelLink(null); }
    setView('map');
  };

  // ── writes ─────────────────────────────────────────────────────────────
  const commit = async (code: string) => {
    if (!sym) return false;
    setBusy(true);
    const readHash = sym.view.content_hash;
    try {
      const r = await tool<EditReceipt>('replace_body', { symbol: sym.id, new_code: code, expected_hash: readHash });
      setOutcome({ kind: 'committed', action: 'replace_body', symbol: sym.id, readHash, receipt: r });
      await loadState();
      await openSymbol(r.id_changed && r.new_ids[0] ? r.new_ids[0] : r.symbol || sym.id, true);
      return r.ok;
    } catch (e: any) {
      setOutcome({ kind: 'rejected', action: 'replace_body', symbol: sym.id, message: e.message ?? String(e) });
      return false;
    } finally { setBusy(false); }
  };

  const rename = async (name: string) => {
    if (!sym) return false;
    setBusy(true);
    try {
      const r = await tool<{ ok: boolean; new_id?: string | null; rewritten_sites: number; files_changed: string[]; remaining_total: number; warnings: string[] }>('rename', { symbol: sym.id, new_name: name });
      if (!r.ok) {
        setOutcome({ kind: 'rejected', action: 'rename', symbol: sym.id, message: r.warnings.join('\n') || 'The rename was refused.' });
        return false;
      }
      setOutcome({ kind: 'renamed', symbol: sym.id, to: name, sites: r.rewritten_sites, files: r.files_changed, remaining: r.remaining_total, warnings: r.warnings });
      await loadState();
      if (r.new_id) await openSymbol(r.new_id, true);
      return true;
    } catch (e: any) {
      setOutcome({ kind: 'rejected', action: 'rename', symbol: sym.id, message: e.message ?? String(e) });
      return false;
    } finally { setBusy(false); }
  };

  const remove = async () => {
    if (!sym) return false;
    setBusy(true);
    try {
      const r = await tool<EditReceipt>('delete_symbol', { symbol: sym.id, expected_hash: sym.view.content_hash });
      if (!r.ok) {
        setOutcome({ kind: 'rejected', action: 'delete_symbol', symbol: sym.id, message: r.warnings.join('\n') || 'The delete was refused.' });
        return false;
      }
      setOutcome({ kind: 'deleted', symbol: sym.id, file: sym.view.file });
      await loadState();
      setSelFile(sym.view.file); setSelLink(null); setSym(null); setView('map');
      return true;
    } catch (e: any) {
      setOutcome({ kind: 'rejected', action: 'delete_symbol', symbol: sym.id, message: e.message ?? String(e) });
      return false;
    } finally { setBusy(false); }
  };

  const undo = async () => {
    setBusy(true);
    try {
      const r = await tool<{ restored_files: string[] }>('undo');
      setOutcome({ kind: 'undone', files: r.restored_files });
      await loadState();
      if (sym && view === 'symbol') {
        try { await openSymbol(sym.id, true); } catch { setView('map'); }
      }
    } catch (e: any) {
      setOutcome({ kind: 'rejected', action: 'undo', symbol: sym?.id ?? '', message: e.message ?? String(e) });
    } finally { setBusy(false); }
  };

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const t = e.target as HTMLElement;
      if (e.key !== 'Escape' || t instanceof HTMLInputElement || t.closest('.monaco-editor')) return;
      if (drawer) setDrawer(false);
      else if (view === 'map') { setSelFile(null); setSelLink(null); }
    };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, [drawer, view]);

  // ── screens ────────────────────────────────────────────────────────────
  const readOnly = state?.read_only ?? true;
  const undoReady = !!state?.undo_available && !readOnly;

  const topbar = (ready: boolean) => (
    <header className="topbar">
      {ready && <button className="btn small drawer-toggle" onClick={() => setDrawer(d => !d)} aria-expanded={drawer}>☰ Files</button>}
      <span className="brand">CODELINE</span>
      {ready && <span className="path" title={activePath}>{activePath}</span>}
      {ready && <button className="link" onClick={() => { setPath(activePath || root); setStage('start'); }}>Change</button>}
      <div className="status">
        {!ready && <span className="item"><span className={`lamp${offline ? ' red' : ''}`} />{offline ? 'Server not reachable' : stage === 'indexing' ? 'Indexing' : 'No repository open'}</span>}
        {ready && <>
          <span className="item">
            <span className={`lamp ${offline ? 'red' : syncing ? 'amber blink' : 'green'}`} />
            {offline ? 'Offline' : syncing ? 'Syncing' : 'Synced'}
          </span>
          {state && <span className="item count num">{state.nodes.length.toLocaleString()} symbols · {state.edges.length.toLocaleString()} edges</span>}
          <span className="item mode"><span className={`lamp ${readOnly ? 'white' : 'amber'}`} />{readOnly ? 'Read-only' : 'Writable'}</span>
          {undoReady && <button className="btn small" onClick={undo} disabled={busy}>Undo</button>}
          <button className="btn small" onClick={() => loadState()} disabled={syncing}>Rescan</button>
        </>}
      </div>
    </header>
  );

  if (stage === 'checking') return <div className="app">{topbar(false)}<div /></div>;

  if (stage === 'start') {
    return (
      <div className="app">
        {topbar(false)}
        <main className="splash">
          <form className="splash-inner" onSubmit={e => { e.preventDefault(); openRepo(path); }}>
            <div>
              <div className="label">Open a repository</div>
              <h1>See what connects to what.</h1>
              <p>Codeline indexes the folder and draws how its files and symbols link up. Only the folder you started <span className="mono" style={{ color: 'var(--t-hi)' }}>codeline serve-web</span> with, or a folder inside it, can be opened.</p>
            </div>
            <div style={{ display: 'flex', gap: 8 }}>
              <label className="field" style={{ flex: 1, padding: '11px 12px', fontSize: 14 }}>
                <input id="repo-path" value={path} onChange={e => { setPath(e.target.value); setOpenError(''); }} placeholder={root || '/path/to/repo'} spellCheck={false} autoFocus aria-label="Repository path" />
              </label>
              <button className="btn primary" style={{ padding: '0 18px' }} disabled={!path.trim()}>Open</button>
            </div>
            {openError && <div className="error"><span className="lamp red" style={{ marginTop: 5 }} /><span>{openError}</span></div>}
            {offline && <div className="error"><span className="lamp red" style={{ marginTop: 5 }} /><span>The Codeline server is not answering. Check that <span className="mono">codeline serve-web</span> is still running, then reload this page.</span></div>}
            <div className="langs">{LANGS}</div>
          </form>
        </main>
      </div>
    );
  }

  if (stage === 'indexing') {
    return (
      <div className="app">
        {topbar(false)}
        <main className="splash">
          <div className="splash-inner" role="status" aria-live="polite">
            <div>
              <div className="label">Building the index</div>
              <h1 className="mono" style={{ fontSize: 22, overflowWrap: 'anywhere' }}>{activePath}</h1>
            </div>
            <div className="progress-track"><i /></div>
            <div style={{ display: 'flex', gap: 40, font: '12px var(--font-mono)', color: 'var(--t-mid)' }}>
              <div><div className="label" style={{ marginBottom: 6 }}>Elapsed</div><div className="num" style={{ font: '600 22px var(--font-display)', color: 'var(--t-hi)' }}>{elapsed.toFixed(1)} s</div></div>
            </div>
            <p>Parsing files and resolving links. A first index of a large repository can take a while; later opens reuse the saved index and only re-read files that changed.</p>
          </div>
        </main>
      </div>
    );
  }

  if (!state || !map) return <div className="app">{topbar(true)}<div /></div>;

  const scopeLabel = [...scopes].map(s => (s === '.' ? 'root' : s + '/')).join(' + ');
  const fileList = [...map.files.keys()];
  const symFile = sym ? fileOf(sym.id) : null;

  return (
    <div className="app">
      {topbar(true)}
      <div className="body">
        <aside className={`left${drawer ? ' open' : ''}`} aria-label="Files">
          {view === 'symbol' && <div style={{ padding: '12px 12px 0' }}><button className="btn small" onClick={backToMap}>← Map</button></div>}
          <SearchBar files={fileList} onSelectFile={f => { setView('map'); selectFile(f); }} onSelectSymbol={id => openSymbol(id)} />
          <div className="scroll">
            {view === 'map'
              ? <FileList map={map} selected={selFile} onSelect={selectFile} />
              : symFile && <SymbolOutline file={symFile} symbols={state.files[symFile] ?? []} active={sym?.id ?? null} onOpen={id => openSymbol(id)} />}
          </div>
        </aside>

        <section className="center">
          {view === 'map' ? (
            <>
              <div className="map-head">
                <h2>{scopeLabel}</h2>
                <div className="meta"><span><b className="num">{map.files.size}</b> files</span><span><b className="num">{map.links.length}</b> links</span></div>
                <div className="controls">
                  <button className={`btn small${kinds.has('calls') ? ' on' : ''}`} aria-pressed={kinds.has('calls')} onClick={() => setKinds(k => toggle(k, 'calls'))}>Calls</button>
                  <button className={`btn small${kinds.has('imports') ? ' on' : ''}`} aria-pressed={kinds.has('imports')} onClick={() => setKinds(k => toggle(k, 'imports'))}>Imports</button>
                  {allScopes.length > 1 && allScopes.slice(0, 5).map(s => (
                    <button key={s.scope} className={`btn small${scopes.has(s.scope) ? ' on' : ''}`} aria-pressed={scopes.has(s.scope)} onClick={() => setScopes(x => toggle(x, s.scope))} title={`${s.symbols} symbols`}>
                      {s.scope === '.' ? 'root' : s.scope + '/'}
                    </button>
                  ))}
                </div>
              </div>
              <div className="map-canvas">
                {map.files.size === 0
                  ? <div className="map-empty">No code files in {scopeLabel}. Pick another folder above.</div>
                  : <MapView map={map} selected={selFile} link={selLink} onSelectFile={selectFile} onSelectLink={selectLink} />}
              </div>
              <div className="map-legend">
                  {selFile ? <><span style={{ color: 'var(--accent)' }}>━ links out of {selFile.split('/').pop()}</span><span style={{ color: 'var(--info)' }}>━ links into it</span><span>━ other links</span></>
                           : <span>Click a file to light up its links · click a line to list its calls · Esc clears</span>}
              </div>
            </>
          ) : symError ? (
            <div className="map-empty"><span className="lamp red" /> {symError} <button className="btn small" onClick={backToMap} style={{ marginLeft: 8 }}>Back to map</button></div>
          ) : sym ? (
            <SymbolCenter view={sym.view} ctx={sym.ctx} readOnly={readOnly} busy={busy} onOpen={id => openSymbol(id)} onCommit={commit} onRename={rename} onDelete={remove} />
          ) : (
            <div className="map-empty">Loading…</div>
          )}
        </section>

        <aside className="right" aria-label="Details">
          {outcome && (
            <ReceiptCard outcome={outcome} undoReady={undoReady} onOpen={id => openSymbol(id)}
                         onReload={() => sym && openSymbol(sym.id)} />
          )}
          {view === 'map' ? (
            <FilePanel map={map} scopeLabel={scopeLabel} selected={selFile} link={selLink}
                       onSelectFile={selectFile} onSelectLink={selectLink} onOpenSymbol={id => openSymbol(id)} onOpenFile={openFile} />
          ) : (
            <div className="scroll">
              {sym && <ImpactList key={sym.id} hits={sym.impact} onOpen={id => openSymbol(id)} />}
              <HistoryList entries={history} />
            </div>
          )}
        </aside>
      </div>
    </div>
  );
};

export default App;
