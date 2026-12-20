import { useText } from './language'
import { useLayoutEffect, useRef, useState } from 'react'
import { Minus, Plus, Scan, Map as MapIcon, ArrowDownRight } from 'lucide-react'
import { icons, type Placed, type Graph as Diagram, type Edge } from './model'

const W = 244,
  H = 70
function route(a: Placed, b: Placed, kind?: string) {
  const dx = b.x - a.x,
    dy = b.y - a.y,
    sx = Math.sign(dx),
    sy = Math.sign(dy)
  const x = a.x,
    y = a.y
  if (kind === 'return') {
    const end = x - W / 2
    return {
      d: `M${end} ${y} h-42 q-12 0 -12 -12 V${b.y + 12} q0 -12 12 -12 H${end}`,
      lx: end - 54,
      ly: (y + b.y) / 2,
    }
  }
  if (kind === 'loop') {
    const r = x + W / 2
    return {
      d: `M${r} ${y + 14} h41 q13 0 13 -13 v-49 q0 -13 -13 -13 h-92 q-13 0 -13 13 v13`,
      lx: r + 84,
      ly: y - 22,
    }
  }
  if (!dy) {
    return { d: `M${x + (sx * W) / 2} ${y} H${b.x - (sx * W) / 2}`, lx: (x + b.x) / 2, ly: y - 14 }
  }
  const start = y + (sy * H) / 2,
    end = b.y - (sy * H) / 2,
    mid = (start + end) / 2
  if (kind === 'bypass') {
    return { d: `M${x} ${start} v79 c16 0 16 20 0 20 V${end}`, lx: x + 28, ly: y + 87 }
  }
  if (!dx) return { d: `M${x} ${start} V${end}`, lx: x + 14, ly: mid, side: true }
  if (kind === 'elbow') {
    return {
      d: `M${x + W / 2} ${y} h28 q14 0 14 14 v${dy - 28} q0 14 14 14 H${b.x - W / 2}`,
      lx: x + W / 2 + 42,
      ly: y + dy / 2,
    }
  }
  const turn = 13 * sx
  return {
    d: `M${x} ${start} V${mid - 13 * sy} q0 ${13 * sy} ${turn} ${13 * sy} H${b.x - turn} q${turn} 0 ${turn} ${13 * sy} V${end}`,
    lx: (x + b.x) / 2,
    ly: mid,
  }
}

