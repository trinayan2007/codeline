import React from 'react';
import { RotateCcw } from 'lucide-react';

interface LogEntry {
  id: string;
  message: string;
  timestamp: string;
  type: 'info' | 'success' | 'warning' | 'error';
}

interface TransactionLogsProps {
  logs: LogEntry[];
  onUndo: () => Promise<void>;
  undoAvailable: boolean;
  isConnected: boolean;
}

export const TransactionLogs: React.FC<TransactionLogsProps> = ({ logs, onUndo, undoAvailable, isConnected }) => {
  const getLogLineClass = (type: string) => {
    switch (type) {
      case 'success': return 'hud-terminal-line success';
      case 'warning': return 'hud-terminal-line warning';
      case 'error': return 'hud-terminal-line error';
      default: return 'hud-terminal-line';
    }
  };

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: '12px', height: '100%', overflow: 'hidden' }}>
      {/* HUD Telemetry Connection & Undo Panel */}
      <div 
        style={{
          display: 'flex',
          justifyContent: 'space-between',
          alignItems: 'center',
          padding: '10px 12px',
          background: 'rgba(3, 7, 18, 0.6)',
          border: '1px solid rgba(6, 182, 212, 0.15)',
          borderRadius: '2px'
        }}
      >
        <div style={{ display: 'flex', alignItems: 'center', gap: '8px' }}>
          <div 
            style={{
              width: '8px',
              height: '8px',
              borderRadius: '50%',
              backgroundColor: isConnected ? 'var(--neon-green)' : 'var(--neon-red)',
              boxShadow: isConnected ? '0 0 8px var(--neon-green)' : 'none'
            }}
          />
          <span style={{ fontSize: '0.72rem', fontWeight: 'bold', color: '#fff', fontFamily: 'var(--font-hud)', letterSpacing: '1px' }}>
            {isConnected ? 'SATELLITE SYNC OK' : 'LINK DISRUPTED'}
          </span>
        </div>
        
        <button
          className="hud-btn hud-btn-secondary"
          onClick={onUndo}
          disabled={!undoAvailable}
          style={{
            padding: '4px 10px',
            fontSize: '0.7rem',
            opacity: undoAvailable ? 1 : 0.4,
            cursor: undoAvailable ? 'pointer' : 'not-allowed'
          }}
          title={undoAvailable ? 'Rollback transaction' : 'No changes to rollback'}
        >
          <RotateCcw size={12} />
          <span>Rollback</span>
        </button>
      </div>

      {/* Terminal logs list */}
      <div 
        style={{ 
          display: 'flex', 
          justifyContent: 'space-between', 
          fontSize: '0.72rem', 
          color: 'var(--text-secondary)', 
          borderBottom: '1px solid rgba(6, 182, 212, 0.15)', 
          paddingBottom: '6px', 
          marginTop: '4px',
          fontFamily: 'var(--font-hud)',
          letterSpacing: '1px'
        }}
      >
        <span>TRANSACTION TERMINAL LOGS</span>
        <span>{logs.length} ACTIONS</span>
      </div>

      <div className="hud-terminal">
        {logs.length === 0 ? (
          <div style={{ color: 'var(--text-muted)', fontSize: '0.72rem', textAlign: 'center', padding: '12px', fontStyle: 'italic' }}>
            &gt; SYSTEM IDLE. NO TRANSACTIONS DETECTED.
          </div>
        ) : (
          logs.map((log) => (
            <div 
              key={log.id} 
              className={getLogLineClass(log.type)}
            >
              <span style={{ color: '#64748b', marginRight: '6px' }}>[{log.timestamp}]</span>
              <span>&gt; {log.message}</span>
            </div>
          ))
        )}
      </div>
    </div>
  );
};
export default TransactionLogs;
