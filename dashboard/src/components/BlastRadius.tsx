import React from 'react';
import { ShieldAlert, Info, Radio } from 'lucide-react';

interface ImpactHit {
  id: string;
  depth: number;
  confidence: number;
}

interface BlastRadiusProps {
  symbolId: string | null;
  hits: ImpactHit[];
  onSelectSymbol: (symbolId: string) => void;
}

export const BlastRadius: React.FC<BlastRadiusProps> = ({ symbolId, hits, onSelectSymbol }) => {
  if (!symbolId) {
    return (
      <div style={{ color: '#64748b', fontSize: '0.85rem', textAlign: 'center', padding: '20px', fontFamily: 'Orbitron' }}>
        AWAITING TELEMETRY SIMULATION COMMAND...
      </div>
    );
  }

  const getConfidenceClass = (conf: number) => {
    if (conf >= 0.85) return 'conf-high';
    if (conf >= 0.60) return 'conf-mid';
    return 'conf-low';
  };

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: '12px' }}>
      {/* Alert Warning */}
      <div 
        style={{
          display: 'flex',
          gap: '10px',
          padding: '12px',
          background: 'rgba(239, 68, 68, 0.08)',
          border: '1px solid rgba(239, 68, 68, 0.25)',
          borderRadius: '2px',
          color: 'var(--neon-red)',
          fontSize: '0.75rem',
          lineHeight: '1.4',
          fontFamily: 'var(--font-hud)',
          boxShadow: '0 0 10px rgba(239, 68, 68, 0.15)'
        }}
      >
        <ShieldAlert size={18} style={{ flexShrink: 0, marginTop: '1px', filter: 'drop-shadow(0 0 2px var(--neon-red))' }} />
        <div>
          <strong style={{ letterSpacing: '1px' }}>IMPACT SIMULATION TRIGGERED:</strong> Downstream codebase dependencies resolved. Mutating this core structure introduces high-risk regression factors.
        </div>
      </div>

      {/* List Header */}
      <div 
        style={{ 
          display: 'flex', 
          justifyContent: 'space-between', 
          fontSize: '0.75rem', 
          color: 'var(--text-secondary)', 
          borderBottom: '1px solid rgba(6, 182, 212, 0.15)', 
          paddingBottom: '8px', 
          marginTop: '6px',
          fontFamily: 'var(--font-hud)',
          letterSpacing: '1px'
        }}
      >
        <span style={{ display: 'flex', alignItems: 'center', gap: '6px' }}>
          <Radio size={14} className="hologram-active" />
          <span>AFFECTED DOWNSTREAM CHAINS</span>
        </span>
        <span style={{ color: 'var(--neon-red)' }}>{hits.length} VECTORS</span>
      </div>

      {/* Hits List */}
      <div style={{ display: 'flex', flexDirection: 'column', gap: '8px', maxHeight: '350px', overflowY: 'auto' }}>
        {hits.length === 0 ? (
          <div style={{ display: 'flex', gap: '6px', alignItems: 'center', color: 'var(--neon-green)', fontSize: '0.75rem', padding: '10px 4px', fontFamily: 'var(--font-hud)', letterSpacing: '0.5px' }}>
            <Info size={14} />
            <span>NO PROPAGATION PATHS DETECTED. SAFE TO COMMMIT.</span>
          </div>
        ) : (
          hits.map((hit) => {
            const parts = hit.id.split('#');
            const file = parts[0];
            const sym = parts[1] || '';
            
            return (
              <div 
                key={hit.id}
                style={{
                  display: 'flex',
                  flexDirection: 'column',
                  padding: '10px 12px',
                  background: 'rgba(3, 7, 18, 0.6)',
                  border: '1px solid rgba(6, 182, 212, 0.1)',
                  borderRadius: '2px',
                  position: 'relative'
                }}
              >
                {/* Tech corner accent */}
                <div style={{ position: 'absolute', top: 0, right: 0, width: '4px', height: '4px', background: 'var(--neon-red)' }} />
                
                <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', marginBottom: '4px' }}>
                  <span 
                    className="relation-id" 
                    onClick={() => onSelectSymbol(hit.id)}
                    style={{ fontSize: '0.8rem', fontWeight: 'bold', fontFamily: 'var(--font-mono)', color: '#fff' }}
                  >
                    {sym}
                  </span>
                  <div style={{ display: 'flex', gap: '6px', fontFamily: 'var(--font-mono)' }}>
                    <span 
                      style={{
                        fontSize: '0.65rem',
                        background: 'rgba(6,182,212,0.1)',
                        color: 'var(--text-secondary)',
                        padding: '1px 5px',
                        borderRadius: '2px',
                        border: '1px solid rgba(6,182,212,0.2)'
                      }}
                    >
                      DEPTH: {hit.depth}
                    </span>
                    <span className={`confidence-badge ${getConfidenceClass(hit.confidence)}`}>
                      {(hit.confidence * 100).toFixed(0)}%
                    </span>
                  </div>
                </div>
                <div style={{ fontSize: '0.7rem', color: '#64748b', fontFamily: 'var(--font-mono)', wordBreak: 'break-all' }}>
                  FILE: {file}
                </div>
              </div>
            );
          })
        )}
      </div>
    </div>
  );
};
