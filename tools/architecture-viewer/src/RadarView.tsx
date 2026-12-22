import { useMemo, useState } from 'react'
import {
  AlertTriangle,
  BarChart3,
  CopyPlus,
  Cpu,
  FileWarning,
  Flame,
  Grid2x2,
  Layers,
  Radar,
  Search,
  ShieldAlert,
} from 'lucide-react'
import { useText, type Label } from './language'
import { CopyLoc } from './PipelineView'
import { data, fmtLoc, fmtNum, shortCrate } from './types'

type RadarTab =
  | 'dupShells'
  | 'godObjects'
  | 'longFns'
  | 'singleConsumer'
  | 'oversized'
  | 'godTypes'
  | 'singleVariant'
  | 'singleImpl'
  | 'unusedDeps'
  | 'zeroExtPub'
  | 'suffixes'
  | 'crates'
  | 'matrix'

type CrateSort = 'name' | 'prodLoc' | 'testLoc' | 'files' | 'oversized' | 'unsafe' | 'pubUse' | 'deps'

const SUBMOD_COLORS = ['#7051e6', '#2979d8', '#078668', '#b46412', '#c84b7a', '#5a6fd6', '#3d9970', '#8b95ac']

export function RadarView({ openType }: { openType: (id: string) => void }) {
  const t = useText()
  const [cat, setCat] = useState<RadarTab>('dupShells')
  const [godKind, setGodKind] = useState<'structs' | 'enums'>('structs')
  const [query, setQuery] = useState('')
  const [crateSort, setCrateSort] = useState<CrateSort>('prodLoc')
  const [asc, setAsc] = useState(false)
  const q = query.trim().toLowerCase()

  const rankedMatrixCrates = useMemo(
    () =>
      Object.entries(data.crates)
        .filter(([, c]) => c.submodules.length > 1)
        .sort((a, b) => b[1].prodLoc - a[1].prodLoc)
        .map(([n]) => n),
    [],
  )
  const [matrixTarget, setMatrixTarget] = useState<string>(
    data.crates['kagari-exec'] ? 'kagari-exec' : rankedMatrixCrates[0] ?? 'kagari-runtime',
  )

  const typeLookup = useMemo(() => {
    const map = new Map<string, string>()
    for (const item of Object.values(data.types)) {
      map.set(`${item.crate}::${item.name}`, item.id)
    }
    return map
  }, [])

  function maybeOpen(crate: string, name: string) {
    const id = typeLookup.get(`${crate}::${name}`)
    if (id) openType(id)
  }

  const r = data.radar
  const cats: { id: RadarTab; label: Label; count: number; tone?: string }[] = [
    {
      id: 'dupShells',
      label: ['Duplicate Wrapper Shells', '疑似重复换壳结构'],
      count: r.duplicateShells.length,
      tone: 'danger',
    },
    {
      id: 'godObjects',
      label: ['God Objects (impl methods)', '上帝对象（方法膨胀）'],
      count: r.godObjects.length,
      tone: 'warn',
    },
    {
      id: 'longFns',
      label: ['Long Functions (>=100 LOC)', '巨型函数 (>=100行)'],
      count: r.longFunctions.length,
      tone: 'warn',
    },
    {
      id: 'singleConsumer',
      label: ['1-Consumer pub mods', '单消费者大模块'],
      count: r.singleConsumerSubmodules.length,
      tone: 'warn',
    },
    {
      id: 'oversized',
      label: ['Oversized files (>=600)', '超大生产文件'],
      count: r.oversizedFiles.length,
      tone: data.totals.violationFiles > 0 ? 'danger' : 'warn',
    },
    {
      id: 'godTypes',
      label: ['God structs & enums', '巨型 Struct / Enum'],
      count: r.godStructs.length + r.godEnums.length,
    },
    {
      id: 'singleVariant',
      label: ['1-variant enums', '单变体 Enum'],
      count: r.singleVariantEnums.length,
    },
    {
      id: 'singleImpl',
      label: ['0/1-impl pub traits', '0/1 实现 Trait'],
      count: r.singleImplTraits.length,
    },
    {
      id: 'unusedDeps',
      label: ['Unused Cargo deps', '未用声明依赖'],
      count: r.unusedManifestDeps.length,
      tone: r.unusedManifestDeps.length ? 'warn' : undefined,
    },
    {
      id: 'zeroExtPub',
      label: ['Single-file / test-only pub', '无外部引用 pub'],
      count: r.zeroExternalPubTypes.length,
    },
    {
      id: 'suffixes',
      label: ['Parallel suffix families', '同名后缀平行家族'],
      count: r.parallelSuffixes.length,
    },
    {
      id: 'crates',
      label: ['Crate Size & Health', 'Crate 体量健康表'],
      count: data.totals.crates,
    },
    {
      id: 'matrix',
      label: ['Submodule Coupling', '子模块耦合矩阵'],
      count: rankedMatrixCrates.length,
    },
  ]

  const crateRows = useMemo(() => {
    const list = Object.entries(data.crates).filter(
      ([n, info]) => !q || `${n} ${info.folder} ${info.stage}`.toLowerCase().includes(q),
    )
    list.sort(([na, a], [nb, b]) => {
      let c = 0
      if (crateSort === 'name') c = na.localeCompare(nb)
      else if (crateSort === 'prodLoc') c = a.prodLoc - b.prodLoc
      else if (crateSort === 'testLoc') c = a.testLoc - b.testLoc
      else if (crateSort === 'files') c = a.prodFiles - b.prodFiles
      else if (crateSort === 'oversized') c = a.oversizedCount - b.oversizedCount
      else if (crateSort === 'unsafe') c = a.unsafeCount - b.unsafeCount
      else if (crateSort === 'pubUse') c = a.pubUseCount - b.pubUseCount
      else if (crateSort === 'deps') c = a.actualDeps.length - b.actualDeps.length
      return asc ? c : -c
    })
    return list
  }, [q, crateSort, asc])

  function sortToggle(k: CrateSort) {
    if (crateSort === k) setAsc(!asc)
    else {
      setCrateSort(k)
      setAsc(k === 'name')
    }
  }

  const matrixInfo = data.crates[matrixTarget]
  const matrixCallers = useMemo(() => {
    const m = new Map<string, number>()
    for (const s of matrixInfo?.submodules ?? []) {
      for (const c of s.consumers) m.set(c.crate, (m.get(c.crate) ?? 0) + c.refs)
    }
    return [...m.entries()].sort((a, b) => b[1] - a[1]).map(([c]) => c)
  }, [matrixInfo])

  return (
    <div className="page-wrap">
      <div className="page-head">
        <div>
          <h1>
            <Radar size={22} />
            {t(['AI Over-Engineering & Bloat Radar', '过度设计与膨胀雷达'])}
          </h1>
          <p>
            {t([
              'Automated structural smell detectors run directly against HEAD: misplaced single-consumer modules, oversized files, god structs/enums, speculative traits, unused Cargo deps, and crate-level bloat.',
              '基于当前 HEAD 源码自动扫描结构异味：单消费者大模块、超大生产文件、巨型结构体/枚举、单变体枚举、0/1 实现 Trait、未用 Cargo 依赖及子模块跨层耦合。',
            ])}
          </p>
        </div>
      </div>

      <div className="radar-pills">
        {cats.map((c) => (
          <button
            key={c.id}
            type="button"
            className={'rpill' + (cat === c.id ? ' active' : '') + (c.tone ? ' ' + c.tone : '')}
            onClick={() => setCat(c.id)}
          >
            <span>{t(c.label)}</span>
            <b>{c.count}</b>
          </button>
        ))}
      </div>

      <div className="card-panel">
        <div className="panel-bar">
          <label className="ui-search wide">
            <Search size={14} />
            <input
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder={t(['Filter by crate, type or path…', '按 crate、类型名或路径筛选…'])}
            />
          </label>
          {cat === 'godTypes' && (
            <div className="segmented">
              <button type="button" className={godKind === 'structs' ? 'active' : ''} onClick={() => setGodKind('structs')}>
                Structs ({r.godStructs.length})
              </button>
              <button type="button" className={godKind === 'enums' ? 'active' : ''} onClick={() => setGodKind('enums')}>
                Enums ({r.godEnums.length})
              </button>
            </div>
          )}
        </div>

        {cat === 'dupShells' && (
          <>
            <p className="prompt-box">
              <CopyPlus size={16} />
              {t([
                'Cross-crate struct pairs whose field-name sets overlap heavily (Jaccard >= 45% or >= 4 shared fields). Prime suspects for AI copy-paste / redundant translation shells between adjacent layers.',
                '不同 crate 之间字段名集合高度重合的结构体对（Jaccard >= 45% 或共享 >= 4 个同名字段）。这是跨层重复定义模型、反复换壳搬运的头号嫌疑。',
              ])}
            </p>
            <div className="dup-grid">
              {r.duplicateShells
                .filter(
                  (x) =>
                    !q ||
                    `${x.a.crate} ${x.a.name} ${x.b.crate} ${x.b.name} ${x.shared.join(' ')}`
                      .toLowerCase()
                      .includes(q),
                )
                .map((x) => (
                  <section key={`${x.a.id}<->${x.b.id}`} className="dup-card">
                    <div className="dup-head">
                      <button type="button" className="inline-type-btn" onClick={() => openType(x.a.id)}>
                        <code>{x.a.name}</code>
                        <small>
                          {shortCrate(x.a.crate)} · {x.a.fields}f
                        </small>
                      </button>
                      <span className="badge-danger">{x.jaccard}%</span>
                      <button type="button" className="inline-type-btn" onClick={() => openType(x.b.id)}>
                        <code>{x.b.name}</code>
                        <small>
                          {shortCrate(x.b.crate)} · {x.b.fields}f
                        </small>
                      </button>
                    </div>
                    <div className="dup-shared">
                      <span>
                        {t(['Shared fields', '共享字段'])} ({x.shared.length}):
                      </span>
                      <div className="pill-cloud">
                        {x.shared.map((f) => (
                          <code key={f} className="shared-field">
                            {f}
                          </code>
                        ))}
                      </div>
                    </div>
                  </section>
                ))}
            </div>
          </>
        )}

        {cat === 'godObjects' && (
          <>
            <p className="prompt-box">
              <Cpu size={16} />
              {t([
                'Top types ranked by total inherent `impl` methods across the crate, including how many separate files their `impl` blocks are scattered across. Thin-field facades with 70+ methods often hide tangled responsibilities.',
                '按全 crate 固有 impl 方法总数排序的上帝对象榜，并标出 impl 分散在几个文件里。很多字段很少的门面对象其实挂着七八十个方法、横跨十几个文件。',
              ])}
            </p>
            <div className="table-wrap">
              <table className="ui-table">
                <thead>
                  <tr>
                    <th>Crate</th>
                    <th>{t(['Type (click to inspect methods)', '类型（点击查看全部方法）'])}</th>
                    <th className="num">{t(['Total Methods', '方法总数'])}</th>
                    <th className="num">{t(['pub Methods', '公开方法'])}</th>
                    <th className="num">{t(['impl Files', '分散文件数'])}</th>
                    <th className="num">{t(['Fields', '字段数'])}</th>
                    <th>{t(['Location', '定义位置'])}</th>
                  </tr>
                </thead>
                <tbody>
                  {r.godObjects
                    .filter((x) => !q || `${x.crate} ${x.name} ${x.path}`.toLowerCase().includes(q))
                    .map((x) => (
                      <tr key={x.id}>
                        <td>
                          <span className="crate-tag">{shortCrate(x.crate)}</span>
                        </td>
                        <td>
                          <button type="button" className="inline-type-btn" onClick={() => openType(x.id)}>
                            <code>{x.name}</code>
                          </button>
                        </td>
                        <td className="num">
                          <span className={x.methods >= 80 ? 'badge-danger' : 'badge-warn'}>{x.methods}</span>
                        </td>
                        <td className="num">{x.pubMethods}</td>
                        <td className="num">
                          <span className={x.implFiles >= 10 ? 'badge-warn' : ''}>{x.implFiles}</span>
                        </td>
                        <td className="num">{x.fields}</td>
                        <td>
                          <CopyLoc path={x.path} line={x.line} />
                        </td>
                      </tr>
                    ))}
                </tbody>
              </table>
            </div>
          </>
        )}

        {cat === 'longFns' && (
          <>
            <p className="prompt-box">
              <Flame size={16} />
              {t([
                'Longest production functions in the workspace by effective LOC, alongside branch/loop count (`if`/`match`/`while`/`for`/`loop`). Functions over 300 LOC with 30+ branches are prime targets for decomposition.',
                '全库有效行数最长的生产函数及分支/循环复杂度（if/match/while/for/loop 计数）。超过 300 行且分支密集的函数最容易积累补丁式代码。',
              ])}
            </p>
            <div className="table-wrap">
              <table className="ui-table">
                <thead>
                  <tr>
                    <th>Crate</th>
                    <th>{t(['Function', '函数名'])}</th>
                    <th className="num">LOC</th>
                    <th className="num">{t(['Branches', '分支/循环'])}</th>
                    <th>{t(['Location', '位置'])}</th>
                  </tr>
                </thead>
                <tbody>
                  {r.longFunctions
                    .filter((x) => !q || `${x.crate} ${x.display} ${x.path}`.toLowerCase().includes(q))
                    .map((x) => (
                      <tr key={`${x.path}:${x.line}:${x.display}`}>
                        <td>
                          <span className="crate-tag">{shortCrate(x.crate)}</span>
                        </td>
                        <td>
                          <code className="fn-code">{x.display}()</code>
                        </td>
                        <td className="num">
                          <span className={x.loc >= 400 ? 'badge-danger' : 'badge-warn'}>{x.loc}</span>
                        </td>
                        <td className="num">{x.branches}</td>
                        <td>
                          <CopyLoc path={x.path} line={x.line} />
                        </td>
                      </tr>
                    ))}
                </tbody>
              </table>
            </div>
          </>
        )}

        {cat === 'singleConsumer' && (
          <>
            <p className="prompt-box">
              <AlertTriangle size={15} />
              {t([
                'Large pub modules (>= 350 prod LOC) in library crates imported by <= 1 upstream crate. Check whether they belong in their sole consumer or should be crate-private.',
                '基础库 crate 中 >= 350 生产行但上游仅 <= 1 个 crate 引用的 pub 模块。检查是否放错了 crate，或者根本不该对外公开。',
              ])}
            </p>
            <div className="table-wrap">
              <table className="ui-table">
                <thead>
                  <tr>
                    <th>{t(['Owner crate', '所在 Crate'])}</th>
                    <th>pub mod</th>
                    <th className="num">Prod LOC</th>
                    <th className="num">{t(['Files', '文件数'])}</th>
                    <th>{t(['Sole upstream caller', '唯一上游调用方'])}</th>
                  </tr>
                </thead>
                <tbody>
                  {r.singleConsumerSubmodules
                    .filter((x) => !q || `${x.crate} ${x.submodule}`.toLowerCase().includes(q))
                    .map((x) => (
                      <tr key={`${x.crate}::${x.submodule}`}>
                        <td>
                          <span className="crate-tag">{shortCrate(x.crate)}</span>
                        </td>
                        <td>
                          <code>{x.submodule}</code>
                        </td>
                        <td className="num strong">{fmtNum(x.prodLoc)}</td>
                        <td className="num">{x.files}</td>
                        <td>
                          {x.consumers.length ? (
                            x.consumers.map((c) => (
                              <span key={c.crate} className="crate-tag">
                                {shortCrate(c.crate)} ({c.refs})
                              </span>
                            ))
                          ) : (
                            <span className="badge-warn">{t(['0 external callers', '0 外部调用'])}</span>
                          )}
                        </td>
                      </tr>
                    ))}
                </tbody>
              </table>
            </div>
          </>
        )}

        {cat === 'oversized' && (
          <>
            <p className="prompt-box">
              <FileWarning size={15} />
              {t([
                'Top production files >= 600 effective LOC (hard limit 1200 LOC). Files near 1000–1200 LOC often signal mixed responsibilities or AI patch accumulation.',
                '生产有效行 >= 600 的最大文件（硬上限 1200 LOC）。贴近 1000–1200 行的文件常意味着职责混杂或补丁持续堆叠。',
              ])}
            </p>
            <div className="table-wrap">
              <table className="ui-table">
                <thead>
                  <tr>
                    <th>Crate</th>
                    <th>{t(['File path', '文件路径'])}</th>
                    <th className="num">Prod LOC</th>
                    <th className="num">Inline Test</th>
                    <th className="num">unsafe</th>
                  </tr>
                </thead>
                <tbody>
                  {r.oversizedFiles
                    .filter((f) => !q || `${f.crate} ${f.path}`.toLowerCase().includes(q))
                    .map((f) => (
                      <tr key={f.path}>
                        <td>
                          <span className="crate-tag">{shortCrate(f.crate)}</span>
                        </td>
                        <td>
                          <CopyLoc path={f.path} />
                        </td>
                        <td className="num">
                          <span className={f.loc > 1200 ? 'badge-danger' : f.loc >= 800 ? 'badge-warn' : 'badge-ok'}>
                            {fmtNum(f.loc)}
                          </span>
                        </td>
                        <td className="num muted">{fmtNum(f.testLoc)}</td>
                        <td className="num">{f.unsafe > 0 ? <span className="badge-warn">{f.unsafe}</span> : '0'}</td>
                      </tr>
                    ))}
                </tbody>
              </table>
            </div>
          </>
        )}

        {cat === 'godTypes' && (
          <>
            <p className="prompt-box">
              <Layers size={15} />
              {t([
                'Largest structs (field count) and enums (variant count). Click public types to inspect their exact fields in the Type Explorer.',
                '字段最多的 Struct 与变体最多的 Enum。点击公开类型可直接跳转查看全部字段。',
              ])}
            </p>
            <div className="table-wrap">
              <table className="ui-table">
                <thead>
                  <tr>
                    <th>Crate</th>
                    <th>{godKind === 'structs' ? 'Struct' : 'Enum'}</th>
                    <th className="num">{godKind === 'structs' ? t(['Fields', '字段数']) : t(['Variants', '变体数'])}</th>
                    <th>{t(['Location', '位置'])}</th>
                  </tr>
                </thead>
                <tbody>
                  {(godKind === 'structs' ? r.godStructs : r.godEnums)
                    .filter((x) => !q || `${x.crate} ${x.name} ${x.path}`.toLowerCase().includes(q))
                    .map((x) => {
                      const canOpen = typeLookup.has(`${x.crate}::${x.name}`)
                      return (
                        <tr key={`${x.path}:${x.line}:${x.name}`}>
                          <td>
                            <span className="crate-tag">{shortCrate(x.crate)}</span>
                          </td>
                          <td>
                            {canOpen ? (
                              <button
                                type="button"
                                className="inline-type-btn"
                                onClick={() => maybeOpen(x.crate, x.name)}
                              >
                                <code>{x.name}</code>
                              </button>
                            ) : (
                              <code>{x.name}</code>
                            )}
                          </td>
                          <td className="num strong">{'fields' in x ? x.fields : x.variants}</td>
                          <td>
                            <CopyLoc path={x.path} line={x.line} />
                          </td>
                        </tr>
                      )
                    })}
                </tbody>
              </table>
            </div>
          </>
        )}

        {cat === 'singleVariant' && (
          <>
            <p className="prompt-box">
              <AlertTriangle size={15} />
              {t([
                'Non-macro enums with only 1 variant. Often leftover after deleting an old mode or speculative future-proofing.',
                '非宏生成的单变体 Enum，常是旧模式删除后的残留或过度包装（往往可直接改成 struct 或 BTreeSet）。',
              ])}
            </p>
            <div className="table-wrap">
              <table className="ui-table">
                <thead>
                  <tr>
                    <th>Crate</th>
                    <th>Enum</th>
                    <th>{t(['Location', '位置'])}</th>
                  </tr>
                </thead>
                <tbody>
                  {r.singleVariantEnums
                    .filter((x) => !q || `${x.crate} ${x.name} ${x.path}`.toLowerCase().includes(q))
                    .map((x) => (
                      <tr key={`${x.path}:${x.line}:${x.name}`}>
                        <td>
                          <span className="crate-tag">{shortCrate(x.crate)}</span>
                        </td>
                        <td>
                          <button type="button" className="inline-type-btn" onClick={() => maybeOpen(x.crate, x.name)}>
                            <code>{x.name}</code>
                          </button>
                        </td>
                        <td>
                          <CopyLoc path={x.path} line={x.line} />
                        </td>
                      </tr>
                    ))}
                </tbody>
              </table>
            </div>
          </>
        )}

        {cat === 'singleImpl' && (
          <>
            <p className="prompt-box">
              <ShieldAlert size={15} />
              {t([
                'Public traits with 0 or 1 production impl across the workspace. Host/derive traits legitimately have 0 workspace impls; internal 1-impl traits often signal unnecessary abstraction.',
                '全工作区仅 0 或 1 个生产 impl 的 pub trait。供外部宿主/derive 实现的 trait 为 0 属正常；内部 1-impl trait 往往是多余抽象。',
              ])}
            </p>
            <div className="table-wrap">
              <table className="ui-table">
                <thead>
                  <tr>
                    <th>Crate</th>
                    <th>Trait</th>
                    <th className="num">Prod impls</th>
                    <th>{t(['Location', '位置'])}</th>
                  </tr>
                </thead>
                <tbody>
                  {r.singleImplTraits
                    .filter((x) => !q || `${x.crate} ${x.name} ${x.path}`.toLowerCase().includes(q))
                    .map((x) => (
                      <tr key={`${x.path}:${x.line}:${x.name}`}>
                        <td>
                          <span className="crate-tag">{shortCrate(x.crate)}</span>
                        </td>
                        <td>
                          <button type="button" className="inline-type-btn" onClick={() => maybeOpen(x.crate, x.name)}>
                            <code>{x.name}</code>
                          </button>
                        </td>
                        <td className="num">
                          <span className={x.impls === 0 ? 'badge-ok' : 'badge-warn'}>{x.impls}</span>
                        </td>
                        <td>
                          <CopyLoc path={x.path} line={x.line} />
                        </td>
                      </tr>
                    ))}
                </tbody>
              </table>
            </div>
          </>
        )}

        {cat === 'unusedDeps' && (
          <>
            <p className="prompt-box">
              <AlertTriangle size={15} />
              {t([
                'Workspace dependencies declared in [dependencies] of Cargo.toml with 0 production imports in src/. Move to [dev-dependencies] or remove.',
                '在 Cargo.toml 的 [dependencies] 声明但 src/ 生产代码 0 引用的工作区依赖，可移到 [dev-dependencies] 或删除。',
              ])}
            </p>
            <div className="table-wrap">
              <table className="ui-table">
                <thead>
                  <tr>
                    <th>{t(['Declaring crate', '声明方'])}</th>
                    <th>{t(['Unused workspace dep', '未引用的依赖'])}</th>
                    <th className="num">{t(['Test refs', '测试引用'])}</th>
                  </tr>
                </thead>
                <tbody>
                  {r.unusedManifestDeps
                    .filter((x) => !q || `${x.from} ${x.to}`.toLowerCase().includes(q))
                    .map((x) => (
                      <tr key={`${x.from}->${x.to}`}>
                        <td>
                          <span className="crate-tag">{shortCrate(x.from)}</span>
                        </td>
                        <td>
                          <span className="crate-tag">{shortCrate(x.to)}</span>
                        </td>
                        <td className="num">{x.testRefs}</td>
                      </tr>
                    ))}
                </tbody>
              </table>
            </div>
          </>
        )}

        {cat === 'zeroExtPub' && (
          <>
            <p className="prompt-box">
              <AlertTriangle size={15} />
              {t([
                'pub types referenced only in their own defining file (<= 2 prod refs). Often over-exposed internal types or test-only scaffolding.',
                '仅在定义文件内出现（<= 2 次生产引用）的 pub 类型，常见于过度暴露内部结构或仅供测试访问的脚手架。',
              ])}
            </p>
            <div className="table-wrap">
              <table className="ui-table">
                <thead>
                  <tr>
                    <th>Crate</th>
                    <th>{t(['Type', '类型'])}</th>
                    <th>Kind</th>
                    <th className="num">Prod</th>
                    <th className="num">Test</th>
                    <th>{t(['Location', '位置'])}</th>
                  </tr>
                </thead>
                <tbody>
                  {r.zeroExternalPubTypes
                    .filter((x) => !q || `${x.crate} ${x.name} ${x.path}`.toLowerCase().includes(q))
                    .map((x) => (
                      <tr key={`${x.path}:${x.line}:${x.name}`}>
                        <td>
                          <span className="crate-tag">{shortCrate(x.crate)}</span>
                        </td>
                        <td>
                          <button type="button" className="inline-type-btn" onClick={() => maybeOpen(x.crate, x.name)}>
                            <code>{x.name}</code>
                          </button>
                        </td>
                        <td className="muted">{x.kind}</td>
                        <td className="num">{x.prodRefs}</td>
                        <td className="num">
                          {x.testRefs > 0 ? <span className="badge-warn">{x.testRefs}</span> : '0'}
                        </td>
                        <td>
                          <CopyLoc path={x.path} line={x.line} />
                        </td>
                      </tr>
                    ))}
                </tbody>
              </table>
            </div>
          </>
        )}

        {cat === 'suffixes' && (
          <>
            <p className="prompt-box">
              <Layers size={15} />
              {t([
                'Parallel naming-suffix families across crates (*Contract, *Root, *Table, *Error). Check whether adjacent layers duplicate the same model under different wrapper shells.',
                '跨 crate 反复出现的同名后缀家族（*Contract、*Root、*Table 等），检查相邻层是否在重复造壳。',
              ])}
            </p>
            <div className="suffix-grid">
              {r.parallelSuffixes
                .filter(
                  (s) =>
                    !q ||
                    s.suffix.toLowerCase().includes(q) ||
                    s.samples.some((it) => `${it.crate} ${it.name}`.toLowerCase().includes(q)),
                )
                .map((s) => (
                  <section key={s.suffix} className="suffix-card">
                    <div className="suffix-head">
                      <code>*{s.suffix}</code>
                      <b>{s.count}</b>
                    </div>
                    <div className="pill-cloud">
                      {s.crates.map((c) => (
                        <span key={c.crate} className="crate-tag">
                          {shortCrate(c.crate)} ×{c.count}
                        </span>
                      ))}
                    </div>
                    <div className="pill-cloud" style={{ marginTop: 8 }}>
                      {s.samples.slice(0, 12).map((it) => (
                        <button
                          key={`${it.path}:${it.line}`}
                          type="button"
                          className="ref-pill"
                          onClick={() => maybeOpen(it.crate, it.name)}
                        >
                          {it.name} <small>{shortCrate(it.crate)}</small>
                        </button>
                      ))}
                    </div>
                  </section>
                ))}
            </div>
          </>
        )}

        {cat === 'crates' && (
          <>
            <p className="prompt-box">
              <BarChart3 size={15} />
              {t([
                `All ${data.totals.crates} workspace crates sorted by real production LOC (${fmtNum(data.totals.prodLoc)} prod / ${fmtNum(data.totals.testLoc)} test).`,
                `全部 ${data.totals.crates} 个工作区 crate 体量健康表（共 ${fmtNum(data.totals.prodLoc)} 生产有效行 / ${fmtNum(data.totals.testLoc)} 测试行）。`,
              ])}
            </p>
            <div className="table-wrap">
              <table className="ui-table">
                <thead>
                  <tr>
                    {(
                      [
                        ['name', 'Crate', false],
                        ['prodLoc', 'Prod LOC', true],
                        ['testLoc', 'Test LOC', true],
                        ['files', 'Files', true],
                        ['oversized', '>=800', true],
                        ['unsafe', 'unsafe', true],
                        ['pubUse', 'pub use', true],
                        ['deps', 'Deps', true],
                      ] as [CrateSort, string, boolean][]
                    ).map(([k, lbl, num]) => (
                      <th key={k} className={num ? 'num' : ''}>
                        <button type="button" className={'sort-th' + (crateSort === k ? ' active' : '')} onClick={() => sortToggle(k)}>
                          {lbl} {crateSort === k ? (asc ? '▲' : '▼') : ''}
                        </button>
                      </th>
                    ))}
                    <th>{t(['Submodules', '子模块分布'])}</th>
                  </tr>
                </thead>
                <tbody>
                  {crateRows.map(([name, info]) => (
                    <tr key={name}>
                      <td>
                        <span className="crate-tag">{shortCrate(name)}</span>
                      </td>
                      <td className="num strong">{fmtNum(info.prodLoc)}</td>
                      <td className="num muted">{fmtNum(info.testLoc)}</td>
                      <td className="num">{info.prodFiles}</td>
                      <td className="num">
                        {info.oversizedCount > 0 ? <span className="badge-warn">{info.oversizedCount}</span> : '0'}
                      </td>
                      <td className="num">
                        {info.unsafeCount > 0 ? <span className="badge-warn">{fmtNum(info.unsafeCount)}</span> : '0'}
                      </td>
                      <td className="num">{info.pubUseCount}</td>
                      <td className="num">{info.actualDeps.length}</td>
                      <td className="bar-cell">
                        <div className="subbar">
                          {info.submodules.slice(0, 7).map((s, i) => {
                            const pct = info.prodLoc > 0 ? (s.prodLoc / info.prodLoc) * 100 : 0
                            if (pct < 1) return null
                            return (
                              <span
                                key={s.name}
                                style={{ width: pct + '%', background: SUBMOD_COLORS[i % SUBMOD_COLORS.length] }}
                                title={`${s.name}: ${fmtNum(s.prodLoc)} LOC`}
                              />
                            )
                          })}
                        </div>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </>
        )}

        {cat === 'matrix' && matrixInfo && (
          <>
            <div className="matrix-picker">
              <div className="pill-cloud">
                {rankedMatrixCrates.slice(0, 10).map((n) => (
                  <button
                    key={n}
                    type="button"
                    className={'chip-btn' + (matrixTarget === n ? ' on' : '')}
                    onClick={() => setMatrixTarget(n)}
                  >
                    {shortCrate(n)}
                  </button>
                ))}
              </div>
              <select
                className="ui-select"
                value={matrixTarget}
                onChange={(e) => setMatrixTarget(e.target.value)}
              >
                {rankedMatrixCrates.map((n) => (
                  <option key={n} value={n}>
                    {n} ({fmtLoc(data.crates[n].prodLoc)} LOC)
                  </option>
                ))}
              </select>
            </div>
            <p className="prompt-box">
              <Grid2x2 size={15} />
              {t([
                `Rows are submodules inside ${matrixTarget}; columns are upstream crates importing them. Sparse blocks where each submodule serves a single caller indicate a junk-drawer crate.`,
                `每行是 ${matrixTarget} 内部的一级子模块，每列是导入它的上游 crate。稀疏对角块说明该 crate 正在演变成“杂物抽屉”。`,
              ])}
            </p>
            <div className="table-wrap">
              <table className="ui-table matrix-tbl">
                <thead>
                  <tr>
                    <th>{t(['Submodule', '子模块'])}</th>
                    <th className="num">Prod LOC</th>
                    <th className="num">Files</th>
                    {matrixCallers.map((c) => (
                      <th key={c} className="num">
                        {shortCrate(c)}
                      </th>
                    ))}
                  </tr>
                </thead>
                <tbody>
                  {matrixInfo.submodules.map((s) => {
                    const m = new Map(s.consumers.map((c) => [c.crate, c.refs]))
                    const suspect = s.pubMod && s.prodLoc >= 350 && s.consumers.length <= 1
                    return (
                      <tr key={s.name} className={suspect ? 'suspect-row' : ''}>
                        <td>
                          <code>{s.name}</code> {s.pubMod && <em className="pub-mini">pub</em>}
                        </td>
                        <td className="num strong">{fmtNum(s.prodLoc)}</td>
                        <td className="num muted">{s.files}</td>
                        {matrixCallers.map((c) => {
                          const v = m.get(c) ?? 0
                          return (
                            <td key={c} className={'num ' + (v ? 'hit' : 'miss')}>
                              {v || '·'}
                            </td>
                          )
                        })}
                      </tr>
                    )
                  })}
                </tbody>
              </table>
            </div>
          </>
        )}
      </div>
    </div>
  )
}
