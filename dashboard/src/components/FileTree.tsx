import React, { useState } from 'react';
// Indent with margin: .hud-tree-row forces `padding: 6px 0 !important`.

interface RichSymbol {
  id: string;
  name: string;
  kind: string;
  parent?: string | null;
  line?: number;
  signature?: string;
}

interface SkeletonNode {
  id: string;
  name: string;
  kind: string;
  lang: string;
  signature: string;
  parent?: string | null;
}

interface FileTreeProps {
  files: Record<string, RichSymbol[]>;
  skeleton: SkeletonNode[];
  activeSymbol: string | null;
  onSelectSymbol: (symbolId: string) => void;
}

// The tree mirrors the index's skeleton: directories contain directories and
// files; a parsed file contains its heading, symbols and loose regions in file
// order (every line of the file belongs to one of them); symbols nest their
// members. Files no grammar parses are leaves you can open directly.

function groupByParent<T extends { parent?: string | null }>(items: T[]) {
  const byParent: Record<string, T[]> = {};
  for (const item of items) {
    (byParent[item.parent || '__root__'] ||= []).push(item);
  }
  return byParent;
}

const ROW_STYLE: React.CSSProperties = { display: 'flex', alignItems: 'center', gap: '8px', cursor: 'pointer' };

const Toggle: React.FC<{ open: boolean; onClick: (e: React.MouseEvent) => void }> = ({ open, onClick }) => (
  <span
    onClick={onClick}
    style={{ color: 'var(--quantum-gold)', fontSize: '0.6rem', letterSpacing: '1px', width: '14px', flexShrink: 0, cursor: 'pointer' }}
  >
    {open ? '[-]' : '[+]'}
  </span>
);

const Spacer = () => <span style={{ width: 14, flexShrink: 0 }} />;

const KindTag: React.FC<{ kind: string; active: boolean }> = ({ kind, active }) => (
  <span style={{
    fontSize: '0.55rem',
    color: active ? 'var(--quantum-gold)' : 'var(--quantum-dim)',
    letterSpacing: '2px',
    textTransform: 'uppercase',
    width: '34px',
    flexShrink: 0
  }}>
    {kind === 'Heading' ? 'hdr' : kind === 'Loose' ? 'lse' : kind.substring(0, 3)}
  </span>
);

// Heading and loose regions have no name of their own; label them by what
// they hold (their first line) so the tree reads like the file.
function labelFor(sym: RichSymbol) {
  if (sym.kind === 'Heading' || sym.kind === 'Loose') {
    return sym.signature || sym.name;
  }
  return sym.name;
}

const SymbolNode: React.FC<{
  sym: RichSymbol;
  byParent: Record<string, RichSymbol[]>;
  depth: number;
  activeSymbol: string | null;
  onSelectSymbol: (symbolId: string) => void;
}> = ({ sym, byParent, depth, activeSymbol, onSelectSymbol }) => {
  const children = (byParent[sym.id] || []).slice().sort((a, b) => (a.line ?? 0) - (b.line ?? 0));
  const [expanded, setExpanded] = useState(true);
  const isActive = activeSymbol === sym.id;
  const isRegion = sym.kind === 'Heading' || sym.kind === 'Loose';

  return (
    <div>
      <div
        className={`hud-tree-row ${isActive ? 'active' : ''}`}
        onClick={(e) => { e.stopPropagation(); onSelectSymbol(sym.id); }}
        title={sym.id}
        style={{ ...ROW_STYLE, marginLeft: `${depth * 16}px` }}
      >
        {children.length > 0
          ? <Toggle open={expanded} onClick={(e) => { e.stopPropagation(); setExpanded(v => !v); }} />
          : <Spacer />}
        <KindTag kind={sym.kind} active={isActive} />
        <span style={{
          fontFamily: 'var(--font-mono)',
          fontSize: '0.7rem',
          fontStyle: isRegion ? 'italic' : 'normal',
          color: isActive ? 'var(--quantum-white)' : isRegion ? 'var(--text-muted)' : 'var(--text-secondary)',
          overflow: 'hidden',
          textOverflow: 'ellipsis',
          whiteSpace: 'nowrap'
        }}>
          {labelFor(sym)}
        </span>
      </div>
      {children.length > 0 && expanded && children.map(child => (
        <SymbolNode
          key={child.id}
          sym={child}
          byParent={byParent}
          depth={depth + 1}
          activeSymbol={activeSymbol}
          onSelectSymbol={onSelectSymbol}
        />
      ))}
    </div>
  );
};

