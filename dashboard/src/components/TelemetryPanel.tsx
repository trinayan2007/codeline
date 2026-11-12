import React, { useMemo } from 'react';
import { Cpu, Database, Network, ShieldCheck, ShieldAlert } from 'lucide-react';

interface RichSymbol {
  id: string;
  name: string;
  kind: string;
  file: string;
}

interface RichEdge {
  from: string;
  to: string;
  kind: string;
  confidence: number;
}

interface TelemetryPanelProps {
  nodes: RichSymbol[];
  edges: RichEdge[];
  undoAvailable: boolean;
  onRefresh: () => Promise<void>;
}

export const TelemetryPanel: React.FC<TelemetryPanelProps> = ({
  nodes,
  edges,
  undoAvailable,
  onRefresh
}) => {
  // Every number here is derived straight from the current graph — no
  // simulated/placeholder values. The project's own thesis is "never lie
  // about a relationship"; the dashboard holds itself to the same rule.
  const stats = useMemo(() => {
    const callEdges = edges.filter(e => e.kind.toLowerCase() === 'calls');
    const avgConfidence = callEdges.length
      ? callEdges.reduce((sum, e) => sum + e.confidence, 0) / callEdges.length
      : null;
    const highConfidence = callEdges.filter(e => e.confidence >= 0.85).length;
    const lowConfidence = callEdges.filter(e => e.confidence < 0.6).length;

    const kindCounts: Record<string, number> = {};
    for (const n of nodes) {
      kindCounts[n.kind] = (kindCounts[n.kind] || 0) + 1;
    }
    const topKinds = Object.entries(kindCounts).sort((a, b) => b[1] - a[1]).slice(0, 4);

    return { callEdges, avgConfidence, highConfidence, lowConfidence, topKinds };
  }, [nodes, edges]);

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: '20px', height: '100%' }}>
      {/* Main system status readout */}
      <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: '12px' }}>
        <div style={{ border: '1px solid rgba(6, 182, 212, 0.1)', padding: '12px', background: 'rgba(3,7,18,0.4)' }}>
          <div style={{ fontSize: '0.65rem', color: '#64748b', fontFamily: 'Orbitron', letterSpacing: '1px' }}>INDEXED SYMBOLS</div>
          <div style={{ fontSize: '1.4rem', fontWeight: 800, color: '#06b6d4', fontFamily: 'Orbitron', textShadow: '0 0 5px rgba(6,182,212,0.3)', marginTop: '4px' }}>
            {nodes.length}
          </div>
        </div>
        <div style={{ border: '1px solid rgba(6, 182, 212, 0.1)', padding: '12px', background: 'rgba(3,7,18,0.4)' }}>
          <div style={{ fontSize: '0.65rem', color: '#64748b', fontFamily: 'Orbitron', letterSpacing: '1px' }}>CAS LOCKER</div>
          <div style={{ fontSize: '1rem', fontWeight: 800, color: '#f97316', fontFamily: 'Orbitron', textShadow: '0 0 5px rgba(249,115,22,0.3)', marginTop: '4px' }}>
            {undoAvailable ? 'ACTIVE TX' : 'NOMINAL'}
          </div>
        </div>
      </div>

      {/* Resolution honesty readout — real numbers, not simulated */}
      <div style={{ display: 'flex', flexDirection: 'column', gap: '10px' }}>
        <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', padding: '8px 12px', background: 'rgba(6, 182, 212, 0.02)', borderLeft: '3px solid #06b6d4' }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: '8px', fontSize: '0.75rem', color: '#e0f2fe' }}>
            <Network size={14} style={{ color: '#06b6d4' }} />
            <span>RESOLVED EDGES</span>
          </div>
          <span style={{ fontFamily: 'monospace', fontSize: '0.85rem', fontWeight: 'bold', color: '#06b6d4' }}>{edges.length}</span>
        </div>

        <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', padding: '8px 12px', background: 'rgba(6, 182, 212, 0.02)', borderLeft: '3px solid #10b981' }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: '8px', fontSize: '0.75rem', color: '#e0f2fe' }}>
            <ShieldCheck size={14} style={{ color: '#10b981' }} />
            <span>HIGH-CONFIDENCE CALLS (&ge;85%)</span>
          </div>
          <span style={{ fontFamily: 'monospace', fontSize: '0.85rem', fontWeight: 'bold', color: '#10b981' }}>
            {stats.highConfidence} / {stats.callEdges.length}
          </span>
        </div>

        <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', padding: '8px 12px', background: 'rgba(6, 182, 212, 0.02)', borderLeft: '3px solid #f59e0b' }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: '8px', fontSize: '0.75rem', color: '#e0f2fe' }}>
            <ShieldAlert size={14} style={{ color: '#f59e0b' }} />
            <span>AMBIGUOUS CALLS (&lt;60%)</span>
          </div>
          <span style={{ fontFamily: 'monospace', fontSize: '0.85rem', fontWeight: 'bold', color: '#f59e0b' }}>
            {stats.lowConfidence} / {stats.callEdges.length}
          </span>
        </div>

        {stats.avgConfidence !== null && (
          <div style={{ display: 'flex', flexDirection: 'column', gap: '4px', padding: '8px 12px', background: 'rgba(6, 182, 212, 0.02)' }}>
            <div style={{ display: 'flex', justifyContent: 'space-between', fontSize: '0.7rem', color: '#64748b' }}>
              <span>AVERAGE CALL-RESOLUTION CONFIDENCE</span>
              <span style={{ fontFamily: 'monospace', color: '#06b6d4' }}>{(stats.avgConfidence * 100).toFixed(0)}%</span>
            </div>
            <div style={{ width: '100%', height: '4px', background: 'rgba(255,255,255,0.05)', borderRadius: '2px', overflow: 'hidden' }}>
              <div style={{ width: `${stats.avgConfidence * 100}%`, height: '100%', background: 'var(--neon-cyan)', boxShadow: '0 0 8px var(--neon-cyan)', transition: 'width 0.5s ease-in-out' }}></div>
            </div>
          </div>
        )}

        {/* Symbol kind breakdown */}
        <div style={{ display: 'flex', flexDirection: 'column', gap: '6px', padding: '8px 12px', background: 'rgba(6, 182, 212, 0.02)' }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: '8px', fontSize: '0.75rem', color: '#e0f2fe', marginBottom: '2px' }}>
            <Database size={14} style={{ color: '#06b6d4' }} />
            <span>TOP SYMBOL KINDS</span>
          </div>
          {stats.topKinds.map(([kind, count]) => (
            <div key={kind} style={{ display: 'flex', justifyContent: 'space-between', fontSize: '0.7rem', color: '#64748b', fontFamily: 'monospace' }}>
              <span>{kind.toUpperCase()}</span>
              <span style={{ color: '#06b6d4' }}>{count}</span>
            </div>
          ))}
        </div>
      </div>

      {/* Audit execution button */}
      <button
        className="hud-btn hud-btn-primary"
        onClick={onRefresh}
        style={{ width: '100%', justifyContent: 'center', marginTop: 'auto', padding: '12px' }}
      >
        <Cpu size={16} />
        <span>RE-SCAN SYSTEM GRAPH</span>
      </button>
    </div>
  );
};
