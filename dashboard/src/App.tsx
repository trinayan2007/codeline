import React, { useState, useEffect, useCallback, useRef } from 'react';
import { SearchBar } from './components/SearchBar';
import { FileTree } from './components/FileTree';
import { GraphView } from './components/GraphView';
import { CodeEditor } from './components/CodeEditor';
import { ContextPanel } from './components/ContextPanel';
import { BlastRadius } from './components/BlastRadius';
import { TransactionLogs } from './components/TransactionLogs';
import { TelemetryPanel } from './components/TelemetryPanel';

interface RichSymbol {
  id: string;
  name: string;
  kind: string;
  file: string;
  parent?: string | null;
  line?: number;
}

interface SkeletonNode {
  id: string;
  name: string;
  kind: string;
  lang: string;
  signature: string;
  parent?: string | null;
}

interface RichEdge {
  from: string;
  to: string;
  kind: string;
}

interface NodeView {
  id: string;
  kind: string;
  file: string;
  lines: string;
  content_hash: string;
  body: string;
}

interface ContextView {
  id: string;
  kind: string;
  file: string;
  lines: string;
  signature: string;
  content_hash: string;
  related: {
    id: string;
    relation: string;
    signature: string;
  }[];
}

interface ImpactHit {
  id: string;
  depth: number;
}

interface LogEntry {
  id: string;
  message: string;
  timestamp: string;
  type: 'info' | 'success' | 'warning' | 'error';
}

type HudTab = 'visualizer' | 'console' | 'telemetry';

// Per-run access token, injected by `codeline serve-web` into index.html as
// <meta name="codeline-token">. Every /api request must send it.
const CODELINE_TOKEN: string =
  document.querySelector<HTMLMetaElement>('meta[name="codeline-token"]')?.content ?? '';

const apiHeaders = (): Record<string, string> => ({
  'Content-Type': 'application/json',
  'X-Codeline-Token': CODELINE_TOKEN,
});

