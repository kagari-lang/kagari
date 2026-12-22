import { useState } from 'react'
import {
  ArrowRight,
  ArrowUpRight,
  GitCommitHorizontal,
  GitCompare,
  MinusCircle,
  PlusCircle,
  RefreshCw,
  Search,
} from 'lucide-react'
import { useText } from './language'
import { CopyLoc } from './PipelineView'
import { data, fmtNum, shortCrate } from './types'

type DiffTab = 'added' | 'changed' | 'removed' | 'loc'

export function DiffView({ openType }: { openType: (id: string) => void }) {
  const t = useText()
  const [sub, setSub] = useState<DiffTab>('added')
  const [query, setQuery] = useState('')
  const q = query.trim().toLowerCase()
  const diff = data.diff

  const netLoc = diff.crateLocDeltas.reduce((s, d) => s + d.delta, 0)
  const maxAbsDelta = Math.max(1, ...diff.crateLocDeltas.map((d) => Math.abs(d.delta)))

  return (
    <div className="page-wrap">
      <div className="page-head">
        <div>
          <h1>
            <GitCompare size={22} />
            {t(['New Data Structures & Evolution Diff', '新增数据结构与演进 Diff'])}
          </h1>
          <p>
            {t([
              'Automatically compares a baseline Git commit against HEAD to surface every newly introduced struct/enum/trait and every existing type that gained or dropped fields. Override the baseline anytime with KAGARI_VIEWER_BASE=<sha> npm run build.',
              '自动对比基准提交与当前 HEAD，直接列出新增的 struct/enum/trait、膨胀或删减字段的已有数据结构，以及各 crate 代码量净变化。随时可用 KAGARI_VIEWER_BASE=<sha> npm run build 指定任意历史基准对比。',
            ])}
          </p>
        </div>
      </div>

      {!diff.hasBase ? (
        <div className="card-panel">
          <p className="empty-hint">
            {t([
              'No baseline commit available in Git history (shallow clone or single commit).',
              'Git 历史中没有可用的基准提交（浅克隆或仅有单次提交）。',
            ])}
          </p>
        </div>
      ) : (
        <>
          <div className="diff-range-bar">
            <div className="diff-commit">
              <GitCommitHorizontal size={15} />
              <code>{diff.baseRev}</code>
              <span>{diff.baseDate}</span>
              <small title={diff.baseSubject}>{diff.baseSubject}</small>
            </div>
            <div className="diff-arrow">
              <ArrowRight size={15} />
              <b>
                {diff.commits} {t(['commits', '次提交'])}
              </b>
            </div>
            <div className="diff-commit head">
              <GitCommitHorizontal size={15} />
              <code>{data.shortRev}</code>
              <span>{data.revDate}</span>
              <small title={data.revSubject}>{data.revSubject}</small>
            </div>
          </div>

          <div className="kpi-grid-4">
            <button type="button" className={'kpi-card good' + (sub === 'added' ? ' active' : '')} onClick={() => setSub('added')}>
              <span>{t(['New Data Structures', '新增数据结构'])}</span>
              <strong>+{diff.addedTotal ?? diff.addedTypes.length}</strong>
              <small>{t(['New pub & pub(crate) types', '新增 pub / pub(crate) 类型'])}</small>
            </button>
            <button type="button" className={'kpi-card warn' + (sub === 'changed' ? ' active' : '')} onClick={() => setSub('changed')}>
              <span>{t(['Modified Fields / Variants', '字段 / 变体变更'])}</span>
              <strong>~{diff.changedTotal ?? diff.changedTypes.length}</strong>
              <small>{t(['Existing types grown or trimmed', '已有结构体/枚举字段增删'])}</small>
            </button>
            <button type="button" className={'kpi-card' + (sub === 'removed' ? ' active' : '')} onClick={() => setSub('removed')}>
              <span>{t(['Removed Structures', '已清理移除类型'])}</span>
              <strong>-{diff.removedTotal ?? diff.removedTypes.length}</strong>
              <small>{t(['Deleted or privatized types', '已删除或收回内部的类型'])}</small>
            </button>
            <button type="button" className={'kpi-card' + (sub === 'loc' ? ' active' : '')} onClick={() => setSub('loc')}>
              <span>{t(['Net Production LOC', '生产代码净变化'])}</span>
              <strong>
                {netLoc >= 0 ? '+' : ''}
                {fmtNum(netLoc)}
              </strong>
              <small>
                {diff.crateLocDeltas.length} {t(['crates changed', '个 crate 有变动'])}
              </small>
            </button>
          </div>

          <div className="card-panel">
            <div className="panel-bar">
              <div className="segmented">
                <button type="button" className={sub === 'added' ? 'active' : ''} onClick={() => setSub('added')}>
                  <PlusCircle size={14} />
                  {t(['Added', '新增结构'])} ({diff.addedTotal ?? diff.addedTypes.length})
                </button>
                <button type="button" className={sub === 'changed' ? 'active' : ''} onClick={() => setSub('changed')}>
                  <RefreshCw size={14} />
                  {t(['Changed Fields', '字段增删'])} ({diff.changedTotal ?? diff.changedTypes.length})
                </button>
                <button type="button" className={sub === 'removed' ? 'active' : ''} onClick={() => setSub('removed')}>
                  <MinusCircle size={14} />
                  {t(['Removed', '已移除'])} ({diff.removedTotal ?? diff.removedTypes.length})
                </button>
                <button type="button" className={sub === 'loc' ? 'active' : ''} onClick={() => setSub('loc')}>
                  {t(['Crate LOC Delta', 'Crate 增减量'])} ({diff.crateLocDeltas.length})
                </button>
              </div>
              <label className="ui-search">
                <Search size={14} />
                <input
                  value={query}
                  onChange={(e) => setQuery(e.target.value)}
                  placeholder={t(['Filter crate, type or field…', '筛选 crate、类型或字段…'])}
                />
              </label>
            </div>

            {sub === 'added' && (
              <div className="table-wrap">
                <table className="ui-table">
                  <thead>
                    <tr>
                      <th>Crate</th>
                      <th>{t(['New Type', '新增类型'])}</th>
                      <th>{t(['Kind', '种类'])}</th>
                      <th className="num">{t(['Fields', '字段/变体'])}</th>
                      <th>{t(['Source /// Doc & Location', '源码说明与位置'])}</th>
                    </tr>
                  </thead>
                  <tbody>
                    {diff.addedTypes
                      .filter((x) => !q || `${x.crate} ${x.name} ${x.doc} ${x.path}`.toLowerCase().includes(q))
                      .map((x) => (
                        <tr key={x.id}>
                          <td>
                            <span className="crate-tag">{shortCrate(x.crate)}</span>
                          </td>
                          <td>
                            <button type="button" className="inline-type-btn" onClick={() => openType(x.id)}>
                              <code>{x.name}</code>
                              <ArrowUpRight size={12} />
                            </button>
                          </td>
                          <td>
                            <span className="vis-pill">{x.kind}</span>
                          </td>
                          <td className="num strong">{x.fieldCount}</td>
                          <td>
                            {x.doc && <div className="tbl-doc">{x.doc}</div>}
                            <CopyLoc path={x.path} line={x.line} />
                          </td>
                        </tr>
                      ))}
                  </tbody>
                </table>
              </div>
            )}

            {sub === 'changed' && (
              <div className="table-wrap">
                <table className="ui-table">
                  <thead>
                    <tr>
                      <th>Crate</th>
                      <th>{t(['Type', '类型'])}</th>
                      <th className="num">{t(['Count', '数量变化'])}</th>
                      <th>{t(['Added / Removed Fields', '增删字段与变体'])}</th>
                    </tr>
                  </thead>
                  <tbody>
                    {diff.changedTypes
                      .filter(
                        (x) =>
                          !q ||
                          `${x.crate} ${x.name} ${x.addedFields.join(' ')} ${x.removedFields.join(' ')}`
                            .toLowerCase()
                            .includes(q),
                      )
                      .map((x) => (
                        <tr key={x.id}>
                          <td>
                            <span className="crate-tag">{shortCrate(x.crate)}</span>
                          </td>
                          <td>
                            <button type="button" className="inline-type-btn" onClick={() => openType(x.id)}>
                              <code>{x.name}</code>
                              <ArrowUpRight size={12} />
                            </button>
                            <div className="small-loc">
                              <CopyLoc path={x.path} line={x.line} />
                            </div>
                          </td>
                          <td className="num">
                            {x.beforeCount} → <strong>{x.afterCount}</strong>{' '}
                            <span className={x.delta > 0 ? 'badge-warn' : 'badge-ok'}>
                              {x.delta > 0 ? `+${x.delta}` : x.delta}
                            </span>
                          </td>
                          <td>
                            <div className="delta-pills">
                              {x.addedFields.map((f) => (
                                <span key={'+' + f} className="delta-add">
                                  +{f}
                                </span>
                              ))}
                              {x.removedFields.map((f) => (
                                <span key={'-' + f} className="delta-rem">
                                  -{f}
                                </span>
                              ))}
                            </div>
                          </td>
                        </tr>
                      ))}
                  </tbody>
                </table>
              </div>
            )}

            {sub === 'removed' && (
              <div className="table-wrap">
                <table className="ui-table">
                  <thead>
                    <tr>
                      <th>Crate</th>
                      <th>{t(['Removed Type', '已移除类型'])}</th>
                      <th>{t(['Kind', '种类'])}</th>
                      <th className="num">{t(['Old Fields', '原字段数'])}</th>
                      <th>{t(['Previous Location', '原源码位置'])}</th>
                    </tr>
                  </thead>
                  <tbody>
                    {diff.removedTypes
                      .filter((x) => !q || `${x.crate} ${x.name} ${x.path}`.toLowerCase().includes(q))
                      .map((x) => (
                        <tr key={x.id}>
                          <td>
                            <span className="crate-tag">{shortCrate(x.crate)}</span>
                          </td>
                          <td>
                            <code className="removed-code">{x.name}</code>
                          </td>
                          <td>
                            <span className="vis-pill">{x.kind}</span>
                          </td>
                          <td className="num muted">{x.fieldCount}</td>
                          <td>
                            <CopyLoc path={x.path} line={x.line} />
                          </td>
                        </tr>
                      ))}
                  </tbody>
                </table>
              </div>
            )}

            {sub === 'loc' && (
              <div className="table-wrap">
                <table className="ui-table">
                  <thead>
                    <tr>
                      <th>Crate</th>
                      <th className="num">{t(['Before', '基准行'])}</th>
                      <th className="num">{t(['HEAD', '当前行'])}</th>
                      <th className="num">{t(['Delta', '净变化'])}</th>
                      <th>{t(['Scale', '变化幅度'])}</th>
                    </tr>
                  </thead>
                  <tbody>
                    {diff.crateLocDeltas
                      .filter((d) => !q || d.crate.toLowerCase().includes(q))
                      .map((d) => (
                        <tr key={d.crate}>
                          <td>
                            <span className="crate-tag">{shortCrate(d.crate)}</span>
                          </td>
                          <td className="num muted">{fmtNum(d.before)}</td>
                          <td className="num">{fmtNum(d.after)}</td>
                          <td className="num">
                            <span className={d.delta > 0 ? 'badge-warn' : 'badge-ok'}>
                              {d.delta > 0 ? `+${fmtNum(d.delta)}` : fmtNum(d.delta)}
                            </span>
                          </td>
                          <td className="bar-cell">
                            <div className="delta-bar">
                              <span
                                className={d.delta > 0 ? 'pos' : 'neg'}
                                style={{ width: Math.max(3, (Math.abs(d.delta) / maxAbsDelta) * 100) + '%' }}
                              />
                            </div>
                          </td>
                        </tr>
                      ))}
                  </tbody>
                </table>
              </div>
            )}
          </div>
        </>
      )}
    </div>
  )
}
