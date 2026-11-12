import React, { useMemo } from 'react';
import { Cpu, Database, Network } from 'lucide-react';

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
  // simulated/placeholder values, and no confidence spectrum either: every
  // edge in this graph was resolved with certainty (ambiguous ones were
  // refused outright, not linked with a low score), so there's nothing left
  // to rank by reliability — just what kind of relationship it is.
  const stats = useMemo(() => {
    const kindCounts: Record<string, number> = {};
    for (const n of nodes) {
      kindCounts[n.kind] = (kindCounts[n.kind] || 0) + 1;
    }
    const topKinds = Object.entries(kindCounts).sort((a, b) => b[1] - a[1]).slice(0, 4);

    const edgeCounts: Record<string, number> = {};
    for (const e of edges) {
      edgeCounts[e.kind] = (edgeCounts[e.kind] || 0) + 1;
    }
    const edgeKinds = Object.entries(edgeCounts).sort((a, b) => b[1] - a[1]);

    return { topKinds, edgeKinds };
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

      <div style={{ display: 'flex', flexDirection: 'column', gap: '10px' }}>
        <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', padding: '8px 12px', background: 'rgba(6, 182, 212, 0.02)', borderLeft: '3px solid #06b6d4' }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: '8px', fontSize: '0.75rem', color: '#e0f2fe' }}>
            <Network size={14} style={{ color: '#06b6d4' }} />
            <span>RESOLVED EDGES</span>
          </div>
          <span style={{ fontFamily: 'monospace', fontSize: '0.85rem', fontWeight: 'bold', color: '#06b6d4' }}>{edges.length}</span>
        </div>

        {/* Edge kind breakdown */}
        <div style={{ display: 'flex', flexDirection: 'column', gap: '6px', padding: '8px 12px', background: 'rgba(6, 182, 212, 0.02)' }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: '8px', fontSize: '0.75rem', color: '#e0f2fe', marginBottom: '2px' }}>
            <Network size={14} style={{ color: '#06b6d4' }} />
            <span>EDGES BY KIND</span>
          </div>
          {stats.edgeKinds.map(([kind, count]) => (
            <div key={kind} style={{ display: 'flex', justifyContent: 'space-between', fontSize: '0.7rem', color: '#64748b', fontFamily: 'monospace' }}>
              <span>{kind.toUpperCase()}</span>
              <span style={{ color: '#06b6d4' }}>{count}</span>
            </div>
          ))}
        </div>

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
