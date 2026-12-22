import { useMemo, useState } from 'react'
import {
  ArrowDownRight,
  ArrowLeft,
  ArrowUpRight,
  Boxes,
  Code2,
  Layers,
  Link2,
  Search,
} from 'lucide-react'
import { useText } from './language'
import { CopyLoc } from './PipelineView'
import { data, shortCrate, STAGE_META } from './types'

type SortBy = 'centrality' | 'methods' | 'fields' | 'usedBy' | 'name'

export function TypesView({
  selectedId,
  onSelect,
}: {
  selectedId: string
  onSelect: (id: string) => void
}) {
  const t = useText()
  const [query, setQuery] = useState('')
  const [stage, setStage] = useState('all')
  const [kind, setKind] = useState<'all' | 'struct' | 'enum' | 'trait'>('all')
  const [vis, setVis] = useState<'all' | 'pub' | 'pub(crate)' | 'pub(super)' | 'priv'>('all')
  const [sortBy, setSortBy] = useState<SortBy>('centrality')
  const [detailTab, setDetailTab] = useState<'fields' | 'methods'>('fields')
  const [history, setHistory] = useState<string[]>([])

  const allList = useMemo(() => Object.values(data.types), [])
  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase()
    const list = allList.filter((item) => {
      if (stage !== 'all' && item.stage !== stage) return false
      if (kind !== 'all' && item.kind !== kind) return false
      if (vis !== 'all' && item.vis !== vis) return false
      if (!q) return true
      if (`${item.name} ${item.crate} ${item.module} ${item.doc}`.toLowerCase().includes(q)) return true
      if (item.fields.some((f) => `${f.name} ${f.type}`.toLowerCase().includes(q))) return true
      return item.methods.some((m) => m.name.toLowerCase().includes(q))
    })
    list.sort((a, b) => {
      if (sortBy === 'methods') return b.methodCount - a.methodCount || b.centrality - a.centrality
      if (sortBy === 'fields') return b.fieldCount - a.fieldCount || b.centrality - a.centrality
      if (sortBy === 'usedBy') return b.usedByCount - a.usedByCount || b.centrality - a.centrality
      if (sortBy === 'name') return a.name.localeCompare(b.name)
      return b.centrality - a.centrality || b.fieldCount - a.fieldCount
    })
    return list
  }, [allList, query, stage, kind, vis, sortBy])

  const active = data.types[selectedId] ?? filtered[0] ?? allList[0]

  function jumpTo(nextId: string) {
    if (active && nextId !== active.id) {
      setHistory((prev) => [...prev.slice(-15), active.id])
    }
    onSelect(nextId)
  }

  function goBack() {
    if (!history.length) return
    const prev = history[history.length - 1]
    setHistory((h) => h.slice(0, -1))
    onSelect(prev)
  }

  const stageKeys = Object.keys(STAGE_META).filter((k) => allList.some((x) => x.stage === k))

  return (
    <div className="page-wrap">
      <div className="page-head">
        <div>
          <h1>
            <Boxes size={22} />
            {t(['Live Data Structures & Methods', '核心数据结构、字段与方法'])}
          </h1>
          <p>
            {t([
              `Browse all ${allList.length} pub, pub(crate), pub(super) and major internal structs, enums and traits at HEAD — including both state (fields/variants) and behavior (inherent impl methods & file scatter).`,
              `实时浏览当前 HEAD 的全部 ${allList.length} 个核心结构体、枚举与 Trait（含 Runtime 内部的 pub(super) 骨架如 ProgramImage、PreparedFunc）—— 同时查看状态（字段）与行为（impl 方法及分散文件数）。`,
            ])}
          </p>
        </div>
      </div>

      <div className="types-toolbar">
        <label className="ui-search wide">
          <Search size={15} />
          <input
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder={t([
              'Search type, field, method or crate (e.g. ProgramImage, PreparedFunc, packed_enums)…',
              '搜索类型名、字段名、方法名或 crate（如 ProgramImage、PreparedFunc、packed_enums）…',
            ])}
          />
        </label>
        <select className="ui-select" value={stage} onChange={(e) => setStage(e.target.value)}>
          <option value="all">{t(['All stages', '全部阶段'])}</option>
          {stageKeys.map((k) => (
            <option key={k} value={k}>
              {t(STAGE_META[k].label)}
            </option>
          ))}
        </select>
        <select
          className="ui-select"
          value={kind}
          onChange={(e) => setKind(e.target.value as typeof kind)}
        >
          <option value="all">{t(['All kinds', '全部种类'])}</option>
          <option value="struct">struct</option>
          <option value="enum">enum</option>
          <option value="trait">trait</option>
        </select>
        <select
          className="ui-select"
          value={vis}
          onChange={(e) => setVis(e.target.value as typeof vis)}
        >
          <option value="all">{t(['All visibilities', '全部可见性'])}</option>
          <option value="pub">pub</option>
          <option value="pub(crate)">pub(crate)</option>
          <option value="pub(super)">pub(super)</option>
          <option value="priv">priv (core)</option>
        </select>
        <select
          className="ui-select"
          value={sortBy}
          onChange={(e) => setSortBy(e.target.value as SortBy)}
        >
          <option value="centrality">{t(['Sort: Centrality', '排序：架构核心度'])}</option>
          <option value="methods">{t(['Sort: Method count (God Objects)', '排序：方法数（上帝对象）'])}</option>
          <option value="fields">{t(['Sort: Field count', '排序：字段/变体数'])}</option>
          <option value="usedBy">{t(['Sort: Referenced by', '排序：被引用次数'])}</option>
          <option value="name">{t(['Sort: Name', '排序：名称'])}</option>
        </select>
      </div>

      <div className="types-split">
        <aside className="types-list">
          <div className="types-list-count">
            {filtered.length} / {allList.length} {t(['types', '个类型'])}
          </div>
          {filtered.slice(0, 260).map((item) => {
            const st = STAGE_META[item.stage] ?? STAGE_META.other
            return (
              <button
                key={item.id}
                type="button"
                className={'type-row' + (active?.id === item.id ? ' active' : '')}
                onClick={() => jumpTo(item.id)}
              >
                <div className="top">
                  <span className={'kind-dot ' + st.color} />
                  <code>{item.name}</code>
                  <small className="vis-tag">{item.vis === 'pub' ? item.kind : item.vis}</small>
                </div>
                <div className="meta">
                  <span>
                    {shortCrate(item.crate)}::{item.module}
                  </span>
                  <small>
                    {item.fieldCount}
                    {item.kind === 'enum' ? 'v' : 'f'} · {item.methodCount}m
                  </small>
                </div>
              </button>
            )
          })}
          {filtered.length > 260 && (
            <div className="list-more-note">
              {t([
                `Showing top 260 of ${filtered.length}. Narrow search to see more.`,
                `仅展示前 260 条（共 ${filtered.length} 条），输入关键词可进一步筛选。`,
              ])}
            </div>
          )}
        </aside>

        {active && (
          <section className="type-detail">
            <div className="type-detail-head">
              <div>
                <div className="type-detail-badges">
                  {history.length > 0 && (
                    <button type="button" className="back-btn" onClick={goBack}>
                      <ArrowLeft size={13} />
                      {t(['Back', '返回'])}
                    </button>
                  )}
                  <span className={'stage-pill ' + (STAGE_META[active.stage]?.color ?? 'blue')}>
                    {t(STAGE_META[active.stage]?.short ?? ['Other', '其他'])}
                  </span>
                  <span className="crate-tag">{active.crate}</span>
                  <span className="vis-pill">{active.vis}</span>
                </div>
                <h2>
                  {active.kind} <code>{active.name}</code>
                </h2>
              </div>
              <CopyLoc path={active.path} line={active.line} />
            </div>

            {active.doc && <p className="detail-doc">{active.doc}</p>}

            <div className="detail-kpis">
              <div>
                <span>{active.kind === 'enum' ? t(['Variants', '变体数']) : t(['Fields', '字段数'])}</span>
                <strong>{active.fieldCount}</strong>
              </div>
              <div>
                <span>{t(['impl Methods', 'impl 方法数'])}</span>
                <strong>
                  {active.methodCount}
                  {active.implFileCount > 1 && <small className="kpi-sub"> / {active.implFileCount}f</small>}
                </strong>
              </div>
              <div>
                <span>{t(['Holds Types', '引用下级类型'])}</span>
                <strong>{active.fieldRefs.length}</strong>
              </div>
              <div>
                <span>{t(['Held By Types', '被其他结构持有'])}</span>
                <strong>{active.usedByCount}</strong>
              </div>
              <div>
                <span>{t(['Fn Transforms', '跨类型转换'])}</span>
                <strong>{active.fnDegree}</strong>
              </div>
            </div>

            <div className="detail-subtabs">
              <div className="segmented">
                <button
                  type="button"
                  className={detailTab === 'fields' ? 'active' : ''}
                  onClick={() => setDetailTab('fields')}
                >
                  <Layers size={14} />
                  {active.kind === 'enum' ? t(['Variants', '枚举变体']) : t(['Fields', '字段与嵌套引用'])} ({active.fieldCount})
                </button>
                <button
                  type="button"
                  className={detailTab === 'methods' ? 'active' : ''}
                  onClick={() => setDetailTab('methods')}
                >
                  <Code2 size={14} />
                  {t(['impl Methods', '行为方法'])} ({active.methodCount})
                </button>
              </div>
              {active.implFileCount > 1 && (
                <span className="muted">
                  {t([
                    `impl blocks spread across ${active.implFileCount} files`,
                    `impl 分散在 ${active.implFileCount} 个文件中`,
                  ])}
                </span>
              )}
            </div>

            {detailTab === 'fields' && active.fields.length > 0 && (
              <div className="detail-section">
                <div className="table-wrap">
                  <table className="ui-table fields-table">
                    <thead>
                      <tr>
                        <th>{active.kind === 'enum' ? t(['Variant', '变体']) : t(['Field', '字段'])}</th>
                        <th>{t(['Type / Payload', '类型 / 载荷'])}</th>
                        <th>{t(['Source /// Doc', '源码注释'])}</th>
                      </tr>
                    </thead>
                    <tbody>
                      {active.fields.map((f) => (
                        <tr key={f.name}>
                          <td>
                            <code>{f.name}</code>
                            {active.kind === 'struct' && f.pub && <em className="pub-mini">pub</em>}
                          </td>
                          <td>
                            <code className="field-type-cell">{f.type || '—'}</code>
                            {f.refs.length > 0 && (
                              <div className="field-ref-pills">
                                {f.refs.map((rid) => {
                                  const rt = data.types[rid]
                                  if (!rt) return null
                                  return (
                                    <button
                                      key={rid}
                                      type="button"
                                      className="ref-pill"
                                      onClick={() => jumpTo(rid)}
                                    >
                                      → {rt.name}
                                    </button>
                                  )
                                })}
                              </div>
                            )}
                          </td>
                          <td className="doc-cell">{f.doc || <span className="muted">—</span>}</td>
                        </tr>
                      ))}
                    </tbody>
                  </table>
                </div>
                {active.truncatedFields && (
                  <p className="muted small-note">
                    {t([
                      `Showing first ${active.fields.length} of ${active.fieldCount} entries.`,
                      `仅展示前 ${active.fields.length} 项（共 ${active.fieldCount} 项）。`,
                    ])}
                  </p>
                )}
              </div>
            )}

            {detailTab === 'methods' && (
              <div className="detail-section">
                {active.methods.length > 0 ? (
                  <div className="table-wrap">
                    <table className="ui-table">
                      <thead>
                        <tr>
                          <th>{t(['Method', '方法'])}</th>
                          <th>{t(['Vis', '可见性'])}</th>
                          <th className="num">LOC</th>
                          <th>{t(['Signature & /// Doc', '签名与源码说明'])}</th>
                        </tr>
                      </thead>
                      <tbody>
                        {active.methods.map((m) => (
                          <tr key={`${m.path}:${m.line}:${m.name}`}>
                            <td>
                              <code>{m.name}</code>
                            </td>
                            <td>
                              <span className="vis-pill">{m.vis}</span>
                            </td>
                            <td className="num">
                              <span className={m.loc >= 120 ? 'badge-warn' : ''}>{m.loc}</span>
                            </td>
                            <td>
                              <code className="edge-sig">{m.sig}</code>
                              {m.doc && <div className="tbl-doc">{m.doc}</div>}
                              <CopyLoc path={m.path} line={m.line} />
                            </td>
                          </tr>
                        ))}
                      </tbody>
                    </table>
                  </div>
                ) : (
                  <p className="empty-hint">
                    {t(['No inherent impl methods found for this type.', '未检测到该类型的固有 impl 方法（纯数据记录或 trait 实现）。'])}
                  </p>
                )}
                {active.methodCount > active.methods.length && (
                  <p className="muted small-note">
                    {t([
                      `Showing top ${active.methods.length} of ${active.methodCount} methods (pub & largest first).`,
                      `仅展示前 ${active.methods.length} 个方法（共 ${active.methodCount} 个，按公开与体量优先排序）。`,
                    ])}
                  </p>
                )}
              </div>
            )}

            <div className="detail-2col">
              <div className="detail-section">
                <h3>
                  <Link2 size={15} />
                  {t(['Held by other structs / enums', '谁持有了这个类型'])}
                  <b>{active.usedByCount}</b>
                </h3>
                {active.usedByTypes.length ? (
                  <div className="pill-cloud">
                    {active.usedByTypes.map((uid) => {
                      const ut = data.types[uid]
                      if (!ut) return null
                      return (
                        <button key={uid} type="button" className="ref-pill" onClick={() => jumpTo(uid)}>
                          {ut.name} <small>{shortCrate(ut.crate)}</small>
                        </button>
                      )
                    })}
                  </div>
                ) : (
                  <p className="empty-hint">{t(['Not embedded in other extracted structs.', '未被其他已提取结构体直接作为字段持有。'])}</p>
                )}
              </div>

              <div className="detail-section">
                <h3>
                  <ArrowUpRight size={15} />
                  {t(['Produced / Consumed by functions', '相关转换函数'])}
                  <b>{active.producedBy.length + active.consumedBy.length}</b>
                </h3>
                <div className="mini-fn-list">
                  {active.producedBy.map((e) => {
                    const ft = data.types[e.from]
                    if (!ft) return null
                    return (
                      <button
                        key={`in:${e.from}:${e.fn}`}
                        type="button"
                        className="mini-fn-row in"
                        onClick={() => jumpTo(e.from)}
                      >
                        <ArrowUpRight size={13} />
                        <span>
                          <code>{ft.name}</code> → <b>{e.fn}()</b>
                        </span>
                      </button>
                    )
                  })}
                  {active.consumedBy.map((e) => {
                    const tt = data.types[e.to]
                    if (!tt) return null
                    return (
                      <button
                        key={`out:${e.to}:${e.fn}`}
                        type="button"
                        className="mini-fn-row out"
                        onClick={() => jumpTo(e.to)}
                      >
                        <ArrowDownRight size={13} />
                        <span>
                          <b>{e.fn}()</b> → <code>{tt.name}</code>
                        </span>
                      </button>
                    )
                  })}
                  {!active.producedBy.length && !active.consumedBy.length && (
                    <p className="empty-hint">{t(['No cross-type fn edges detected.', '未检测到跨类型转换函数。'])}</p>
                  )}
                </div>
              </div>
            </div>
          </section>
        )}
      </div>
    </div>
  )
}
