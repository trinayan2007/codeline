import React, { useState } from 'react';

interface RichSymbol {
  id: string;
  name: string;
  kind: string;
  parent?: string | null;
  line?: number;
}

interface FileTreeProps {
  files: Record<string, RichSymbol[]>;
  activeSymbol: string | null;
  onSelectSymbol: (symbolId: string) => void;
}

// Build a parent -> children map for one file's flat symbol list, so
// class/impl containers can render their methods nested underneath
// instead of as one flat list (what the index actually models via
// CONTAINS edges).
function buildTree(symbols: RichSymbol[]) {
  const byParent: Record<string, RichSymbol[]> = {};
  for (const sym of symbols) {
    const key = sym.parent || '__root__';
    (byParent[key] ||= []).push(sym);
  }
  for (const key of Object.keys(byParent)) {
    byParent[key].sort((a, b) => (a.line ?? 0) - (b.line ?? 0));
  }
  return byParent;
}

const SymbolNode: React.FC<{
  sym: RichSymbol;
  byParent: Record<string, RichSymbol[]>;
  depth: number;
  activeSymbol: string | null;
  onSelectSymbol: (symbolId: string) => void;
}> = ({ sym, byParent, depth, activeSymbol, onSelectSymbol }) => {
  const children = byParent[sym.id] || [];
  const [expanded, setExpanded] = useState(true);
  const isActive = activeSymbol === sym.id;
  const hasChildren = children.length > 0;

  return (
    <div>
      <div
        className={`hud-tree-row ${isActive ? 'active' : ''}`}
        onClick={(e) => {
          e.stopPropagation();
          onSelectSymbol(sym.id);
        }}
        style={{ display: 'flex', alignItems: 'center', gap: '8px', cursor: 'pointer', paddingLeft: `${depth * 16}px` }}
      >
        {hasChildren ? (
          <span
            onClick={(e) => { e.stopPropagation(); setExpanded(v => !v); }}
            style={{ color: 'var(--quantum-gold)', fontSize: '0.6rem', letterSpacing: '1px', width: '14px', cursor: 'pointer' }}
          >
            {expanded ? '[-]' : '[+]'}
          </span>
        ) : (
          <span style={{ width: 14 }} />
        )}
        <span style={{
          fontSize: '0.55rem',
          color: isActive ? 'var(--quantum-gold)' : 'var(--quantum-dim)',
          letterSpacing: '2px',
          textTransform: 'uppercase',
          width: '34px',
          flexShrink: 0
        }}>
          {sym.kind.substring(0, 3)}
        </span>
        <span style={{
          fontFamily: 'var(--font-mono)',
          fontSize: '0.7rem',
          color: isActive ? 'var(--quantum-white)' : 'var(--text-secondary)',
          overflow: 'hidden',
          textOverflow: 'ellipsis',
          whiteSpace: 'nowrap'
        }}>
          {sym.name}
        </span>
        {hasChildren && (
          <span style={{ fontSize: '0.55rem', color: 'var(--quantum-dim)', marginLeft: 'auto', flexShrink: 0 }}>
            [ {children.length} ]
          </span>
        )}
      </div>

      {hasChildren && expanded && (
        <div>
          {children.map(child => (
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
      )}
    </div>
  );
};

export const FileTree: React.FC<FileTreeProps> = ({ files, activeSymbol, onSelectSymbol }) => {
  const [expandedFiles, setExpandedFiles] = useState<Record<string, boolean>>({});

  const toggleExpand = (file: string) => {
    setExpandedFiles(prev => ({
      ...prev,
      [file]: !prev[file]
    }));
  };

  const fileList = Object.keys(files).sort();

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: '4px' }}>
      {fileList.length === 0 ? (
        <div style={{ color: 'var(--text-muted)', fontSize: '0.75rem', fontFamily: 'var(--font-mono)', textAlign: 'center', padding: '20px', letterSpacing: '4px' }}>
          NO DATA FOUND
        </div>
      ) : (
        fileList.map((file) => {
          const symbols = files[file] || [];
          const isExpanded = expandedFiles[file] || false;
          const byParent = buildTree(symbols);
          const roots = (byParent['__root__'] || []).slice().sort((a, b) => (a.line ?? 0) - (b.line ?? 0));

          return (
            <div key={file} style={{ borderBottom: '1px solid var(--quantum-faint)', paddingBottom: '6px', marginBottom: '2px' }}>
              <div
                className="hud-tree-row"
                onClick={() => toggleExpand(file)}
                style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', fontWeight: 300, cursor: 'pointer' }}
              >
                <div style={{ display: 'flex', alignItems: 'center', gap: '8px' }}>
                  {symbols.length > 0 ? (
                    <span style={{ color: 'var(--quantum-gold)', fontSize: '0.65rem', letterSpacing: '2px', width: '20px' }}>
                      {isExpanded ? '[-]' : '[+]'}
                    </span>
                  ) : (
                    <span style={{ width: 20 }} />
                  )}
                  <span style={{ wordBreak: 'break-all', fontSize: '0.75rem', letterSpacing: '1px' }}>{file}</span>
                </div>
                {symbols.length > 0 && (
                  <span style={{ fontSize: '0.6rem', color: 'var(--quantum-dim)', letterSpacing: '2px', fontFamily: 'var(--font-mono)' }}>
                    [ {symbols.length} ]
                  </span>
                )}
              </div>

              {isExpanded && roots.length > 0 && (
                <div className="hud-tree-node" style={{ paddingLeft: '20px', marginTop: '6px', display: 'flex', flexDirection: 'column', gap: '4px' }}>
                  {roots.map((sym) => (
                    <SymbolNode
                      key={sym.id}
                      sym={sym}
                      byParent={byParent}
                      depth={0}
                      activeSymbol={activeSymbol}
                      onSelectSymbol={onSelectSymbol}
                    />
                  ))}
                </div>
              )}
            </div>
          );
        })
      )}
    </div>
  );
};
export default FileTree;
