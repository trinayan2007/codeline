import React, { useState } from 'react';

interface RichSymbol {
  id: string;
  name: string;
  kind: string;
}

interface FileTreeProps {
  files: Record<string, RichSymbol[]>;
  activeSymbol: string | null;
  onSelectSymbol: (symbolId: string) => void;
}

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
              
              {isExpanded && symbols.length > 0 && (
                <div className="hud-tree-node" style={{ paddingLeft: '28px', marginTop: '6px', display: 'flex', flexDirection: 'column', gap: '4px' }}>
                  {symbols.map((sym) => {
                    const isActive = activeSymbol === sym.id;
                    return (
                      <div
                        key={sym.id}
                        className={`hud-tree-row ${isActive ? 'active' : ''}`}
                        onClick={(e) => {
                          e.stopPropagation();
                          onSelectSymbol(sym.id);
                        }}
                        style={{ display: 'flex', alignItems: 'center', gap: '10px', cursor: 'pointer' }}
                      >
                        <span style={{ 
                          fontSize: '0.55rem', 
                          color: isActive ? 'var(--quantum-gold)' : 'var(--quantum-dim)', 
                          letterSpacing: '2px',
                          textTransform: 'uppercase'
                        }}>
                          {sym.kind.substring(0, 3)}
                        </span>
                        <span style={{ 
                          fontFamily: 'var(--font-mono)', 
                          fontSize: '0.7rem',
                          color: isActive ? 'var(--quantum-white)' : 'var(--text-secondary)'
                        }}>
                          {sym.name}
                        </span>
                      </div>
                    );
                  })}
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
