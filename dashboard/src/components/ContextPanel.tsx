import React from 'react';
import { ArrowUpRight, ArrowDownLeft, Network, ShieldCheck } from 'lucide-react';

interface RelatedSymbol {
  id: string;
  relation: string;
  confidence: number;
  signature: string;
}

interface ContextView {
  id: string;
  kind: string;
  file: string;
  lines: string;
  signature: string;
  content_hash: string;
  related: RelatedSymbol[];
}

interface ContextPanelProps {
  context: ContextView | null;
  onSelectSymbol: (symbolId: string) => void;
}

export const ContextPanel: React.FC<ContextPanelProps> = ({ context, onSelectSymbol }) => {
  if (!context) {
    return (
      <div style={{ color: '#64748b', fontSize: '0.85rem', textAlign: 'center', padding: '20px' }}>
        Select a symbol to view relationships.
      </div>
    );
  }

  // Helper to group related relations
  const groupedRelations = context.related.reduce((acc, rel) => {
    if (!acc[rel.relation]) {
      acc[rel.relation] = [];
    }
    acc[rel.relation].push(rel);
    return acc;
  }, {} as Record<string, RelatedSymbol[]>);

  const getRelationTitle = (relation: string) => {
    switch (relation) {
      case 'calls': return 'Callees (Outgoing Calls)';
      case 'called_by': return 'Callers (Incoming Calls)';
      case 'extends': return 'Extends / Base Class';
      case 'extended_by': return 'Extended By / Subclasses';
      case 'overrides': return 'Overrides Base Method';
      case 'overridden_by': return 'Overridden By';
      case 'contains': return 'Contains / Child Symbols';
      case 'member_of': return 'Member of Class';
      default: return relation.replace('_', ' ');
    }
  };

  const getRelationIcon = (relation: string) => {
    switch (relation) {
      case 'calls': return <ArrowUpRight size={14} style={{ color: '#10b981' }} />;
      case 'called_by': return <ArrowDownLeft size={14} style={{ color: '#8b5cf6' }} />;
      case 'extends':
      case 'extended_by': return <Network size={14} style={{ color: '#f59e0b' }} />;
      default: return <ShieldCheck size={14} style={{ color: '#64748b' }} />;
    }
  };

  const getConfidenceClass = (conf: number) => {
    if (conf >= 0.85) return 'conf-high';
    if (conf >= 0.60) return 'conf-mid';
    return 'conf-low';
  };

  const relationsKeys = Object.keys(groupedRelations).sort();

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: '16px' }}>
      {/* Symbol Header Summary */}
      <div style={{ padding: '12px', background: 'rgba(255,255,255,0.02)', borderRadius: '8px', border: '1px solid rgba(255,255,255,0.05)' }}>
        <div style={{ fontSize: '0.75rem', color: '#64748b', fontWeight: 'bold', textTransform: 'uppercase', marginBottom: '4px' }}>
          Active Signature
        </div>
        <div style={{ fontFamily: 'monospace', fontSize: '0.85rem', color: '#10b981', fontWeight: 600, wordBreak: 'break-all' }}>
          {context.signature}
        </div>
      </div>

      {/* Grouped Lists */}
      <div>
        {relationsKeys.length === 0 ? (
          <div style={{ color: '#64748b', fontSize: '0.8rem', fontStyle: 'italic', textAlign: 'center', padding: '10px' }}>
            No registered semantic relations.
          </div>
        ) : (
          relationsKeys.map((relKey) => {
            const list = groupedRelations[relKey];
            return (
              <div key={relKey} style={{ marginBottom: '14px' }}>
                <div style={{ display: 'flex', alignItems: 'center', gap: '6px', fontSize: '0.75rem', fontWeight: 600, color: '#f1f5f9', marginBottom: '8px', borderBottom: '1px solid rgba(255,255,255,0.05)', paddingBottom: '4px' }}>
                  {getRelationIcon(relKey)}
                  <span>{getRelationTitle(relKey)}</span>
                  <span style={{ fontSize: '0.7rem', color: '#64748b', marginLeft: 'auto' }}>
                    {list.length}
                  </span>
                </div>
                
                <div style={{ display: 'flex', flexDirection: 'column', gap: '6px' }}>
                  {list.map((item) => (
                    <div key={item.id} className="relation-item">
                      <div 
                        className="relation-id" 
                        onClick={() => onSelectSymbol(item.id)}
                        title={item.id}
                      >
                        {item.id.split('#').pop()}
                      </div>
                      <div className="relation-meta">
                        <span style={{ fontStyle: 'italic', maxWidth: '200px', overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' }}>
                          {item.signature}
                        </span>
                        <span className={`confidence-badge ${getConfidenceClass(item.confidence)}`}>
                          {(item.confidence * 100).toFixed(0)}%
                        </span>
                      </div>
                    </div>
                  ))}
                </div>
              </div>
            );
          })
        )}
      </div>
    </div>
  );
};
