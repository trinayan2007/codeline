import React, { useState, useEffect, useRef } from 'react';
import { } from 'lucide-react';

interface SearchHit {
  id: string;
  kind: string;
  signature: string;
  file: string;
  line: number;
}

interface SearchBarProps {
  onSelectSymbol: (symbolId: string) => void;
  callRpc: (method: string, params: any) => Promise<any>;
}

export const SearchBar: React.FC<SearchBarProps> = ({ onSelectSymbol, callRpc }) => {
  const [query, setQuery] = useState('');
  const [results, setResults] = useState<SearchHit[]>([]);
  const [showDropdown, setShowDropdown] = useState(false);
  const dropdownRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const handleClickOutside = (event: MouseEvent) => {
      if (dropdownRef.current && !dropdownRef.current.contains(event.target as Node)) {
        setShowDropdown(false);
      }
    };
    document.addEventListener('mousedown', handleClickOutside);
    return () => document.removeEventListener('mousedown', handleClickOutside);
  }, []);

  useEffect(() => {
    if (query.trim().length === 0) {
      setResults([]);
      return;
    }

    const delayDebounce = setTimeout(async () => {
      try {
        const response = await callRpc('search', { query: query.trim(), limit: 10 });
        if (response) {
          const hits: SearchHit[] = JSON.parse(response);
          setResults(hits);
          setShowDropdown(true);
        }
      } catch (err) {
        console.error('Search failed:', err);
      }
    }, 200);

    return () => clearTimeout(delayDebounce);
  }, [query, callRpc]);

  return (
    <div style={{ position: 'relative' }} ref={dropdownRef}>
      <div style={{ display: 'flex', alignItems: 'center', borderBottom: '2px solid var(--neon-cyan)', paddingBottom: '6px', background: 'rgba(3, 7, 18, 0.6)' }}>
        <span style={{ color: 'var(--neon-cyan)', fontFamily: 'var(--font-mono)', marginRight: '10px', fontSize: '1rem', fontWeight: 800 }}>&gt;_</span>
        <input
          type="text"
          style={{ 
            background: 'transparent', 
            border: 'none', 
            color: 'var(--neon-cyan)', 
            fontFamily: 'var(--font-mono)', 
            fontSize: '0.8rem',
            width: '100%',
            outline: 'none',
            textTransform: 'uppercase',
            letterSpacing: '1px'
          }}
          placeholder="[ ENTER QUERY... ]"
          value={query}
          onChange={(e) => {
            setQuery(e.target.value);
            setShowDropdown(true);
          }}
          onFocus={() => setShowDropdown(true)}
        />
      </div>
      
      {showDropdown && results.length > 0 && (
        <div 
          style={{
            position: 'absolute',
            top: '100%',
            left: 0,
            width: '100%',
            backgroundColor: 'rgba(3, 7, 18, 0.95)',
            border: '1px solid var(--neon-cyan)',
            borderTop: 'none',
            marginTop: '0px',
            zIndex: 1000,
            maxHeight: '300px',
            overflowY: 'auto',
            boxShadow: 'var(--glow-cyan)'
          }}
        >
          {results.map((hit) => (
            <div
              key={hit.id}
              onClick={() => {
                onSelectSymbol(hit.id);
                setShowDropdown(false);
                setQuery('');
              }}
              style={{
                padding: '8px 12px',
                cursor: 'pointer',
                borderBottom: '1px solid rgba(255,255,255,0.05)',
                transition: 'background 0.2s'
              }}
              onMouseEnter={(e) => (e.currentTarget.style.backgroundColor = 'rgba(255,255,255,0.05)')}
              onMouseLeave={(e) => (e.currentTarget.style.backgroundColor = 'transparent')}
            >
              <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center' }}>
                <span style={{ fontSize: '0.85rem', fontWeight: 600, color: '#f1f5f9' }}>{hit.signature}</span>
                <span className={`symbol-tag tag-${hit.kind.toLowerCase()}`}>{hit.kind}</span>
              </div>
              <div style={{ fontSize: '0.7rem', color: '#64748b', marginTop: '2px', fontFamily: 'monospace' }}>
                {hit.file}:{hit.line}
              </div>
            </div>
          ))}
        </div>
      )}
    </div>
  );
};