function related(g: Diagram, id: string) {
  const seen = new Set([id])
  for (const reverse of [true, false]) {
    const pending = [id],
      walked = new Set([id])
    while (pending.length) {
      const cur = pending.pop()
      for (const [a, b] of g.edges) {
        const [from, to] = reverse ? [b, a] : [a, b]
        if (from === cur && !walked.has(to)) {
          walked.add(to)
          seen.add(to)
          pending.push(to)
        }
      }
    }
  }
  return seen
}
type Camera = { x: number; y: number; scale: number }
type Props = {
  drill: (n: Placed) => void
  canDrill: (n: Placed) => boolean
  g: Diagram
  selected: string
  pick: (n: Placed) => void
  focus: boolean
  tour: boolean
}
export default function Graph({ drill, canDrill, g, selected, pick, focus, tour }: Props) {
  const text = useText()
  const ref = useRef<HTMLDivElement>(null)
  const drag = useRef<{ x: number; y: number; id: number } | null>(null)
  const [size, setSize] = useState({ w: 1, h: 1 })
  const [mini, setMini] = useState(true)
  const [cam, setCam] = useState<Camera | null>(null)
  const [dragging, startDrag] = useState(false)
  const { nodes, edges } = g
  const backMargin = edges.some((e) => e[3] === 'return') ? 93 : 0
  const left = Math.min(...nodes.map((n) => n.x)) - W / 2 - backMargin
  const top = Math.min(...nodes.map((n) => n.y)) - H / 2
  const width =
    Math.max(
      ...nodes.map((n) => n.x + (edges.some((e) => e[0] === n.id && e[3] === 'loop') ? 130 : 0)),
    ) +
    W / 2 -
    left
  const height = Math.max(...nodes.map((n) => n.y)) + H / 2 - top
  // Keep the bottom row clear of the controls, including with both sidebars open.
  const bottomRow = nodes.filter((n) => n.y === top + height - H / 2)
  const clearTools = bottomRow.some((n) => Math.abs(n.x - left - width / 2) > 50) || size.w < 740
  const canShowMini = size.w > 530 && size.h >= 460
  const showMini = mini && canShowMini
  const footer = size.h < 300 ? 0 : clearTools ? (showMini ? 88 : 56) : 12
  const gap = size.w < 530 || size.h < 520 ? 16 : 46
  const fit = Math.max(0.1, Math.min(1.22, (size.w - gap) / width, (size.h - footer - gap) / height))
  const { x, y, scale } = cam ?? {
    x: left + width / 2,
    y: top + height / 2 + footer / (2 * fit),
    scale: fit,
  }
  const tx = size.w / 2 - x * scale,
    ty = size.h / 2 - y * scale
  const connected = related(g, selected)
  const byId = Object.fromEntries(nodes.map((n) => [n.id, n]))
  function zoom(factor: number, px = 0, py = 0) {
    const next = Math.max(0.28, Math.min(scale * factor, 2.6))
    setCam({ scale: next, x: x + px * (1 / scale - 1 / next), y: y + py * (1 / scale - 1 / next) })
  }
  useLayoutEffect(() => {
    const observer = new ResizeObserver(([e]) =>
      setSize({ w: e.contentRect.width, h: e.contentRect.height }),
    )
    observer.observe(ref.current!)
    return () => observer.disconnect()
  }, [])
  useLayoutEffect(() => {
    const el = ref.current!
    const wheel = (e: WheelEvent) => {
      e.preventDefault()
      const r = el.getBoundingClientRect()
      zoom(
        Math.exp(-Math.max(-150, Math.min(150, e.deltaY)) * 0.0018),
        e.clientX - r.left - size.w / 2,
        e.clientY - r.top - size.h / 2,
      )
    }
    el.addEventListener('wheel', wheel, { passive: false })
    return () => el.removeEventListener('wheel', wheel)
  })
  useLayoutEffect(() => {
    const n = byId[selected]
    if (
      n &&
      cam &&
      (tour ||
        Math.abs(n.x - x) * scale > size.w / 2 - 30 ||
        Math.abs(n.y - y) * scale > size.h / 2 - 30)
    ) {
      setCam({ x: n.x, y: n.y, scale })
    }
  }, [selected])
  function edge([from, to, label, kind]: Edge, i: number) {
    const active = focus
      ? connected.has(from) && connected.has(to)
      : selected === from || selected === to
    const { d, lx, ly, side } = route(byId[from], byId[to], kind)
    const dim = focus && (!connected.has(from) || !connected.has(to))
    const tint = active ? 'accent' : 'normal'
    return (
      <g key={i} className={tint} opacity={dim ? 0.15 : 1}>
        <path
          d={d}
          fill="none"
          strokeDasharray={kind === 'dash' || kind === 'bypass' ? '5 5' : undefined}
          markerEnd={'url(#' + tint + ')'}
        />
        {label && (
          <text x={lx} y={ly + 4} textAnchor={side ? 'start' : 'middle'}>
            {text(label)}
          </text>
        )}
      </g>
    )
  }
  const pad = 30
  return (
    <div className="graph-wrap">
      <div
        ref={ref}
        className={'canvas ' + (dragging ? 'dragging' : '')}
        style={{ backgroundPosition: tx + 'px ' + ty + 'px' }}
        onPointerDown={(e) => {
          if (e.button !== 0 || (e.target as Element).closest('button')) return
          e.currentTarget.setPointerCapture(e.pointerId)
          drag.current = { x: e.clientX + x * scale, y: e.clientY + y * scale, id: e.pointerId }
          startDrag(true)
        }}
        onPointerMove={(e) => {
          const d = drag.current
          if (d && d.id === e.pointerId)
            setCam({ x: (d.x - e.clientX) / scale, y: (d.y - e.clientY) / scale, scale })
        }}
        onLostPointerCapture={() => {
          drag.current = null
          startDrag(false)
        }}
      >
        <div className="plane" style={{ transform: `translate(${tx}px,${ty}px) scale(${scale})` }}>
          <svg width="1" height="1" className="edges">
            <defs>
              {['normal', 'accent'].map((k) => (
                <marker
                  key={k}
                  id={k}
                  viewBox="0 0 10 10"
                  refX="9"
                  refY="5"
                  markerWidth="7"
                  markerHeight="7"
                  orient="auto-start-reverse"
                >
                  <path d="M1 1 L9 5 L1 9 Z" fill={k === 'normal' ? 'var(--line)' : 'var(--accent)'} />
                </marker>
              ))}
            </defs>
            {edges.map(edge)}
          </svg>
          {nodes.map((n) => {
            const Icon = icons[n.icon]
            return (
              <button
                key={n.id}
                className={
                  'node ' +
                  (canDrill(n) ? 'expandable ' : '') +
                  n.color +
                  (selected === n.id ? ' selected' : '') +
                  (focus && !connected.has(n.id) ? ' dim' : '')
                }
                aria-pressed={selected === n.id}
                title={canDrill(n) ? text(['Explore this step', '展开内部流程']) : text(n.title)}
                onClick={() => (canDrill(n) && !tour ? drill(n) : pick(n))}
                style={{ left: n.x - W / 2, top: n.y - H / 2, width: W, height: H }}
              >
                <span className="glyph">
                  <Icon size={21} />
                </span>
                <span>
                  <strong style={{ fontSize: text(n.title).length > 20 ? 13 : 15 }}>
                    {text(n.title)}
                  </strong>
                  {n.role === 'Function' || n.role === 'Operation' ? (
                    <code style={text(n.caption).length > 22 ? { fontSize: 11 } : undefined}>
                      {text(n.caption)}
                    </code>
                  ) : (
                    <span className="node-meaning">{text(n.caption)}</span>
                  )}
                </span>
                {canDrill(n) && (
                  <span className="expand-node">
                    <ArrowDownRight size={13} />
                  </span>
                )}
              </button>
            )
          })}
        </div>
      </div>
      <div className="zoom controls">
        <button title={text(['Zoom out', '缩小'])} onClick={() => zoom(1 / 1.18)}>
          <Minus />
        </button>
        <button
          title={text(['Reset to 100%', '恢复到 100%'])}
          className="percent"
          onClick={() => zoom(1 / scale)}
        >
          {Math.round(scale * 100)}%
        </button>
        <button title={text(['Zoom in', '放大'])} onClick={() => zoom(1.18)}>
          <Plus />
        </button>
        <i />
        <button title={text(['Fit to canvas', '适应画布'])} onClick={() => setCam(null)}>
          <Scan />
        </button>
        {canShowMini && (
          <button
            title={text(['Toggle minimap', '显示或隐藏缩略图'])}
            className={mini ? 'on' : ''}
            onClick={() => setMini(!mini)}
          >
            <MapIcon />
          </button>
        )}
      </div>
      {showMini && (
        <svg
          className="minimap"
          viewBox={`${left - pad} ${top - pad} ${width + pad * 2} ${height + pad * 2}`}
          onClick={(e) => {
            const p = new DOMPoint(e.clientX, e.clientY).matrixTransform(
              e.currentTarget.getScreenCTM()!.inverse(),
            )
            setCam({ x: p.x, y: p.y, scale })
          }}
        >
          {edges.map(([a, b], i) => (
            <line
              key={i}
              x1={byId[a].x}
              y1={byId[a].y}
              x2={byId[b].x}
              y2={byId[b].y}
              stroke="var(--line)"
              strokeWidth={7}
            />
          ))}
          {nodes.map((n) => (
            <rect
              key={n.id}
              className={n.color}
              x={n.x - W / 2}
              y={n.y - H / 2}
              width={W}
              height={H}
              rx="12"
              fill="var(--tone)"
              opacity={selected === n.id ? 1 : 0.42}
            />
          ))}
          <rect
            x={x - size.w / scale / 2}
            y={y - size.h / scale / 2}
            width={size.w / scale}
            height={size.h / scale}
            stroke="var(--accent)"
            strokeWidth={6}
            fill="var(--selected)"
            fillOpacity=".12"
          />
        </svg>
      )}
    </div>
  )
}
