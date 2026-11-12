import React, { useState, useEffect } from 'react';
import { Cpu, Database, Network, Activity } from 'lucide-react';

interface TelemetryPanelProps {
  totalSymbols: number;
  totalEdges: number;
  undoAvailable: boolean;
  onRefresh: () => Promise<void>;
}

export const TelemetryPanel: React.FC<TelemetryPanelProps> = ({
  totalSymbols,
  totalEdges,
  undoAvailable,
  onRefresh
}) => {
  const [loadPercentage, setLoadPercentage] = useState(12);
  const [memUsage, setMemUsage] = useState(48.5);
  const [coreStatus] = useState('NOMINAL');

  // Simulate dynamic telemetry updates (gives it that "alive" feeling)
  useEffect(() => {
    const interval = setInterval(() => {
      setLoadPercentage(prev => {
        const offset = Math.floor(Math.random() * 5) - 2;
        const next = prev + offset;
        return Math.max(5, Math.min(next, 25));
      });
      setMemUsage(prev => {
        const offset = (Math.random() * 0.4) - 0.2;
        return parseFloat(Math.max(45, Math.min(prev + offset, 52)).toFixed(1));
      });
    }, 3000);

    return () => clearInterval(interval);
  }, []);

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: '20px', height: '100%' }}>
      {/* Visual Spinning HUD Core widget */}
      <div 
        style={{
          display: 'flex',
          justifyContent: 'center',
          alignItems: 'center',
          padding: '24px',
          background: 'rgba(6, 182, 212, 0.02)',
          border: '1px solid rgba(6, 182, 212, 0.1)',
          borderRadius: '4px',
          position: 'relative',
          overflow: 'hidden'
        }}
      >
        <div className="scanline-overlay"></div>
        <div style={{ position: 'relative', width: '120px', height: '120px', display: 'flex', alignItems: 'center', justifyItems: 'center', justifyContent: 'center' }}>
          {/* Spinning concentric HUD rings */}
          <div className="spin-slow" style={{ position: 'absolute', width: '100%', height: '100%', borderRadius: '50%', border: '2px dashed rgba(6, 182, 212, 0.4)', boxShadow: '0 0 15px rgba(6, 182, 212, 0.1)' }}></div>
          <div className="spin-reverse-fast" style={{ position: 'absolute', width: '80%', height: '80%', borderRadius: '50%', border: '1px solid rgba(249, 115, 22, 0.3)', borderTopColor: '#f97316', borderBottomColor: '#f97316' }}></div>
          <div style={{ position: 'absolute', width: '50%', height: '50%', borderRadius: '50%', background: 'radial-gradient(circle, rgba(6,182,212,0.2) 20%, transparent 80%)', display: 'flex', flexDirection: 'column', alignItems: 'center', justifyContent: 'center' }}>
            <Activity className="hologram-active" size={24} style={{ color: '#06b6d4' }} />
          </div>
        </div>
      </div>

      {/* Main system status readout */}
      <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: '12px' }}>
        <div style={{ border: '1px solid rgba(6, 182, 212, 0.1)', padding: '12px', background: 'rgba(3,7,18,0.4)', position: 'relative' }}>
          <div style={{ fontSize: '0.65rem', color: '#64748b', fontFamily: 'Orbitron', letterSpacing: '1px' }}>CORE SYSTEM</div>
          <div style={{ fontSize: '1rem', fontWeight: 800, color: '#10b981', fontFamily: 'Orbitron', textShadow: '0 0 5px rgba(16,185,129,0.3)', marginTop: '4px' }}>
            {coreStatus}
          </div>
        </div>
        <div style={{ border: '1px solid rgba(6, 182, 212, 0.1)', padding: '12px', background: 'rgba(3,7,18,0.4)' }}>
          <div style={{ fontSize: '0.65rem', color: '#64748b', fontFamily: 'Orbitron', letterSpacing: '1px' }}>CAS LOCKER</div>
          <div style={{ fontSize: '1rem', fontWeight: 800, color: '#f97316', fontFamily: 'Orbitron', textShadow: '0 0 5px rgba(249,115,22,0.3)', marginTop: '4px' }}>
            {undoAvailable ? 'ACTIVE TX' : 'NOMINAL'}
          </div>
        </div>
      </div>

      {/* Numeric Telemetries */}
      <div style={{ display: 'flex', flexDirection: 'column', gap: '10px' }}>
        {/* Symbol Count */}
        <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', padding: '8px 12px', background: 'rgba(6, 182, 212, 0.02)', borderLeft: '3px solid #06b6d4' }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: '8px', fontSize: '0.75rem', color: '#e0f2fe' }}>
            <Database size={14} style={{ color: '#06b6d4' }} />
            <span>INDEXED SYMBOLS</span>
          </div>
          <span style={{ fontFamily: 'monospace', fontSize: '0.85rem', fontWeight: 'bold', color: '#06b6d4' }}>{totalSymbols}</span>
        </div>

        {/* Edge Count */}
        <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', padding: '8px 12px', background: 'rgba(6, 182, 212, 0.02)', borderLeft: '3px solid #f97316' }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: '8px', fontSize: '0.75rem', color: '#e0f2fe' }}>
            <Network size={14} style={{ color: '#f97316' }} />
            <span>RESOLVED EDGES</span>
          </div>
          <span style={{ fontFamily: 'monospace', fontSize: '0.85rem', fontWeight: 'bold', color: '#f97316' }}>{totalEdges}</span>
        </div>

        {/* Index Processing Load */}
        <div style={{ display: 'flex', flexDirection: 'column', gap: '4px', padding: '8px 12px', background: 'rgba(6, 182, 212, 0.02)' }}>
          <div style={{ display: 'flex', justifyContent: 'space-between', fontSize: '0.7rem', color: '#64748b' }}>
            <span>COMPLEXITY DENSITY</span>
            <span style={{ fontFamily: 'monospace', color: '#06b6d4' }}>{loadPercentage}%</span>
          </div>
          <div style={{ width: '100%', height: '4px', background: 'rgba(255,255,255,0.05)', borderRadius: '2px', overflow: 'hidden' }}>
            <div style={{ width: `${loadPercentage}%`, height: '100%', background: 'var(--neon-cyan)', boxShadow: '0 0 8px var(--neon-cyan)', transition: 'width 0.5s ease-in-out' }}></div>
          </div>
        </div>

        {/* Memory Footprint */}
        <div style={{ display: 'flex', flexDirection: 'column', gap: '4px', padding: '8px 12px', background: 'rgba(6, 182, 212, 0.02)' }}>
          <div style={{ display: 'flex', justifyContent: 'space-between', fontSize: '0.7rem', color: '#64748b' }}>
            <span>MEMORY ALLOCATION</span>
            <span style={{ fontFamily: 'monospace', color: '#f97316' }}>{memUsage} MB</span>
          </div>
          <div style={{ width: '100%', height: '4px', background: 'rgba(255,255,255,0.05)', borderRadius: '2px', overflow: 'hidden' }}>
            <div style={{ width: `${memUsage - 20}%`, height: '100%', background: 'var(--neon-orange)', boxShadow: '0 0 8px var(--neon-orange)', transition: 'width 0.5s ease-in-out' }}></div>
          </div>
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
