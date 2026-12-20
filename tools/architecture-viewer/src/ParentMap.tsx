import { useText } from './language'
import { ArrowUpLeft, X } from 'lucide-react'
import type { Graph } from './model'

export function ParentMap({
  graph,
  current,
  visit,
  close,
}: {
  graph: Graph
  current: string
  visit: (id: string) => void
  close: () => void
}) {
  const text = useText()
  const xs = graph.nodes.map((n) => n.x),
    ys = graph.nodes.map((n) => n.y)
  const left = Math.min(...xs),
    width = Math.max(...xs) - left
  const pos = Object.fromEntries(
    graph.nodes.map((n) => [
      n.id,
      { x: width ? 72 + ((n.x - left) * 160) / width : 152, y: 20 + n.y * 0.45 },
    ]),
  )
  const height = Math.max(...ys) * 0.45 + 40
  return (
    <div className="parent-map">
      <div>
        <button onClick={() => visit(current)}>
          <ArrowUpLeft size={15} />
          {text(['Return to parent', '返回上层流程'])}
        </button>
        <button className="icon" onClick={close} title={text(['Close', '关闭'])}>
          <X />
        </button>
      </div>
      <div className="map-body" style={{ height }}>
        <svg width="304" height={height} aria-hidden="true">
          {graph.edges.map(([a, b, , kind], i) => {
            const from = pos[a],
              to = pos[b]
            if (a === b || kind === 'return') return null
            const mid = (from.y + to.y) / 2
            return (
              <path
                key={i}
                d={`M${from.x} ${from.y} V${mid} H${to.x} V${to.y}`}
                fill="none"
                stroke="var(--line)"
                strokeWidth="1.25"
              />
            )
          })}
        </svg>
        {graph.nodes.map((n) => (
          <button
            key={n.id}
            title={text(n.title)}
            className={n.id === current ? 'here-now' : ''}
            style={{ top: pos[n.id].y, left: pos[n.id].x }}
            onClick={() => visit(n.id)}
          >
            {text(n.title)}
          </button>
        ))}
      </div>
    </div>
  )
}
