import React, { useEffect, useMemo, useRef } from 'react';
import { BOX_H, BOX_W, ISLAND_COL, type FileLink, type FileMap, type PlacedFile } from '../model';
import { baseName } from '../api';

interface Props {
  map: FileMap;
  selected: string | null;
  link: FileLink | null;
  onSelectFile: (file: string | null) => void;
  onSelectLink: (link: FileLink) => void;
}

const AMBER = '#f2a93b', BLUE = '#8cc4e4', DIM = '#3d444a', IDLE = '#4d555b';

type Route = { link: FileLink; d: string; len: number; x2: number; y2: number; mx: number; my: number };

/** Orthogonal routes: out of the bottom of the caller, into the top of the
 *  callee (reversed for links that go up a row), ports spread along each edge. */
function routes(map: FileMap): Route[] {
  const at = new Map(map.placed.map(p => [p.file, p]));
  const ports = new Map<string, FileLink[]>();
  const add = (key: string, l: FileLink) => (ports.get(key) ?? ports.set(key, []).get(key)!).push(l);
  const dir = (l: FileLink) => Math.sign(at.get(l.to)!.y - at.get(l.from)!.y);
  for (const l of map.links) {
    if (!at.has(l.from) || !at.has(l.to)) continue;
    const d = dir(l);
    add(`${l.from}|${d >= 0 ? 'b' : 't'}|o`, l);
    add(`${l.to}|${d > 0 ? 't' : d < 0 ? 'b' : 's'}|i`, l);
  }
  for (const [key, ls] of ports) {
    const other = key.endsWith('|o') ? (l: FileLink) => at.get(l.to)!.x : (l: FileLink) => at.get(l.from)!.x;
    ls.sort((a, b) => other(a) - other(b));
  }
  const portX = (p: PlacedFile, key: string, l: FileLink) => {
    const ls = ports.get(key)!;
    const k = ls.indexOf(l), span = BOX_W - 28;
    return p.x - span / 2 + ((k + 0.5) * span) / ls.length;
  };

  return map.links.filter(l => at.has(l.from) && at.has(l.to)).map((l, i) => {
    const a = at.get(l.from)!, b = at.get(l.to)!, d = dir(l);
    if (d === 0) {
      const right = b.x > a.x, y = a.y + ((i % 3) - 1) * 7;
      const x1 = a.x + (right ? BOX_W / 2 : -BOX_W / 2), x2 = b.x + (right ? -BOX_W / 2 : BOX_W / 2);
      return { link: l, d: `M${x1} ${y} H${x2}`, len: Math.abs(x2 - x1), x2, y2: y, mx: (x1 + x2) / 2, my: y };
    }
    const x1 = portX(a, `${l.from}|${d > 0 ? 'b' : 't'}|o`, l);
    const x2 = portX(b, `${l.to}|${d > 0 ? 't' : 'b'}|i`, l);
    const y1 = a.y + (d * BOX_H) / 2, y2 = b.y - (d * BOX_H) / 2;
    const mid = y1 + d * (12 + (i % 6) * 5);
    return { link: l, d: `M${x1} ${y1} V${mid} H${x2} V${y2}`, len: Math.abs(y2 - y1) + Math.abs(x2 - x1), x2, y2, mx: (x1 + x2) / 2, my: mid };
  });
}

