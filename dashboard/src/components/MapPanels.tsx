import React from 'react';
import { baseName, shortName } from '../api';
import { linkCalls, type FileLink, type FileMap } from '../model';

/** Left column on the map: every file, most-linked first, then the unlinked. */
export const FileList: React.FC<{
  map: FileMap;
  selected: string | null;
  onSelect: (file: string) => void;
}> = ({ map, selected, onSelect }) => {
  const linked = [...map.placed].sort((a, b) => b.in + b.out - (a.in + a.out) || a.file.localeCompare(b.file));
  return (
    <>
      <div className="label section-label">Files · by links · ↑out ↓in</div>
      {linked.map(f => (
        <button key={f.file} className={`row${f.file === selected ? ' sel' : ''}`} onClick={() => onSelect(f.file)} title={f.file}>
          <span className="name">{baseName(f.file)}</span>
          <span className="n">↑{f.out} ↓{f.in}</span>
        </button>
      ))}
      {map.islands.length > 0 && (
        <>
          <div className="label section-label" style={{ marginTop: 6 }}>No certain links</div>
          {map.islands.map(f => (
            <button key={f.file} className={`row dim${f.file === selected ? ' sel' : ''}`} onClick={() => onSelect(f.file)} title={f.file}>
              <span className="name">{baseName(f.file)}</span>
              <span className="n">{f.symbols} sym</span>
            </button>
          ))}
        </>
      )}
    </>
  );
};

/** Right column on the map: an overview, or the selected file's links. */
export const FilePanel: React.FC<{
  map: FileMap;
  scopeLabel: string;
  selected: string | null;
  link: FileLink | null;
  onSelectFile: (file: string) => void;
  onSelectLink: (link: FileLink) => void;
  onOpenSymbol: (id: string) => void;
  onOpenFile: (file: string) => void;
}> = ({ map, scopeLabel, selected, link, onSelectFile, onSelectLink, onOpenSymbol, onOpenFile }) => {
  if (!selected) {
    const top = [...map.placed].sort((a, b) => b.in + b.out - (a.in + a.out)).slice(0, 8);
    return (
      <>
        <div className="panel-head">
          <span className="kind">Overview</span>
          <div className="title">{scopeLabel}</div>
          <div className="sub"><span>{map.files.size} files</span><span>{map.links.length} file-to-file links</span></div>
        </div>
        <div className="scroll">
          <div className="label section-label">Most linked</div>
          {top.map((f, i) => (
            <button key={f.file} className="row enter" style={{ ['--i' as any]: i }} onClick={() => onSelectFile(f.file)} title={f.file}>
              <span className="lamp white" /><span className="name">{baseName(f.file)}</span><span className="n">{f.in + f.out}</span>
            </button>
          ))}
          {map.islands.length > 0 && (
            <p className="empty-note" style={{ marginTop: 10, lineHeight: 1.5 }}>
              {map.islands.length} {map.islands.length === 1 ? 'file has' : 'files have'} no link the index could confirm. Codeline only draws a link when it is certain of the target, so calls through traits, dynamic dispatch or values may be missing.
            </p>
          )}
          <p className="empty-note" style={{ lineHeight: 1.5 }}>Click a file to light up its links. Click a line to list the calls behind it.</p>
        </div>
      </>
    );
  }

  const f = map.files.get(selected);
  const out = map.links.filter(l => l.from === selected).sort((a, b) => b.count - a.count);
  const inn = map.links.filter(l => l.to === selected).sort((a, b) => b.count - a.count);
  const sum = (ls: FileLink[]) => ls.reduce((t, l) => t + l.count, 0);
  const same = (l: FileLink) => link !== null && l.from === link.from && l.to === link.to;
  const calls = link ? linkCalls(link) : [];

  return (
    <>
      <div className="panel-head">
        <span className="kind">File</span>
        <div className="title" title={selected}>{baseName(selected)}</div>
        <div className="sub path-line"><span>{selected}</span></div>
        <div className="sub"><span>{f?.symbols ?? 0} symbols</span><span>{f?.inner ?? 0} calls inside</span></div>
      </div>
      <div className="scroll">
        <div className="label section-label">Links out · {out.length} {out.length === 1 ? 'file' : 'files'} · {sum(out)}</div>
        {out.length === 0 && <div className="empty-note">None. Nothing here calls into another file in view.</div>}
        {out.map((l, i) => (
          <button key={l.to} className={`row enter${same(l) ? ' sel' : ''}`} style={{ ['--i' as any]: i }} onClick={() => onSelectLink(l)} title={l.to}>
            <span className="lamp amber" /><span className="name">{baseName(l.to)}</span><span className="n">{l.count}</span>
          </button>
        ))}
        <div className="label section-label">Links in · {inn.length} {inn.length === 1 ? 'file' : 'files'} · {sum(inn)}</div>
        {inn.length === 0 && <div className="empty-note">None. No file in view calls into this one.</div>}
        {inn.map((l, i) => (
          <button key={l.from} className={`row enter${same(l) ? ' sel' : ''}`} style={{ ['--i' as any]: out.length + i }} onClick={() => onSelectLink(l)} title={l.from}>
            <span className="lamp blue" /><span className="name">{baseName(l.from)}</span><span className="n">{l.count}</span>
          </button>
        ))}
        {link ? (
          <>
            <div className="label section-label" style={{ color: 'var(--accent)' }}>{baseName(link.from)} → {baseName(link.to)} · {link.count}</div>
            {calls.map((c, i) => (
              <button key={c.from + c.to + c.kind} className="row call-row enter" style={{ ['--i' as any]: i }} onClick={() => onOpenSymbol(c.kind === 'Imports' ? c.to : c.from)} title={`${c.from}\n${c.kind === 'Imports' ? 'imports' : '→'} ${c.to}`}>
                {c.kind === 'Imports'
                  ? <span className="name"><span className="from">imports</span> {shortName(c.to)}</span>
                  : <span className="name"><span className="from">{shortName(c.from)}</span> → {shortName(c.to)}</span>}
                {c.count > 1 && <span className="n">×{c.count}</span>}
              </button>
            ))}
          </>
        ) : (
          (out.length > 0 || inn.length > 0) && <div className="label section-label">Pick a link to list its calls</div>
        )}
      </div>
      <div className="panel-foot">
        <button className="btn primary" onClick={() => onOpenFile(selected)}>Open symbols</button>
      </div>
    </>
  );
};
