// Turns the symbol-level index into the file-level connection map:
// which files link to which (calls and imports), and where to draw them.

import type { Edge, IndexState, SymbolNode } from './api';

export type LinkKind = 'calls' | 'imports';

export interface FileLink {
  from: string;
  to: string;
  count: number;
  /** The symbol-level edges behind this link. */
  edges: Edge[];
}

export interface MapFile {
  file: string;
  symbols: number;
  /** Calls between symbols inside this file. */
  inner: number;
  out: number;
  in: number;
}

export interface PlacedFile extends MapFile {
  x: number;
  y: number;
}

export interface FileMap {
  files: Map<string, MapFile>;
  links: FileLink[];
  placed: PlacedFile[];
  islands: MapFile[];
  width: number;
  height: number;
}

/** Symbol kinds that are structure, not code. */
const NON_CODE = new Set(['Loose', 'Heading', 'Dir', 'File', 'Rule']);
const CALL_KINDS = new Set(['Calls', 'Extends', 'Implements', 'Overrides']);

export const BOX_W = 140;
export const BOX_H = 40;
const GAP_X = 28;
const ROW_H = 92;
const MAX_PER_ROW = 6;
export const ISLAND_COL = BOX_W + 40;

/** Top-level folder of a path (`.` for files at the root). */
export function scopeOf(file: string): string {
  const i = file.indexOf('/');
  return i < 0 ? '.' : file.slice(0, i);
}

export function scopesOf(state: IndexState): { scope: string; symbols: number }[] {
  const counts = new Map<string, number>();
  for (const n of state.nodes) {
    if (NON_CODE.has(n.kind)) continue;
    counts.set(scopeOf(n.file), (counts.get(scopeOf(n.file)) ?? 0) + 1);
  }
  return [...counts].map(([scope, symbols]) => ({ scope, symbols })).sort((a, b) => b.symbols - a.symbols);
}

export function buildMap(state: IndexState, scopes: Set<string>, kinds: Set<LinkKind>): FileMap {
  const fileOfNode = new Map<string, string>();
  for (const n of state.nodes) fileOfNode.set(n.id, n.file);

  const files = new Map<string, MapFile>();
  for (const [file, syms] of Object.entries(state.files)) {
    if (!scopes.has(scopeOf(file))) continue;
    const code = syms.filter((s: SymbolNode) => !NON_CODE.has(s.kind)).length;
    if (code === 0) continue;
    files.set(file, { file, symbols: code, inner: 0, out: 0, in: 0 });
  }

  const byPair = new Map<string, FileLink>();
  for (const e of state.edges) {
    const isCall = CALL_KINDS.has(e.kind);
    const isImport = e.kind === 'Imports';
    if (!((isCall && kinds.has('calls')) || (isImport && kinds.has('imports')))) continue;
    const a = fileOfNode.get(e.from), b = fileOfNode.get(e.to);
    if (!a || !b || !files.has(a) || !files.has(b)) continue;
    if (a === b) {
      if (isCall) files.get(a)!.inner++;
      continue;
    }
    const key = `${a}\u0000${b}`;
    let link = byPair.get(key);
    if (!link) byPair.set(key, (link = { from: a, to: b, count: 0, edges: [] }));
    link.count++;
    link.edges.push(e);
  }
  const links = [...byPair.values()];
  for (const l of links) {
    files.get(l.from)!.out += l.count;
    files.get(l.to)!.in += l.count;
  }

  const linked = [...files.values()].filter(f => f.out + f.in > 0);
  const islands = [...files.values()].filter(f => f.out + f.in === 0).sort((a, b) => b.symbols - a.symbols);
  const { placed, width, height } = layout(linked, links);
  return { files, links, placed, islands, width: width + (islands.length ? ISLAND_COL : 0), height: Math.max(height, islands.length * 46 + 60) };
}

/**
 * Layered layout: callers above callees. Cycles are broken by ignoring the
 * edges a depth-first walk finds going back up. Each layer is ordered by the
 * average position of its neighbours to keep lines short, and layers wider
 * than MAX_PER_ROW wrap onto extra rows.
 */