export const MapView: React.FC<Props> = ({ map, selected, link, onSelectFile, onSelectLink }) => {
  const rs = useMemo(() => routes(map), [map]);
  const svg = useRef<SVGSVGElement>(null);
  useEffect(() => {
    if (!selected) return;
    const el = svg.current?.querySelector(`[data-file="${CSS.escape(selected)}"]`);
    el?.scrollIntoView({ block: 'nearest', inline: 'nearest', behavior: 'smooth' });
  }, [selected]);
  const dupes = useMemo(() => {
    const seen = new Map<string, number>();
    for (const f of map.files.keys()) seen.set(baseName(f), (seen.get(baseName(f)) ?? 0) + 1);
    return seen;
  }, [map]);

  const role = (l: FileLink) => (selected === null ? 'idle' : l.from === selected ? 'out' : l.to === selected ? 'in' : 'other');
  const isLink = (l: FileLink) => link !== null && l.from === link.from && l.to === link.to;
  const lit = rs.filter(r => role(r.link) === 'out' || role(r.link) === 'in');
  const unlit = rs.filter(r => !lit.includes(r));
  const neighbours = new Set(lit.flatMap(r => [r.link.from, r.link.to]));
  const width = Math.max(map.width, 320), height = map.height + 8;
  const islandX = map.width - ISLAND_COL + 24;

  const stroke = (r: Route) => {
    const k = role(r.link);
    const w = 1.4 + Math.log2(r.link.count + 1) * 0.5 + (isLink(r.link) ? 1.8 : 0);
    if (k === 'out') return { color: AMBER, w };
    if (k === 'in') return { color: BLUE, w };
    return { color: k === 'idle' ? IDLE : DIM, w: k === 'idle' ? 1.2 + Math.log2(r.link.count + 1) * 0.35 : 1.1 };
  };

  const label = (p: { file: string; symbols: number }) => {
    const name = baseName(p.file);
    const second = (dupes.get(name) ?? 0) > 1 ? p.file.split('/').slice(-2, -1)[0] + '/' : `${p.symbols} symbols`;
    return { name: name.length > 17 ? name.slice(0, 16) + '…' : name, second };
  };

  const station = (p: PlacedFile) => {
    const sel = p.file === selected, nb = neighbours.has(p.file) && !sel;
    const { name, second } = label(p);
    const select = () => onSelectFile(sel ? null : p.file);
    return (
      <g key={p.file} data-file={p.file} className="station" tabIndex={0} role="button" aria-pressed={sel}
         aria-label={`${p.file}, ${p.symbols} symbols, ${p.out} links out, ${p.in} links in`}
         onClick={select} onKeyDown={e => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); select(); } }}>
        <title>{p.file}</title>
        <rect className="box" x={p.x - BOX_W / 2} y={p.y - BOX_H / 2} width={BOX_W} height={BOX_H} rx={2}
              fill={sel ? '#2a2116' : '#1a1d20'} stroke={sel ? AMBER : nb ? '#6b7378' : '#2f353a'} strokeWidth={sel ? 2 : 1} />
        <text x={p.x - BOX_W / 2 + 9} y={p.y - 3} fontSize={11.5} fill={sel || nb || selected === null ? '#e7e5dd' : '#a5a9a9'} style={{ fontFamily: 'var(--font-mono)' }}>{name}</text>
        <text x={p.x - BOX_W / 2 + 9} y={p.y + 12} fontSize={9.5} fill="#7d8386" style={{ fontFamily: 'var(--font-mono)' }}>{second}</text>
      </g>
    );
  };

  return (
    <svg ref={svg} viewBox={`0 0 ${width} ${height}`} style={{ width: '100%', maxWidth: width, minWidth: Math.min(width, Math.max(320, width * 0.6)), height: 'auto' }} role="img" aria-label="Connection map of files">
      <rect x={0} y={0} width={width} height={height} fill="transparent" onClick={() => onSelectFile(null)} />
      <g>
        {unlit.map((r, i) => {
          const s = stroke(r);
          return <path key={i} d={r.d} fill="none" stroke={s.color} strokeWidth={s.w} />;
        })}
      </g>
      <g key={`${selected}|${link?.from}|${link?.to}`}>
        {lit.map((r, i) => {
          const s = stroke(r);
          return (
            <g key={i}>
              <path className="trk" style={{ ['--i' as any]: i, ['--len' as any]: r.len + 10 }} d={r.d} fill="none" stroke={s.color} strokeWidth={s.w} />
              {role(r.link) === 'out' && <circle cx={r.x2} cy={r.y2 + (r.y2 > r.my ? -5 : 5)} r={3.2} fill={AMBER} />}
            </g>
          );
        })}
      </g>
      {/* wide invisible hit areas, so a link is easy to click */}
      <g>
        {rs.map((r, i) => (
          <path key={i} className="link-hit" d={r.d} fill="none" stroke="transparent" strokeWidth={9}
                onClick={e => { e.stopPropagation(); onSelectLink(r.link); }}>
            <title>{`${r.link.from} → ${r.link.to} · ${r.link.count}`}</title>
          </path>
        ))}
      </g>
      {rs.filter(r => isLink(r.link)).map(r => (
        <g key="label" pointerEvents="none">
          <rect x={r.mx - 30} y={r.my - 10} width={60} height={20} rx={2} fill="#111315" stroke={AMBER} />
          <text x={r.mx} y={r.my + 4} textAnchor="middle" fontSize={10.5} fill={AMBER} style={{ fontFamily: 'var(--font-mono)' }}>{r.link.count} links</text>
        </g>
      ))}
      {map.placed.map(station)}

      {map.islands.length > 0 && (
        <g>
          <rect x={islandX - 10} y={10} width={BOX_W + 20} height={map.islands.length * 46 + 38} fill="none" stroke={DIM} strokeDasharray="4 4" />
          <text x={islandX} y={30} fontSize={9.5} fill="#7d8386" letterSpacing={1.2} fontWeight={600} style={{ fontFamily: 'var(--font-ui)' }}>NO CERTAIN LINKS</text>
          {map.islands.map((f, i) => {
            const y = 42 + i * 46, sel = f.file === selected, { name } = label(f);
            const select = () => onSelectFile(sel ? null : f.file);
            return (
              <g key={f.file} data-file={f.file} className="station" tabIndex={0} role="button" aria-pressed={sel} aria-label={`${f.file}, no certain links`}
                 onClick={select} onKeyDown={e => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); select(); } }}>
                <title>{f.file}</title>
                <rect className="box" x={islandX} y={y} width={BOX_W} height={36} rx={2} fill={sel ? '#2a2116' : '#111315'} stroke={sel ? AMBER : '#2f353a'} strokeWidth={sel ? 2 : 1} />
                <text x={islandX + 9} y={y + 15} fontSize={11} fill="#a5a9a9" style={{ fontFamily: 'var(--font-mono)' }}>{name}</text>
                <text x={islandX + 9} y={y + 28} fontSize={9} fill="#7d8386" style={{ fontFamily: 'var(--font-mono)' }}>{f.symbols} symbols</text>
              </g>
            );
          })}
        </g>
      )}
    </svg>
  );
};
