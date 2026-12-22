import { useMemo, useState } from 'react'
import {
  ArrowDownRight,
  ArrowRight,
  ArrowUpRight,
  Box,
  Check,
  ChevronDown,
  ChevronRight,
  Copy,
  GitBranch,
  Layers,
  Route,
  Search,
  Workflow,
} from 'lucide-react'
import { useText } from './language'
import { data, shortCrate, STAGE_META, type CallSpineNode, type TransformEdge } from './types'

export function CopyLoc({ path, line }: { path: string; line?: number }) {
  const [copied, setCopied] = useState(false)
  const loc = line ? `${path}:${line}` : path
  return (
    <button
      type="button"
      className="copy-loc"
      title={loc}
      onClick={async () => {
        try {
          await navigator.clipboard.writeText(loc)
          setCopied(true)
          setTimeout(() => setCopied(false), 1400)
        } catch {
          // Clipboard may be unavailable on file://
        }
      }}
    >
      <code>{loc}</code>
      {copied ? <Check size={12} /> : <Copy size={12} />}
    </button>
  )
}

function SpineTreeNode({
  node,
  depth,
  defaultOpenDepth,
  openType,
  typeLookup,
}: {
  node: CallSpineNode
  depth: number
  defaultOpenDepth: number
  openType: (id: string) => void
  typeLookup: Map<string, string>
}) {
  const [open, setOpen] = useState(depth < defaultOpenDepth)
  const hasKids = node.children.length > 0
  const st = STAGE_META[node.stage] ?? STAGE_META.other
  const ownerName = node.display.includes('::') ? node.display.split('::')[0] : ''
  const ownerTypeId = ownerName ? typeLookup.get(`${node.crate}::${ownerName}`) : undefined

  return (
    <div className={'spine-node depth-' + Math.min(depth, 4)}>
      <div className="spine-row">
        {hasKids ? (
          <button
            type="button"
            className="spine-toggle"
            onClick={() => setOpen(!open)}
            aria-expanded={open}
          >
            {open ? <ChevronDown size={15} /> : <ChevronRight size={15} />}
          </button>
        ) : (
          <span className="spine-leaf-dot" />
        )}
        <span className={'stage-pill ' + st.color}>{shortCrate(node.crate)}</span>
        <code className="spine-fn">{node.display}()</code>
        <span className="vis-pill">{node.loc}L</span>
        {node.repeated && <span className="badge-info">↻</span>}
        {ownerTypeId && (
          <button
            type="button"
            className="ref-pill"
            onClick={() => openType(ownerTypeId)}
            title={`Inspect ${ownerName}`}
          >
            {ownerName} ↗
          </button>
        )}
        <div className="spine-loc">
          <CopyLoc path={node.path} line={node.line} />
        </div>
      </div>
      {node.doc && <p className="spine-doc">{node.doc}</p>}
      {hasKids && open && (
        <div className="spine-children">
          {node.children.map((child, idx) => (
            <SpineTreeNode
              key={`${child.id}:${idx}`}
              node={child}
              depth={depth + 1}
              defaultOpenDepth={defaultOpenDepth}
              openType={openType}
              typeLookup={typeLookup}
            />
          ))}
        </div>
      )}
    </div>
  )
}