export const App: React.FC = () => {
  // ── Codebase picker state ──────────────────────────────────────────────────
  // 'picker'   : no codebase open yet, show the landing picker screen
  // 'opening'  : web/open is in-flight, show progress
  // 'ready'    : codebase loaded, show the full dashboard
  type AppStage = 'picker' | 'opening' | 'ready';
  const [stage, setStage] = useState<AppStage>('picker');
  const [pickerPath, setPickerPath] = useState('');
  const [pickerError, setPickerError] = useState('');
  const [openingStats, setOpeningStats] = useState<{ symbols: number; edges: number } | null>(null);
  const [activePath, setActivePath] = useState('');
  const inputRef = useRef<HTMLInputElement>(null);

  // Boot log text (used on the opening progress screen)
  const [bootLog, setBootLog] = useState('BOOTING PROTOCOLS...');
  
  // Connection states
  const [isConnected, setIsConnected] = useState(false);
  
  // Index data from the server
  const [files, setFiles] = useState<Record<string, RichSymbol[]>>({});
  const [skeleton, setSkeleton] = useState<SkeletonNode[]>([]);
  const [nodes, setNodes] = useState<RichSymbol[]>([]);
  const [edges, setEdges] = useState<RichEdge[]>([]);
  const [undoAvailable, setUndoAvailable] = useState(false);
  
  // Active selection states
  const [activeSymbol, setActiveSymbol] = useState<string | null>(null);
  const [nodeView, setNodeView] = useState<NodeView | null>(null);
  const [context, setContext] = useState<ContextView | null>(null);
  const [impactHits, setImpactHits] = useState<ImpactHit[]>([]);
  
  // Primary Tabs
  const [activeHudTab, setActiveHudTab] = useState<HudTab>('visualizer');
  
  // Secondary local tabs
  const [consoleRightTab, setConsoleRightTab] = useState<'context' | 'impact'>('context');
  const [logs, setLogs] = useState<LogEntry[]>([]);

  const addLog = useCallback((message: string, type: 'info' | 'success' | 'warning' | 'error' = 'info') => {
    const newEntry: LogEntry = {
      id: Math.random().toString(),
      message,
      timestamp: new Date().toLocaleTimeString(),
      type
    };
    setLogs(prev => [newEntry, ...prev]);
  }, []);

  // JSON-RPC call to /api
  const callRpc = useCallback(async (method: string, params: any = {}): Promise<any> => {
    try {
      const response = await fetch('/api', {
        method: 'POST',
        headers: apiHeaders(),
        body: JSON.stringify({
          jsonrpc: '2.0',
          id: Math.floor(Math.random() * 1000),
          method,
          params
        })
      });
      
      if (!response.ok) {
        throw new Error(`HTTP error ${response.status}`);
      }
      
      const json = await response.json();
      if (json.error) {
        throw new Error(json.error.message || 'RPC Error');
      }
      
      return json.result;
    } catch (err: any) {
      console.error(`RPC call failed: ${method}`, err);
      addLog(`[FAIL] ${method.toUpperCase()}: ${err.message}`, 'error');
      setIsConnected(false);
      throw err;
    }
  }, [addLog]);

  // Load overall dashboard state
  const loadDashboardState = useCallback(async () => {
    try {
      addLog('Re-scanning code workspace structures...', 'info');
      const state = await callRpc('web/state');
      if (state) {
        setFiles(state.files || {});
        setSkeleton(state.skeleton || []);
        setNodes(state.nodes || []);
        setEdges(state.edges || []);
        setUndoAvailable(state.undo_available || false);
        setIsConnected(true);
        addLog(`System Scan OK: ${state.nodes.length} symbols, ${state.edges.length} edge vectors resolved.`, 'success');
      }
    } catch (err) {
      setIsConnected(false);
    }
  }, [callRpc, addLog]);

  // ── Open a codebase via web/open RPC ──────────────────────────────────────
  const openCodebase = useCallback(async (path: string) => {
    if (!path.trim()) {
      setPickerError('Please enter a valid directory path.');
      return;
    }
    setPickerError('');
    setStage('opening');
    setOpeningStats(null);
    try {
      const response = await fetch('/api', {
        method: 'POST',
        headers: apiHeaders(),
        body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'web/open', params: { path: path.trim() } })
      });
      const json = await response.json();
      if (json.error) throw new Error(json.error.message);
      const result = json.result;
      setOpeningStats({ symbols: result.symbols, edges: result.edges });
      setActivePath(path.trim());
      // Brief pause so the user sees the stats before the dashboard loads
      setTimeout(async () => {
        await loadDashboardState();
        setStage('ready');
      }, 900);
    } catch (err: any) {
      setPickerError(err.message || 'Failed to open codebase. Check the path and try again.');
      setStage('picker');
    }
  }, [loadDashboardState]);

  // Cycles the progress text while a codebase is opening
  useEffect(() => {
    if (stage !== 'opening') return;
    const bootSteps = [
      { text: 'WALKING FILE TREE...', delay: 0 },
      { text: 'HASHING CONTENT...', delay: 300 },
      { text: 'PARSING SYMBOLS...', delay: 700 },
      { text: 'RESOLVING CALL GRAPH...', delay: 1100 },
    ];
    bootSteps.forEach((step) => {
      setTimeout(() => setBootLog(step.text), step.delay);
    });
  }, [stage]);

  // Load symbol-specific context, code, and blast radius
  const loadSymbolDetails = useCallback(async (symbolId: string) => {
    setActiveSymbol(symbolId);
    setActiveHudTab('console'); // Show the code editor in the center panel
    addLog(`Loading telemetry vectors for '${symbolId.split('#').pop()}'`, 'info');
    
    try {
      const [readRes, contextRes, impactRes] = await Promise.all([
        callRpc('read', { symbol: symbolId }),
        callRpc('context', { symbol: symbolId }),
        callRpc('impact', { symbol: symbolId, depth: 3 })
      ]);

      if (readRes) {
        setNodeView(JSON.parse(readRes));
      }
      if (contextRes) {
        setContext(JSON.parse(contextRes));
      }
      if (impactRes) {
        setImpactHits(JSON.parse(impactRes));
      }
      
      addLog(`Diagnostics complete: symbol vectors loaded.`, 'success');
    } catch (err: any) {
      addLog(`Diagnostics failed: ${err.message}`, 'error');
    }
  }, [callRpc, addLog]);

  // Handle replace_body (Save Code)
  const handleSaveCode = async (symbolId: string, newCode: string, expectedHash: string): Promise<boolean> => {
    addLog(`Initiating CAS transaction write: '${symbolId.split('#').pop()}'...`, 'info');
    try {
      const result = await callRpc('replace_body', {
        symbol: symbolId,
        new_code: newCode,
        expected_hash: expectedHash
      });

      if (result) {
        const receipt = JSON.parse(result);
        if (receipt.ok) {
          addLog(`CAS commit successful. Core synchronized.`, 'success');
          await loadDashboardState();
          await loadSymbolDetails(symbolId);
          return true;
        } else {
          addLog(`CAS rejected: ${receipt.warnings.join(', ')}`, 'warning');
          return false;
        }
      }
      return false;
    } catch (err: any) {
      addLog(`CAS critical write fault: ${err.message}`, 'error');
      return false;
    }
  };

  // Handle symbol rename refactoring
  const handleRenameSymbol = async (symbolId: string, newName: string): Promise<boolean> => {
    addLog(`Executing global identifier refactoring: '${symbolId.split('#').pop()}' -> '${newName}'`, 'warning');
    try {
      const result = await callRpc('rename', {
        symbol: symbolId,
        new_name: newName
      });

      if (result) {
        const receipt = JSON.parse(result);
        if (receipt.ok) {
          addLog(`Refactored ${receipt.rewritten_sites} symbols across ${receipt.files_changed.length} files.`, 'success');
          await loadDashboardState();
          if (receipt.new_id) {
            await loadSymbolDetails(receipt.new_id);
          } else {
            setActiveSymbol(null);
            setNodeView(null);
            setContext(null);
            setImpactHits([]);
          }
          return true;
        } else {
          addLog(`Refactoring aborted: ${receipt.warnings.join(', ')}`, 'warning');
          return false;
        }
      }
      return false;
    } catch (err: any) {
      addLog(`Refactoring fault: ${err.message}`, 'error');
      return false;
    }
  };

  // Handle symbol deletion
  const handleDeleteSymbol = async (symbolId: string, expectedHash: string): Promise<boolean> => {
    addLog(`Initiating deletion sequence on '${symbolId}'`, 'warning');
    try {
      const result = await callRpc('delete_symbol', {
        symbol: symbolId,
        expected_hash: expectedHash
      });

      if (result) {
        const receipt = JSON.parse(result);
        if (receipt.ok) {
          addLog(`Symbol removed. Files edited successfully.`, 'success');
          await loadDashboardState();
          setActiveSymbol(null);
          setNodeView(null);
          setContext(null);
          setImpactHits([]);
          setActiveHudTab('visualizer');
          return true;
        }
      }
      return false;
    } catch (err: any) {
      addLog(`Deletion failed: ${err.message}`, 'error');
      return false;
    }
  };

  // Handle transaction undo
  const handleUndo = async () => {
    addLog('Requesting rollback of last write transaction...', 'warning');
    try {
      const result = await callRpc('undo');
      if (result) {
        const resObj = JSON.parse(result);
        addLog(`Rollback complete. Restored files: ${resObj.restored_files.join(', ')}`, 'success');
        await loadDashboardState();
        if (activeSymbol) {
          await loadSymbolDetails(activeSymbol);
        }
      }
    } catch (err: any) {
      addLog(`Rollback failed: ${err.message}`, 'error');
    }
  };

  // ── Picker landing screen ─────────────────────────────────────────────────
  if (stage === 'picker') {
    return (
      <div className="picker-screen">
        <div className="picker-card">
          <div className="picker-logo">CODELINE</div>
          <div className="picker-tagline">Write-through code intelligence</div>

          <div className="picker-divider" />

          <label className="picker-label" htmlFor="picker-input">
            LOCAL CODEBASE PATH
          </label>
          <div className="picker-input-row">
            <input
              id="picker-input"
              ref={inputRef}
              className="picker-input"
              type="text"
              placeholder={navigator.platform.startsWith('Win')
                ? 'C:\\Users\\you\\your-project'
                : '/home/you/your-project'}
              value={pickerPath}
              onChange={e => { setPickerPath(e.target.value); setPickerError(''); }}
              onKeyDown={e => { if (e.key === 'Enter') openCodebase(pickerPath); }}
              autoFocus
              spellCheck={false}
            />
            <button
              className="picker-btn"
              onClick={() => openCodebase(pickerPath)}
              disabled={!pickerPath.trim()}
            >
              OPEN →
            </button>
          </div>

          {pickerError && (
            <div className="picker-error">{pickerError}</div>
          )}

          <div className="picker-hint">
            Paste the path of the directory given to <code>codeline serve-web</code>,
            or of a directory inside it. Codeline will index it and render the
            symbol graph.
          </div>

          <div className="picker-supported">
            <span className="picker-supported-label">SUPPORTED</span>
            {['Python', 'JavaScript', 'TypeScript', 'React', 'Rust', 'Go', 'Java', 'C', 'HTML', 'CSS'].map(lang => (
              <span key={lang} className="picker-lang-tag">{lang}</span>
            ))}
          </div>
        </div>
      </div>
    );
  }

  // ── Indexing progress screen ──────────────────────────────────────────────
  if (stage === 'opening') {
    return (
      <div className="hud-boot-screen">
        <div className="quantum-ring" />
        <div className="hud-boot-log">{bootLog}</div>
        {openingStats && (
          <div className="picker-stats-reveal">
            <span>{openingStats.symbols.toLocaleString()} SYMBOLS</span>
            <span className="picker-stats-dot">·</span>
            <span>{openingStats.edges.toLocaleString()} EDGES</span>
          </div>
        )}
        <div className="picker-opening-path">{activePath}</div>
      </div>
    );
  }

  return (
    <div className="hud-grid">
      {/* Header */}
      <header style={{ 
        display: 'flex', 
        justifyContent: 'space-between', 
        alignItems: 'flex-start'
      }}>
        <div style={{ display: 'flex', flexDirection: 'column', gap: '10px' }}>
          <h1 style={{ fontSize: '1.4rem', fontWeight: 200, letterSpacing: '14px', margin: 0, color: 'var(--quantum-white)', textShadow: 'var(--glow-white)' }}>
            CODELINE
          </h1>
          <div style={{ display: 'flex', alignItems: 'center', gap: '12px' }}>
            <div style={{ width: '4px', height: '4px', background: 'var(--quantum-gold)', borderRadius: '50%', boxShadow: 'var(--glow-gold)' }} />
            <span
              title={activePath}
              style={{ fontSize: '0.6rem', color: 'var(--quantum-dim)', letterSpacing: '4px', fontWeight: 300, maxWidth: '320px', overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap', cursor: 'default' }}
            >
              {activePath || 'QUANTUM STATE ACTIVE'}
            </span>
            <button
              onClick={() => { setStage('picker'); setPickerPath(activePath); }}
              style={{
                background: 'transparent', border: 'none', color: 'var(--quantum-dim)',
                fontSize: '0.55rem', letterSpacing: '3px', cursor: 'pointer',
                fontFamily: 'var(--font-sans)', fontWeight: 200, padding: 0,
                transition: 'var(--transition-fast)'
              }}
              onMouseEnter={e => { e.currentTarget.style.color = 'var(--quantum-gold)'; }}
              onMouseLeave={e => { e.currentTarget.style.color = 'var(--quantum-dim)'; }}
            >
              [ CHANGE ]
            </button>
          </div>
        </div>
        
        <nav style={{ display: 'flex', gap: '48px', marginTop: '6px' }}>
          <button 
            className={`quantum-nav-btn ${activeHudTab === 'visualizer' ? 'active' : ''}`}
            onClick={() => setActiveHudTab('visualizer')}
          >
            Graph Visualizer
          </button>
          <button 
            className={`quantum-nav-btn ${activeHudTab === 'console' ? 'active' : ''}`}
            onClick={() => setActiveHudTab('console')}
            disabled={!activeSymbol}
            style={{ opacity: !activeSymbol ? 0.4 : 1, cursor: !activeSymbol ? 'not-allowed' : 'pointer' }}
          >
            Code Console
          </button>
          <button 
            className={`quantum-nav-btn ${activeHudTab === 'telemetry' ? 'active' : ''}`}
            onClick={() => setActiveHudTab('telemetry')}
          >
            Telemetry Room
          </button>
        </nav>

        <div style={{ display: 'flex', flexDirection: 'column', alignItems: 'flex-end', gap: '12px', marginTop: '6px' }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: '10px' }}>
            <span style={{ fontSize: '0.6rem', letterSpacing: '4px', fontWeight: 300, color: isConnected ? 'var(--quantum-white)' : '#f87171' }}>
              {isConnected ? 'UPLINK ESTABLISHED' : 'OFFLINE'}
            </span>
            <div style={{ 
              width: '4px', height: '4px', borderRadius: '50%', 
              background: isConnected ? 'var(--quantum-white)' : '#f87171', 
              boxShadow: isConnected ? 'var(--glow-white)' : 'none' 
            }} />
          </div>
          <button 
            onClick={loadDashboardState} 
            style={{ 
              background: 'transparent', border: 'none', color: 'var(--quantum-gold)', 
              fontSize: '0.6rem', letterSpacing: '4px', cursor: 'pointer', 
              fontFamily: 'var(--font-sans)', fontWeight: 200, transition: 'var(--transition-fast)'
            }}
            onMouseEnter={(e) => { e.currentTarget.style.color = 'var(--quantum-white)'; e.currentTarget.style.textShadow = 'var(--glow-white)'; }}
            onMouseLeave={(e) => { e.currentTarget.style.color = 'var(--quantum-gold)'; e.currentTarget.style.textShadow = 'none'; }}
          >
            [ INITIATE RESCAN ]
          </button>
        </div>
      </header>

      {/* Main workspace panels */}
      <main className="hud-body-grid">
        {/* Left: search and file tree */}
        <section className="hud-side-panel hud-panel">
          
          <div style={{ padding: '16px 0', borderBottom: '1px solid var(--quantum-faint)' }}>
            <div style={{ display: 'flex', justifyContent: 'space-between', marginBottom: '16px', letterSpacing: '4px', fontSize: '0.65rem', color: 'var(--quantum-dim)', fontWeight: 300 }}>
              <span>FILE SYSTEM</span>
              <span style={{ color: 'var(--quantum-gold)' }}>SYNCED</span>
            </div>
            <SearchBar onSelectSymbol={loadSymbolDetails} callRpc={callRpc} />
          </div>
          
          <div className="hud-panel-body">
            <FileTree files={files} skeleton={skeleton} activeSymbol={activeSymbol} onSelectSymbol={loadSymbolDetails} />
          </div>
        </section>

        {/* Center view layout based on active primary tab */}
        <section className="hud-panel active" style={{ height: '100%', display: 'flex', flexDirection: 'column', position: 'relative' }}>
          <div className="hud-ch-tl hud-crosshair"></div>
          <div className="hud-ch-tr hud-crosshair"></div>
          <div className="hud-ch-bl hud-crosshair"></div>
          <div className="hud-ch-br hud-crosshair"></div>
          <div className="scanline-overlay"></div>

          {activeHudTab === 'visualizer' && (
            <div style={{ flex: 1, position: 'relative' }}>
              <div className="hud-graph-bg"></div>
              <GraphView 
                nodes={nodes} 
                edges={edges} 
                activeSymbol={activeSymbol} 
                onSelectSymbol={loadSymbolDetails} 
              />
            </div>
          )}

          {activeHudTab === 'console' && (
            <div style={{ flex: 1, height: '100%' }}>
              <CodeEditor 
                nodeView={nodeView} 
                onSave={handleSaveCode}
                onRename={handleRenameSymbol}
                onDelete={handleDeleteSymbol}
              />
            </div>
          )}

          {activeHudTab === 'telemetry' && (
            <div className="hud-panel-body">
              <TelemetryPanel
                nodes={nodes}
                edges={edges}
                undoAvailable={undoAvailable}
                onRefresh={loadDashboardState}
              />
            </div>
          )}
        </section>

        {/* Right: relations, blast radius, and log */}
        <section className="hud-side-panel" style={{ gap: '16px' }}>
          {/* Relations / blast radius tabs */}
          <div className="hud-panel" style={{ flex: 3, display: 'flex', flexDirection: 'column', overflow: 'hidden' }}>
            <div className="hud-ch-tl hud-crosshair"></div>
            <div className="hud-ch-tr hud-crosshair"></div>
            <div className="hud-ch-bl hud-crosshair"></div>
            <div className="hud-ch-br hud-crosshair"></div>
            <div className="scanline-overlay"></div>

            <div className="hud-panel-title" style={{ padding: '0px' }}>
              <div className="tab-bar" style={{ width: '100%', border: 'none', background: 'transparent' }}>
                <button 
                  className={`tab-btn ${consoleRightTab === 'context' ? 'active' : ''}`}
                  onClick={() => setConsoleRightTab('context')}
                  style={{ flex: 1, padding: '12px', justifyContent: 'center', fontFamily: 'var(--font-sans)' }}
                >
                  Core Relations
                </button>
                <button 
                  className={`tab-btn ${consoleRightTab === 'impact' ? 'active' : ''}`}
                  onClick={() => setConsoleRightTab('impact')}
                  style={{ flex: 1, padding: '12px', justifyContent: 'center', fontFamily: 'var(--font-sans)' }}
                >
                  Blast Radius
                </button>
              </div>
            </div>

            <div className="hud-panel-body">
              {consoleRightTab === 'context' ? (
                <ContextPanel context={context} onSelectSymbol={loadSymbolDetails} />
              ) : (
                <BlastRadius symbolId={activeSymbol} hits={impactHits} onSelectSymbol={loadSymbolDetails} />
              )}
            </div>
          </div>

          {/* Transaction log */}
          <div className="hud-panel" style={{ flex: 2, display: 'flex', flexDirection: 'column', overflow: 'hidden', padding: '16px' }}>
            <div className="hud-ch-tl hud-crosshair"></div>
            <div className="hud-ch-tr hud-crosshair"></div>
            <div className="hud-ch-bl hud-crosshair"></div>
            <div className="hud-ch-br hud-crosshair"></div>
            <div className="scanline-overlay"></div>

            <TransactionLogs 
              logs={logs} 
              onUndo={handleUndo} 
              undoAvailable={undoAvailable} 
              isConnected={isConnected} 
            />
          </div>
        </section>
      </main>
    </div>
  );
};
export default App;