function layout(files: MapFile[], links: FileLink[]): { placed: PlacedFile[]; width: number; height: number } {
  if (files.length === 0) return { placed: [], width: 0, height: 0 };
  const names = files.map(f => f.file).sort();
  const out = new Map<string, string[]>(names.map(n => [n, []]));
  const inn = new Map<string, string[]>(names.map(n => [n, []]));
  for (const l of [...links].sort((a, b) => b.count - a.count)) {
    out.get(l.from)!.push(l.to);
    inn.get(l.to)!.push(l.from);
  }

  // Break cycles.
  const state = new Map<string, number>();
  const dag = new Map<string, string[]>(names.map(n => [n, []]));
  const visit = (n: string) => {
    state.set(n, 1);
    for (const m of out.get(n)!) {
      const s = state.get(m) ?? 0;
      if (s === 1) continue;
      dag.get(n)!.push(m);
      if (s === 0) visit(m);
    }
    state.set(n, 2);
  };
  const roots = [...names].sort((a, b) => inn.get(a)!.length - inn.get(b)!.length || out.get(b)!.length - out.get(a)!.length);
  for (const n of roots) if (!state.get(n)) visit(n);

  // Longest path from the top, in topological order.
  const layer = new Map<string, number>(names.map(n => [n, 0]));
  const indeg = new Map<string, number>(names.map(n => [n, 0]));
  for (const kids of dag.values()) for (const k of kids) indeg.set(k, indeg.get(k)! + 1);
  const queue = names.filter(n => indeg.get(n) === 0);
  while (queue.length) {
    const n = queue.shift()!;
    for (const k of dag.get(n)!) {
      layer.set(k, Math.max(layer.get(k)!, layer.get(n)! + 1));
      indeg.set(k, indeg.get(k)! - 1);
      if (indeg.get(k) === 0) queue.push(k);
    }
  }

  const layers: string[][] = [];
  for (const n of names) (layers[layer.get(n)!] ??= []).push(n);

  // Order within layers by neighbour barycentre, a few sweeps down and up.
  const pos = new Map<string, number>();
  layers.forEach(l => l.forEach((n, i) => pos.set(n, i)));
  const bary = (n: string, nb: string[]) => (nb.length ? nb.reduce((t, m) => t + pos.get(m)!, 0) / nb.length : pos.get(n)!);
  for (let sweep = 0; sweep < 4; sweep++) {
    const seq = sweep % 2 === 0 ? layers : [...layers].reverse();
    for (const l of seq) {
      l.sort((a, b) => {
        const na = sweep % 2 === 0 ? inn.get(a)! : out.get(a)!;
        const nb = sweep % 2 === 0 ? inn.get(b)! : out.get(b)!;
        return bary(a, na) - bary(b, nb);
      });
      l.forEach((n, i) => pos.set(n, i));
    }
  }

  // Wrap wide layers and assign coordinates.
  const rows: string[][] = [];
  for (const l of layers) for (let i = 0; i < l.length; i += MAX_PER_ROW) rows.push(l.slice(i, i + MAX_PER_ROW));
  const widest = Math.max(...rows.map(r => r.length));
  const width = widest * (BOX_W + GAP_X) - GAP_X + 32;
  const byName = new Map(files.map(f => [f.file, f]));
  const placed: PlacedFile[] = [];
  rows.forEach((row, r) => {
    const rowW = row.length * (BOX_W + GAP_X) - GAP_X;
    const x0 = (width - rowW) / 2 + BOX_W / 2;
    row.forEach((n, i) => placed.push({ ...byName.get(n)!, x: x0 + i * (BOX_W + GAP_X), y: 36 + r * ROW_H }));
  });
  return { placed, width, height: 36 + rows.length * ROW_H };
}

/** Symbol-level calls behind a link, grouped as `from → to ×n`. */
export function linkCalls(link: FileLink): { from: string; to: string; kind: string; count: number }[] {
  const grouped = new Map<string, { from: string; to: string; kind: string; count: number }>();
  for (const e of link.edges) {
    const key = `${e.from}\u0000${e.to}\u0000${e.kind}`;
    const g = grouped.get(key);
    if (g) g.count++;
    else grouped.set(key, { from: e.from, to: e.to, kind: e.kind, count: 1 });
  }
  return [...grouped.values()].sort((a, b) => b.count - a.count || a.from.localeCompare(b.from));
}
