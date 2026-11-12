import React, { useEffect, useRef } from 'react';
import { DataSet } from 'vis-data';
import { Network } from 'vis-network';
import type { Edge as VisEdge, Node as VisNode } from 'vis-network';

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

interface GraphViewProps {
  nodes: RichSymbol[];
  edges: RichEdge[];
  activeSymbol: string | null;
  onSelectSymbol: (symbolId: string) => void;
}

export const GraphView: React.FC<GraphViewProps> = ({ nodes, edges, activeSymbol, onSelectSymbol }) => {
  const containerRef = useRef<HTMLDivElement>(null);
  const networkRef = useRef<Network | null>(null);

  useEffect(() => {
    if (!containerRef.current) return;

    // J.A.R.V.I.S. Hologram palette (highly transparent glowing nodes)
    const getColor = (kind: string, isActive: boolean) => {
      if (isActive) {
        return {
          background: 'rgba(6, 182, 212, 0.3)',
          border: '#06b6d4',
          glowColor: 'rgba(6, 182, 212, 0.6)'
        };
      }
      switch (kind.toLowerCase()) {
        case 'class': 
          return {
            background: 'transparent',
            border: 'rgba(255, 255, 255, 0.4)',
            glowColor: 'rgba(255, 255, 255, 0.1)'
          };
        case 'method':
          return {
            background: 'transparent',
            border: 'rgba(255, 255, 255, 0.2)',
            glowColor: 'transparent'
          };
        case 'function':
          return {
            background: 'transparent',
            border: 'rgba(255, 255, 255, 0.2)',
            glowColor: 'transparent'
          };
        case 'struct':
          return {
            background: 'transparent',
            border: 'rgba(234, 179, 8, 0.4)', // gold for structs
            glowColor: 'rgba(234, 179, 8, 0.1)'
          };
        default:
          return {
            background: 'transparent',
            border: 'rgba(255, 255, 255, 0.1)',
            glowColor: 'transparent'
          };
      }
    };

    const visNodesList: VisNode[] = nodes.map(n => {
      const isActive = n.id === activeSymbol;
      const color = getColor(n.kind, isActive);
      return {
        id: n.id,
        label: `[${n.kind.toUpperCase()}]\n${n.name}`,
        title: `Type: ${n.kind}\nID: ${n.id}\nFile: ${n.file}`,
        shape: 'box',
        margin: { top: 12, right: 16, bottom: 12, left: 16 },
        font: { 
          color: isActive ? '#ffffff' : '#38bdf8', 
          size: 11, 
          face: 'JetBrains Mono, Courier New, monospace' 
        },
        borderWidth: isActive ? 2 : 1,
        color: {
          background: color.background,
          border: color.border,
          highlight: {
            background: 'rgba(255, 255, 255, 0.1)',
            border: '#ffffff'
          },
          hover: {
            background: 'rgba(255, 255, 255, 0.05)',
            border: '#ffffff'
          }
        },
        shadow: {
          enabled: true,
          color: color.glowColor,
          size: isActive ? 20 : 10,
          x: 0,
          y: 0
        }
      };
    });

    const visEdgesList: VisEdge[] = edges.map(e => {
      const isCall = e.kind.toLowerCase() === 'calls';
      const isInherit = e.kind.toLowerCase() === 'extends' || e.kind.toLowerCase() === 'implements';
      const isOverride = e.kind.toLowerCase() === 'overrides';

      // Every edge here is certain — resolve.rs refuses anything ambiguous
      // rather than emitting a low-confidence guess — so there's no
      // reliability spectrum left to encode in color/width/label.
      let color = 'rgba(255, 255, 255, 0.08)';
      let dashes = false;
      if (isInherit) color = 'rgba(234, 179, 8, 0.3)'; // faint gold
      else if (isOverride) {
        color = 'rgba(234, 179, 8, 0.6)'; // bright gold
        dashes = true;
      }

      return {
        from: e.from,
        to: e.to,
        label: e.kind.toLowerCase(),
        font: { color: 'rgba(255,255,255,0.3)', size: 8, align: 'top', face: 'JetBrains Mono' },
        arrows: 'to',
        color: { color, highlight: '#ffffff', hover: 'rgba(255, 255, 255, 0.4)' },
        dashes,
        width: isCall ? 0.75 : 0.5
      };
    });

    const data = {
      nodes: new DataSet(visNodesList),
      edges: new DataSet(visEdgesList)
    };

    const options = {
      physics: {
        enabled: true,
        solver: 'forceAtlas2Based',
        forceAtlas2Based: {
          gravitationalConstant: -120,
          centralGravity: 0.01,
          springLength: 200,
          springConstant: 0.04
        },
        stabilization: {
          iterations: 150,
          updateInterval: 25
        }
      },
      interaction: {
        hover: true,
        tooltipDelay: 200,
        selectable: true,
        selectConnectedEdges: false
      }
    };

    const network = new Network(containerRef.current, data, options);
    networkRef.current = network;

    network.on('click', (params) => {
      if (params.nodes.length > 0) {
        const clickedNodeId = params.nodes[0];
        onSelectSymbol(clickedNodeId);
      }
    });

    return () => {
      if (networkRef.current) {
        networkRef.current.destroy();
        networkRef.current = null;
      }
    };
  }, [nodes, edges, activeSymbol, onSelectSymbol]);

  // Center/focus on the active node when it changes
  useEffect(() => {
    if (networkRef.current && activeSymbol) {
      try {
        networkRef.current.selectNodes([activeSymbol]);
        networkRef.current.focus(activeSymbol, {
          scale: 1.0,
          animation: {
            duration: 600,
            easingFunction: 'easeInOutQuad'
          }
        });
      } catch (err) {
        // Node might not be in the current graph view slice (which is fine)
      }
    }
  }, [activeSymbol]);

  return (
    <div style={{ width: '100%', height: '100%', position: 'absolute', top: 0, left: 0 }} ref={containerRef}>
      <div style={{ color: '#0284c7', fontFamily: 'Orbitron', fontSize: '0.65rem', position: 'absolute', bottom: '16px', right: '16px', zIndex: 10, letterSpacing: '1px' }}>
        DRAG TO PAN · SCROLL TO ZOOM · NODE SELECT DETECTED
      </div>
    </div>
  );
};
export default GraphView;