const FileNode: React.FC<{
  node: SkeletonNode;
  symbols: RichSymbol[];
  depth: number;
  activeSymbol: string | null;
  onSelectSymbol: (symbolId: string) => void;
}> = ({ node, symbols, depth, activeSymbol, onSelectSymbol }) => {
  const [expanded, setExpanded] = useState(false);
  const byParent = groupByParent(symbols);
  const roots = (byParent['__root__'] || []).slice().sort((a, b) => (a.line ?? 0) - (b.line ?? 0));
  const isLeaf = roots.length === 0;
  const isActive = activeSymbol === node.id;

  return (
    <div>
      <div
        className={`hud-tree-row ${isActive ? 'active' : ''}`}
        title={node.signature}
        onClick={() => (isLeaf ? onSelectSymbol(node.id) : setExpanded(v => !v))}
        style={{ ...ROW_STYLE, marginLeft: `${depth * 16}px`, justifyContent: 'space-between' }}
      >
        <span style={{ display: 'flex', alignItems: 'center', gap: '8px', minWidth: 0 }}>
          {isLeaf ? <Spacer /> : <Toggle open={expanded} onClick={(e) => { e.stopPropagation(); setExpanded(v => !v); }} />}
          <span style={{
            fontSize: '0.75rem',
            letterSpacing: '1px',
            color: isLeaf ? 'var(--text-muted)' : 'var(--text-primary)',
            overflow: 'hidden',
            textOverflow: 'ellipsis',
            whiteSpace: 'nowrap'
          }}>
            {node.name}
          </span>
        </span>
        <span style={{ fontSize: '0.55rem', color: 'var(--quantum-dim)', letterSpacing: '2px', fontFamily: 'var(--font-mono)', flexShrink: 0 }}>
          {isLeaf ? node.lang : `[ ${symbols.length} ]`}
        </span>
      </div>
      {!isLeaf && expanded && (
        <div className="hud-tree-node" style={{ marginTop: '4px', display: 'flex', flexDirection: 'column', gap: '2px' }}>
          {roots.map(sym => (
            <SymbolNode
              key={sym.id}
              sym={sym}
              byParent={byParent}
              depth={depth + 1}
              activeSymbol={activeSymbol}
              onSelectSymbol={onSelectSymbol}
            />
          ))}
        </div>
      )}
    </div>
  );
};

const DirNode: React.FC<{
  node: SkeletonNode;
  tree: Record<string, SkeletonNode[]>;
  files: Record<string, RichSymbol[]>;
  depth: number;
  activeSymbol: string | null;
  onSelectSymbol: (symbolId: string) => void;
}> = ({ node, tree, files, depth, activeSymbol, onSelectSymbol }) => {
  const [expanded, setExpanded] = useState(depth === 0);
  const children = tree[node.id] || [];

  return (
    <div>
      <div
        className="hud-tree-row"
        title={node.signature}
        onClick={() => setExpanded(v => !v)}
        style={{ ...ROW_STYLE, marginLeft: `${depth * 16}px` }}
      >
        <Toggle open={expanded} onClick={(e) => { e.stopPropagation(); setExpanded(v => !v); }} />
        <span style={{ fontSize: '0.75rem', letterSpacing: '1px', color: 'var(--quantum-gold)' }}>{node.name}/</span>
      </div>
      {expanded && (
        <SkeletonList
          items={children}
          tree={tree}
          files={files}
          depth={depth + 1}
          activeSymbol={activeSymbol}
          onSelectSymbol={onSelectSymbol}
        />
      )}
    </div>
  );
};

const SkeletonList: React.FC<{
  items: SkeletonNode[];
  tree: Record<string, SkeletonNode[]>;
  files: Record<string, RichSymbol[]>;
  depth: number;
  activeSymbol: string | null;
  onSelectSymbol: (symbolId: string) => void;
}> = ({ items, tree, files, depth, activeSymbol, onSelectSymbol }) => {
  const sorted = items.slice().sort((a, b) =>
    a.kind === b.kind ? a.name.localeCompare(b.name) : a.kind === 'Dir' ? -1 : 1
  );
  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: '2px' }}>
      {sorted.map(item =>
        item.kind === 'Dir' ? (
          <DirNode key={item.id} node={item} tree={tree} files={files} depth={depth} activeSymbol={activeSymbol} onSelectSymbol={onSelectSymbol} />
        ) : (
          <FileNode key={item.id} node={item} symbols={files[item.id] || []} depth={depth} activeSymbol={activeSymbol} onSelectSymbol={onSelectSymbol} />
        )
      )}
    </div>
  );
};

export const FileTree: React.FC<FileTreeProps> = ({ files, skeleton, activeSymbol, onSelectSymbol }) => {
  const tree = groupByParent(skeleton);
  const roots = tree['__root__'] || [];

  if (roots.length === 0) {
    return (
      <div style={{ color: 'var(--text-muted)', fontSize: '0.75rem', fontFamily: 'var(--font-mono)', textAlign: 'center', padding: '20px', letterSpacing: '4px' }}>
        NO DATA FOUND
      </div>
    );
  }
  return (
    <SkeletonList items={roots} tree={tree} files={files} depth={0} activeSymbol={activeSymbol} onSelectSymbol={onSelectSymbol} />
  );
};
export default FileTree;
