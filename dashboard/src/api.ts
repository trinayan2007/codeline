// JSON-RPC client for `codeline serve-web` and the shapes it returns.

// Per-run access token, injected by `codeline serve-web` into index.html as
// <meta name="codeline-token">. Every /api request must send it.
const CODELINE_TOKEN: string =
  document.querySelector<HTMLMetaElement>('meta[name="codeline-token"]')?.content ?? '';

export class RpcError extends Error {}

export async function rpc<T = any>(method: string, params: Record<string, unknown> = {}): Promise<T> {
  const response = await fetch('/api', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', 'X-Codeline-Token': CODELINE_TOKEN },
    body: JSON.stringify({ jsonrpc: '2.0', id: 1, method, params }),
  });
  if (!response.ok) throw new RpcError(`The server answered HTTP ${response.status}.`);
  const json = await response.json();
  if (json.error) throw new RpcError(json.error.message || 'The server returned an error.');
  return json.result as T;
}

/** Calls a Codeline tool whose result is a JSON string, and parses it. */
export async function tool<T = any>(name: string, params: Record<string, unknown> = {}): Promise<T> {
  return JSON.parse(await rpc<string>(name, params)) as T;
}

export interface SymbolNode {
  id: string;
  name: string;
  kind: string;
  file: string;
  parent?: string | null;
  line?: number;
  signature?: string;
}

export interface Edge {
  from: string;
  to: string;
  kind: string;
}

export interface IndexState {
  files: Record<string, SymbolNode[]>;
  nodes: SymbolNode[];
  edges: Edge[];
  undo_available: boolean;
  read_only: boolean;
}

export interface NodeView {
  id: string;
  kind: string;
  file: string;
  lines: string;
  content_hash: string;
  body: string;
}

export interface Related {
  id: string;
  relation: string;
  signature: string;
}

export interface ContextView {
  id: string;
  kind: string;
  file: string;
  lines: string;
  signature: string;
  content_hash: string;
  related: Related[];
}

export interface ImpactHit {
  id: string;
  depth: number;
}

export interface CallSite {
  caller: string;
  file: string;
  line: number;
  text: string;
  receiver?: string | null;
}

export interface EditReceipt {
  ok: boolean;
  symbol: string;
  new_hash?: string | null;
  id_changed: boolean;
  new_ids: string[];
  impact: ImpactHit[];
  broken: CallSite[];
  references: CallSite[];
  warnings: string[];
}

export interface HistoryEntry {
  seq: number;
  time: number;
  label: string;
  state: string;
  files: string[];
}

/** `src/mask.rs#impl:Mask$1/method:sync` → `Mask::sync`. */
export function shortName(id: string): string {
  const path = id.split('#')[1] ?? id;
  const parts = path.split('/').map(p => p.replace(/^[a-z_]+:/, '').replace(/\$\d+$/, ''));
  const tail = parts.slice(-2);
  return tail.length === 2 ? `${tail[0]}::${tail[1]}` : tail[0];
}

export function fileOf(id: string): string {
  return id.split('#')[0];
}

export function baseName(file: string): string {
  return file.split('/').pop() ?? file;
}