export function PipelineView({ openType }: { openType: (id: string) => void }) {
  const t = useText()
  const [mode, setMode] = useState<'spines' | 'types'>('spines')
  const [spineId, setSpineId] = useState<string>(data.pipeline.spines[0]?.id ?? 'source')
  const [expandDepth, setExpandDepth] = useState(3)

  const defaultId = useMemo(() => {
    const preferred = ['PreparedFunc', 'VerifiedCompactProgram', 'MirModule', 'ProgramImage', 'CompactProgram']
    for (const nm of preferred) {
      for (const st of data.pipeline.stages) {
        const hit = st.types.find((tid) => data.types[tid]?.name === nm)
        if (hit) return hit
      }
    }
    return data.pipeline.stages.flatMap((s) => s.types)[0] ?? ''
  }, [])

  const [selectedId, setSelectedId] = useState<string>(defaultId)
  const [stageFilter, setStageFilter] = useState<string>('all')
  const [query, setQuery] = useState('')

  const typeLookup = useMemo(() => {
    const map = new Map<string, string>()
    for (const item of Object.values(data.types)) {
      map.set(`${item.crate}::${item.name}`, item.id)
    }
    return map
  }, [])

  const selected = data.types[selectedId]
  const activeSpine = data.pipeline.spines.find((s) => s.id === spineId) ?? data.pipeline.spines[0]

  const upstreamIds = useMemo(() => {
    if (!selected) return new Set<string>()
    return new Set(selected.producedBy.map((e) => e.from))
  }, [selected])

  const downstreamIds = useMemo(() => {
    if (!selected) return new Set<string>()
    return new Set(selected.consumedBy.map((e) => e.to))
  }, [selected])

  const filteredEdges = useMemo(() => {
    const q = query.trim().toLowerCase()
    return data.pipeline.edges.filter((e) => {
      const fromT = data.types[e.from]
      const toT = data.types[e.to]
      if (!fromT || !toT) return false
      if (stageFilter !== 'all' && fromT.stage !== stageFilter && toT.stage !== stageFilter) return false
      if (!q) return true
      return `${fromT.name} ${toT.name} ${e.fn} ${e.crate} ${e.doc}`.toLowerCase().includes(q)
    })
  }, [stageFilter, query])

  function renderEdgeCard(e: TransformEdge, direction: 'in' | 'out') {
    const peerId = direction === 'in' ? e.from : e.to
    const peer = data.types[peerId]
    if (!peer) return null
    const st = STAGE_META[peer.stage] ?? STAGE_META.other
    return (
      <div key={`${e.from}->${e.to}:${e.fn}`} className={'flow-edge-card ' + direction}>
        <div className="flow-edge-top">
          <button type="button" className={'type-jump ' + st.color} onClick={() => setSelectedId(peerId)}>
            <i />
            <code>{peer.name}</code>
            <small>{shortCrate(peer.crate)}</small>
          </button>
          <span className="fn-badge" title={e.sig}>
            {e.fn}()
          </span>
        </div>
        {e.doc && <p className="edge-doc">{e.doc}</p>}
        <div className="edge-foot">
          <code className="edge-sig">{e.sig}</code>
          <CopyLoc path={e.path} line={e.line} />
        </div>
      </div>
    )
  }

  return (
    <div className="page-wrap">
      <div className="page-head">
        <div>
          <h1>
            <Workflow size={22} />
            {t(['Execution Spines & Type Pipeline', '核心流程与类型流转'])}
          </h1>
          <p>
            {t([
              '100% auto-extracted from HEAD: switch between top-level Entrypoint Call Spines (trace real cross-crate function calls from compile/load/reload/verify/AOT) and the 7-Stage Backbone Data-Structure Flow (including pub(super) VM internals like PreparedFunc & ProgramImage).',
              '直接从当前 HEAD 全自动提取：可切换查看「入口调用主干」（从源码编译、字节码加载、热更新、验证、AOT 入口逐层展开真实函数调用树）或「7 阶段核心类型流转」（含 PreparedFunc、ProgramImage 等内部骨架结构）。',
            ])}
          </p>
        </div>
      </div>

      <div className="mode-bar">
        <div className="segmented">
          <button type="button" className={mode === 'spines' ? 'active' : ''} onClick={() => setMode('spines')}>
            <Route size={15} />
            {t(['Entrypoint Call Spines', '入口调用主干（函数调用树）'])} ({data.pipeline.spines.length})
          </button>
          <button type="button" className={mode === 'types' ? 'active' : ''} onClick={() => setMode('types')}>
            <Layers size={15} />
            {t(['7-Stage Type Pipeline', '7 阶段核心类型流转'])}
          </button>
        </div>
      </div>

      {mode === 'spines' && activeSpine && (
        <section className="card-panel">
          <div className="panel-bar">
            <div className="pill-cloud">
              {data.pipeline.spines.map((sp) => (
                <button
                  key={sp.id}
                  type="button"
                  className={'rpill' + (activeSpine.id === sp.id ? ' active' : '')}
                  onClick={() => setSpineId(sp.id)}
                >
                  {t(sp.label)}
                </button>
              ))}
            </div>
            <div className="segmented">
              <button
                type="button"
                className={expandDepth === 2 ? 'active' : ''}
                onClick={() => setExpandDepth(2)}
              >
                {t(['Depth 2', '展开 2 层'])}
              </button>
              <button
                type="button"
                className={expandDepth === 4 ? 'active' : ''}
                onClick={() => setExpandDepth(4)}
              >
                {t(['Expand All', '全部展开'])}
              </button>
            </div>
          </div>

          <p className="prompt-box">
            <Route size={16} />
            {t([
              'Static call spine expanded automatically from the real Rust entrypoint body (up to 4 levels deep, prioritizing cross-crate calls and substantive functions). Click any chevron to collapse/expand, or click a type badge to jump into its fields & methods.',
              '直接从真实 Rust 入口函数体自动静态展开的调用树（最多 4 层，优先保留跨 crate 调用与核心函数）。点击左侧箭头折叠/展开，点击类型标签可直接跳去查看该类型的字段与全部方法。',
            ])}
          </p>

          <div className="spine-tree" key={`${activeSpine.id}:${expandDepth}`}>
            <SpineTreeNode
              node={activeSpine.root}
              depth={0}
              defaultOpenDepth={expandDepth}
              openType={openType}
              typeLookup={typeLookup}
            />
          </div>
        </section>
      )}

      {mode === 'types' && (
        <>
          <div className="legend-bar">
            <span>
              <i className="sw-sel" />
              {t(['Selected structure (click to switch)', '当前选中结构（点击切换，悬停不乱跳）'])}
            </span>
            <span>
              <i className="sw-in" />
              {t(['Upstream producer type', '上游输入类型'])}
            </span>
            <span>
              <i className="sw-out" />
              {t(['Downstream output type', '下游产出类型'])}
            </span>
            <small>
              {t([
                'Includes pub, pub(crate) and pub(super) VM internals · f=fields, m=methods',
                '包含 pub / pub(crate) / pub(super) 核心内部结构 · f=字段数，m=方法数',
              ])}
            </small>
          </div>

          <div className="stage-strip">
            {data.pipeline.stages.map((st, idx) => {
              const meta = STAGE_META[st.stage] ?? STAGE_META.other
              return (
                <section key={st.stage} className={'stage-col ' + meta.color}>
                  <div className="stage-col-head">
                    <span className="stage-idx">{String(idx + 1).padStart(2, '0')}</span>
                    <strong>{t(meta.short)}</strong>
                    <small>{st.types.length}</small>
                  </div>
                  <div className="stage-cards">
                    {st.types.map((tid) => {
                      const info = data.types[tid]
                      if (!info) return null
                      const isSel = tid === selectedId
                      const isUp = upstreamIds.has(tid)
                      const isDown = downstreamIds.has(tid)
                      const hasRelation = upstreamIds.size > 0 || downstreamIds.size > 0
                      const dim = hasRelation && !isSel && !isUp && !isDown
                      return (
                        <button
                          key={tid}
                          type="button"
                          className={
                            'stage-type-card' +
                            (isSel ? ' sel' : isUp ? ' up' : isDown ? ' down' : dim ? ' dim' : '')
                          }
                          onClick={() => setSelectedId(tid)}
                          title={info.doc || `${info.crate}::${info.name}`}
                        >
                          <div className="top">
                            <code>{info.name}</code>
                            {isUp && <span className="mini-tag up">←</span>}
                            {isDown && <span className="mini-tag down">→</span>}
                          </div>
                          <div className="sub">
                            <span>{shortCrate(info.crate)}</span>
                            <small>
                              {info.fieldCount}
                              {info.kind === 'enum' ? 'v' : 'f'} · {info.methodCount}m
                            </small>
                          </div>
                        </button>
                      )
                    })}
                  </div>
                </section>
              )
            })}
          </div>

          {selected && (
            <section className="flow-anatomy">
              <div className="flow-anatomy-head">
                <div className="flow-title-group">
                  <span className={'stage-pill ' + (STAGE_META[selected.stage]?.color ?? 'blue')}>
                    {t(STAGE_META[selected.stage]?.short ?? ['Other', '其他'])}
                  </span>
                  <code>
                    {selected.vis} {selected.kind} {selected.name}
                  </code>
                  <CopyLoc path={selected.path} line={selected.line} />
                </div>
                <button type="button" className="btn-accent" onClick={() => openType(selected.id)}>
                  <Box size={14} />
                  {t([
                    `Open full view (${selected.fieldCount}f / ${selected.methodCount}m)`,
                    `展开完整字段与方法 (${selected.fieldCount} 字段 / ${selected.methodCount} 方法)`,
                  ])}
                  <ArrowUpRight size={14} />
                </button>
              </div>
              {selected.doc && <p className="flow-doc-banner">{selected.doc}</p>}

              <div className="flow-3col">
                <div className="flow-col">
                  <h3>
                    <ArrowUpRight size={15} />
                    {t(['Produced from (Upstream)', '上游产出（谁生成了它）'])}
                    <b>{selected.producedBy.length}</b>
                  </h3>
                  {selected.producedBy.length ? (
                    selected.producedBy.map((e) => renderEdgeCard(e, 'in'))
                  ) : (
                    <p className="empty-hint">
                      {t([
                        'No cross-type fn producer detected (may be constructed directly via struct literal or entry input).',
                        '未检测到其他核心类型到本类型的直接转换函数（通常为入口输入或直接字面量构造）。',
                      ])}
                    </p>
                  )}
                </div>

                <div className="flow-col center">
                  <h3>
                    <Layers size={15} />
                    {selected.kind === 'enum'
                      ? t(['Real Variants', '真实枚举变体'])
                      : t(['Real Fields (Live HEAD)', '真实字段（当前 HEAD）'])}
                    <b>{selected.fieldCount}</b>
                  </h3>
                  <div className="field-list">
                    {selected.fields.slice(0, 18).map((f) => (
                      <div key={f.name} className="field-item">
                        <div className="field-item-top">
                          <code>{f.name}</code>
                          <span className="field-type">{f.type}</span>
                        </div>
                        {f.doc && <p className="field-doc">{f.doc}</p>}
                        {f.refs.length > 0 && (
                          <div className="field-ref-pills">
                            {f.refs.slice(0, 4).map((rid) => {
                              const rt = data.types[rid]
                              if (!rt) return null
                              return (
                                <button
                                  key={rid}
                                  type="button"
                                  className="ref-pill"
                                  onClick={() => openType(rid)}
                                >
                                  → {rt.name}
                                </button>
                              )
                            })}
                          </div>
                        )}
                      </div>
                    ))}
                    {selected.fieldCount > 18 && (
                      <button type="button" className="show-more-btn" onClick={() => openType(selected.id)}>
                        {t([
                          `View all ${selected.fieldCount} fields in Type Explorer →`,
                          `在数据结构浏览器查看全部 ${selected.fieldCount} 个字段 →`,
                        ])}
                      </button>
                    )}
                  </div>
                </div>

                <div className="flow-col">
                  <h3>
                    <ArrowDownRight size={15} />
                    {t(['Transforms into (Downstream)', '下游流向（它转成了什么）'])}
                    <b>{selected.consumedBy.length}</b>
                  </h3>
                  {selected.consumedBy.length ? (
                    selected.consumedBy.map((e) => renderEdgeCard(e, 'out'))
                  ) : (
                    <p className="empty-hint">
                      {t([
                        'Terminal product or consumed internally without returning a distinct backbone type.',
                        '终端产物，或在模块内部消费而不返回新的骨架类型。',
                      ])}
                    </p>
                  )}
                </div>
              </div>
            </section>
          )}

          <section className="card-panel">
            <div className="panel-bar">
              <h2>
                <GitBranch size={17} />
                {t(['Extracted Type-to-Type Transformations', '自动提取的类型转换清单'])}
                <small>{filteredEdges.length}</small>
              </h2>
              <div className="panel-controls">
                <select value={stageFilter} onChange={(e) => setStageFilter(e.target.value)} className="ui-select">
                  <option value="all">{t(['All stages', '全部阶段'])}</option>
                  {data.pipeline.stages.map((s) => (
                    <option key={s.stage} value={s.stage}>
                      {t(STAGE_META[s.stage]?.label ?? [s.stage, s.stage])}
                    </option>
                  ))}
                </select>
                <label className="ui-search">
                  <Search size={14} />
                  <input
                    value={query}
                    onChange={(e) => setQuery(e.target.value)}
                    placeholder={t(['Filter by type or fn name…', '按类型名或函数名筛选…'])}
                  />
                </label>
              </div>
            </div>
            <div className="table-wrap">
              <table className="ui-table">
                <thead>
                  <tr>
                    <th>{t(['Input Type', '输入类型'])}</th>
                    <th />
                    <th>{t(['Output Type', '输出类型'])}</th>
                    <th>{t(['Function', '转换函数'])}</th>
                    <th>{t(['Doc / Location', '源码说明 / 位置'])}</th>
                  </tr>
                </thead>
                <tbody>
                  {filteredEdges.slice(0, 80).map((e) => {
                    const fromT = data.types[e.from]
                    const toT = data.types[e.to]
                    if (!fromT || !toT) return null
                    return (
                      <tr key={`${e.from}->${e.to}:${e.fn}`}>
                        <td>
                          <button type="button" className="inline-type-btn" onClick={() => openType(fromT.id)}>
                            <code>{fromT.name}</code>
                            <small>{shortCrate(fromT.crate)}</small>
                          </button>
                        </td>
                        <td className="arrow-cell">
                          <ArrowRight size={14} />
                        </td>
                        <td>
                          <button type="button" className="inline-type-btn" onClick={() => openType(toT.id)}>
                            <code>{toT.name}</code>
                            <small>{shortCrate(toT.crate)}</small>
                          </button>
                        </td>
                        <td>
                          <code className="fn-code">{e.fn}</code>
                          {e.crossCrate && <span className="badge-info">cross</span>}
                        </td>
                        <td>
                          {e.doc && <div className="tbl-doc">{e.doc}</div>}
                          <CopyLoc path={e.path} line={e.line} />
                        </td>
                      </tr>
                    )
                  })}
                </tbody>
              </table>
            </div>
          </section>
        </>
      )}
    </div>
  )
}
