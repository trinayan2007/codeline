import React, { useState, useEffect } from 'react';
import Editor from '@monaco-editor/react';
import { Save, Trash2, Edit, Hash } from 'lucide-react';

interface NodeView {
  id: string;
  kind: string;
  file: string;
  lines: string;
  content_hash: string;
  body: string;
}

interface CodeEditorProps {
  nodeView: NodeView | null;
  onSave: (symbolId: string, newCode: string, expectedHash: string) => Promise<boolean>;
  onRename: (symbolId: string, newName: string) => Promise<boolean>;
  onDelete: (symbolId: string, expectedHash: string) => Promise<boolean>;
}

export const CodeEditor: React.FC<CodeEditorProps> = ({ nodeView, onSave, onRename, onDelete }) => {
  const [code, setCode] = useState('');
  const [isSaving, setIsSaving] = useState(false);
  const [isDirty, setIsDirty] = useState(false);

  useEffect(() => {
    if (nodeView) {
      setCode(nodeView.body);
      setIsDirty(false);
    } else {
      setCode('');
      setIsDirty(false);
    }
  }, [nodeView]);

  if (!nodeView) {
    return (
      <div style={{ display: 'flex', flexDirection: 'column', alignItems: 'center', justifyContent: 'center', height: '100%', color: '#64748b', fontFamily: 'Orbitron' }}>
        <p style={{ fontSize: '0.85rem', letterSpacing: '1px' }}>WAITING FOR CONSOLE SYMBOL INJECTION...</p>
      </div>
    );
  }

  const getLanguage = (file: string) => {
    const ext = file.split('.').pop()?.toLowerCase();
    switch (ext) {
      case 'py':
      case 'pyi': return 'python';
      case 'js':
      case 'jsx':
      case 'mjs': return 'javascript';
      case 'ts':
      case 'tsx':
      case 'mts': return 'typescript';
      case 'rs': return 'rust';
      case 'go': return 'go';
      case 'java': return 'java';
      case 'c':
      case 'h': return 'c';
      case 'html':
      case 'htm': return 'html';
      case 'css': return 'css';
      default: return 'plaintext';
    }
  };

  const handleSave = async () => {
    setIsSaving(true);
    try {
      const success = await onSave(nodeView.id, code, nodeView.content_hash);
      if (success) {
        setIsDirty(false);
      }
    } finally {
      setIsSaving(false);
    }
  };

  const handleRename = () => {
    const newName = prompt(`Enter new identifier name for '${nodeView.id.split('/').pop()?.split(':').pop()}':`, '');
    if (newName && newName.trim().length > 0) {
      onRename(nodeView.id, newName.trim());
    }
  };

  const handleDelete = () => {
    const confirmDelete = window.confirm(`CONFIRM REMOVAL COMMAND: Delete symbol '${nodeView.id}'?\nThis action modifies raw code blocks on disk.`);
    if (confirmDelete) {
      onDelete(nodeView.id, nodeView.content_hash);
    }
  };

  return (
    <div style={{ display: 'flex', flexDirection: 'column', height: '100%', position: 'relative' }}>
      {/* HUD Header Details & Actions */}
      <div 
        style={{
          display: 'flex',
          justifyContent: 'space-between',
          alignItems: 'center',
          padding: '16px 20px',
          borderBottom: '1px solid rgba(6, 182, 212, 0.15)',
          background: 'rgba(6, 182, 212, 0.02)'
        }}
      >
        <div style={{ display: 'flex', flexDirection: 'column', gap: '6px' }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: '10px' }}>
            <span className={`symbol-tag tag-${nodeView.kind.toLowerCase()}`} style={{ fontFamily: 'Orbitron', fontSize: '0.65rem' }}>
              {nodeView.kind.toUpperCase()}
            </span>
            <span style={{ fontSize: '0.9rem', fontWeight: 'bold', color: '#fff', fontFamily: 'var(--font-mono)' }}>
              {nodeView.id.split('#').pop()}
            </span>
          </div>
          <div style={{ fontSize: '0.72rem', color: 'var(--text-secondary)', fontFamily: 'var(--font-mono)' }}>
            PATH: {nodeView.file} (LINES {nodeView.lines})
          </div>
        </div>

        <div style={{ display: 'flex', gap: '8px' }}>
          <button 
            className="hud-btn hud-btn-secondary" 
            onClick={handleRename}
            title="Refactor name"
          >
            <Edit size={12} />
            <span>Rename</span>
          </button>
          
          <button 
            className="hud-btn hud-btn-danger" 
            onClick={handleDelete}
            title="Remove symbol"
          >
            <Trash2 size={12} />
            <span>Delete</span>
          </button>

          <button 
            className="hud-btn hud-btn-primary" 
            onClick={handleSave} 
            disabled={!isDirty || isSaving}
            style={{ opacity: (!isDirty || isSaving) ? 0.5 : 1 }}
          >
            <Save size={12} />
            <span>{isSaving ? 'SYNCING...' : 'COMMIT WRITE'}</span>
          </button>
        </div>
      </div>

      {/* Editor Instance with J.A.R.V.I.S theme overrides */}
      <div style={{ flex: 1, position: 'relative', background: '#02040a' }}>
        <Editor
          height="100%"
          language={getLanguage(nodeView.file)}
          theme="vs-dark"
          value={code}
          onChange={(val) => {
            setCode(val || '');
            setIsDirty(true);
          }}
          options={{
            minimap: { enabled: false },
            fontSize: 13,
            fontFamily: 'JetBrains Mono, Fira Code, monospace',
            lineNumbers: 'on',
            scrollBeyondLastLine: false,
            automaticLayout: true,
            padding: { top: 12, bottom: 12 },
            renderLineHighlight: 'all',
            cursorBlinking: 'smooth'
          }}
        />
      </div>

      {/* Bottom status bar */}
      <div 
        style={{
          display: 'flex',
          justifyContent: 'space-between',
          padding: '8px 20px',
          fontSize: '0.7rem',
          color: '#64748b',
          borderTop: '1px solid rgba(6, 182, 212, 0.15)',
          background: 'rgba(6, 182, 212, 0.02)',
          fontFamily: 'var(--font-mono)'
        }}
      >
        <div style={{ display: 'flex', alignItems: 'center', gap: '6px' }}>
          <Hash size={12} style={{ color: 'var(--text-secondary)' }} />
          <span>CAS COMPLIANT: {nodeView.content_hash.substring(0, 24)}...</span>
        </div>
        <div>
          {isDirty ? (
            <span style={{ color: 'var(--neon-orange)', fontWeight: 'bold', textShadow: '0 0 4px var(--neon-orange-dim)' }}>STALE LOCAL CACHE</span>
          ) : (
            <span style={{ color: 'var(--neon-green)', fontWeight: 'bold' }}>DISK SYNCED</span>
          )}
        </div>
      </div>
    </div>
  );
};
