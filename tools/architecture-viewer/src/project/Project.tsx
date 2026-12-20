import { useState, useEffect } from 'react'
import { files } from '../model'
import {
  FileSearch,
  FileInput,
  ListChecks,
  Waypoints,
  Wand2,
  Binary,
  ShieldCheck,
  Play,
  ArrowRight,
  ArrowUpRight,
  Box,
  Boxes,
  ChevronRight,
  Code2,
  FileCode2,
  FlaskConical,
  FolderTree,
  GitBranch,
  Layers3,
  ListOrdered,
  Network,
  Route,
  Search,
  Workflow,
} from 'lucide-react'
import { useText, type Label } from '../language'
import { guides } from '../guides'
import { Modal, Source } from '../Dialogs'
import {
  groups,
  owners,
  entries,
  names,
  profiles,
  deep,
  paths,
  short,
  directoryLabel,
  mapLabel,
  groupLabel,
  type Excerpt,
  type Group,
  type Page,
} from './catalog'
import './project.css'

const total = names.reduce((n, k) => n + entries[k].modules.length, 0)
const directLabel: Label = ['Root modules', '一级模块']
const memberLabel: Label = ['Workspace members', '工作区成员']
const detailed: Label = ['Detailed flow', '含详细流程']
const indexLink = (n: string) => '#crate/' + n
const groupLink = (g: Group) => '#subsystem/' + g.id

export function Navigation({ page }: { page?: Page }) {
  const t = useText()
  const current = page?.kind === 'crate' ? owners[page.key] : undefined
  return (
    <>
      <a
        className={'nav-row index-link' + (page?.kind === 'directory' ? ' current' : '')}
        href="#directory"
      >
        <Boxes />
        {t(directoryLabel)}
        <small>{names.length}</small>
      </a>
      <h3>{t(groupLabel)}</h3>
      {groups.map((g) => {
        const active = current === g || (page?.kind === 'subsystem' && page.key === g.id)
        return (
          <div key={g.id} className={g.color}>
            <a className={'nav-row atlas-group' + (active ? ' current' : '')} href={groupLink(g)}>
              <g.icon />
              {t(g.title)}
              <ChevronRight className="caret" />
            </a>
            {active && (
              <div className="atlas-subnav">
                {g.crates.map((n) => (
                  <a key={n} href={indexLink(n)} aria-current={n === page?.key ? 'page' : undefined}>
                    {n}
                  </a>
                ))}
              </div>
            )}
          </div>
        )
      })}
    </>
  )
}

export function ProjectCrumbs({ page }: { page: Page }) {
  const t = useText()
  if (page.kind === 'system')
    return (
      <>
        <strong>{t(mapLabel)}</strong>
        <ChevronRight size={14} />
        <span>Kagari</span>
      </>
    )
  return (
    <>
      <a href="#system">{t(mapLabel)}</a>
      <ChevronRight size={14} />
      {page.kind === 'crate' && (
        <>
          <a href={groupLink(owners[page.key])}>{t(owners[page.key].title)}</a>
          <ChevronRight size={14} />
        </>
      )}
      <strong>
        {page.kind === 'directory'
          ? t(directoryLabel)
          : page.kind === 'subsystem'
            ? t(groups.find((g) => g.id === page.key)!.title)
            : page.key}
      </strong>
    </>
  )
}

function CrateTags({ items }: { items: string[] }) {
  return (
    <div className="crate-tags">
      {items.map((n) => (
        <a key={n} href={indexLink(n)} title={n}>
          {short(n)}
        </a>
      ))}
    </div>
  )
}

const sourceIcons = [
  FileInput,
  FileSearch,
  FolderTree,
  ListChecks,
  Waypoints,
  Wand2,
  Binary,
  ShieldCheck,
  Play,
]
function SystemMap({ choice }: { choice: string }) {
  const t = useText()
  const path = paths.find((p) => p.id === choice) ?? paths[0]
  const active = new Set(path.steps.map(([n]) => owners[n]))
  return (
    <article className="atlas reader">
      <div className="atlas-title">
        <h1>{t(['Kagari architecture', 'Kagari 架构全景'])}</h1>
        <a href="#directory">
          {groups.length} {t(groupLabel)}
          <i />
          {names.length} crates
          <i />
          {total} {t(directLabel)} <ArrowUpRight size={15} />
        </a>
      </div>
      <section className="route-board">
        <div className="track-tabs" aria-label={t(['Reading paths', '阅读路径'])}>
          {paths.map((p) => (
            <a key={p.id} href={'#system/' + p.id} aria-current={p === path ? 'page' : undefined}>
              {t(p.title)}
            </a>
          ))}
        </div>
        <div className="track">
          {path.steps.map(([n, label], i) => {
            const g = owners[n]
            const StageIcon = path.id === 'source' ? sourceIcons[i] : g.icon
            return (
              <a key={i} data-order={i + 1} className={'stop ' + g.color} href={indexLink(n)} title={n}>
                <span>
                  <StageIcon size={20} />
                </span>
                <strong>{t(label)}</strong>
                <code>{short(n)}</code>
                {i < path.steps.length - 1 && <ArrowRight className="segment" size={15} />}
              </a>
            )
          })}
        </div>
        <p className="track-note">
          <Route size={16} />
          {t(path.note)}
        </p>
      </section>
      <div className="atlas-head">
        <h2>
          <Layers3 size={18} />
          {t(groupLabel)}
        </h2>
        <span>
          <i className="map-key" />
          {t(['On this path', '当前路径涉及'])}
        </span>
      </div>
      <div className="group-grid">
        {groups.map((g) => (
          <section key={g.id} className={'group-card ' + g.color + (active.has(g) ? ' on-route' : '')}>
            <a href={groupLink(g)}>
              <span className="emblem">
                <g.icon size={18} />
              </span>
              <strong>{t(g.title)}</strong>
              <small>{g.crates.length}</small>
              <ArrowUpRight size={16} />
            </a>
            <p>{t(g.scope)}</p>
            <CrateTags items={g.crates} />
          </section>
        ))}
      </div>
      <DeepLinks />
    </article>
  )
}

function DeepLinks({ items = Object.keys(deep) }: { items?: string[] }) {
  const t = useText()
  const guided = items.filter((n) => deep[n])
  if (!guided.length) return null
  return (
    <section className="deep-links">
      <h2>
        <Workflow size={18} />
        {t(['Detailed flows', '详细流程'])}
      </h2>
      <div>
        {guided.map((n) => (
          <a href={'#' + deep[n]} className={owners[n].color} key={n}>
            <Workflow size={17} />
            {t(guides[deep[n]!].name)}
            <ArrowRight size={15} />
          </a>
        ))}
      </div>
    </section>
  )
}

const supporting: [string, Label, Label][] = [
  [
    'editors/tree-sitter-kagari',
    ['Editor grammar', '编辑器语法'],
    [
      'Tree-sitter parser and corpus for highlighting. Compilation uses kagari-syntax.',
      '为编辑器高亮提供 Tree-sitter 解析器与测试语料。编译过程使用 kagari-syntax。',
    ],
  ],
  [
    'editors/vscode',
    'VS Code',
    [
      'TextMate highlighting and the LSP client for kagari-analyzer.',
      'TextMate 语法高亮与连接 kagari-analyzer 的语言服务客户端。',
    ],
  ],
  [
    'editors/zed',
    'Zed',
    [
      'Language configuration, syntax captures and the analyzer adapter.',
      '语言配置、语法高亮规则和分析器适配。',
    ],
  ],
  [
    'scripts/',
    ['Project checks', '工程检查'],
    [
      'Structure, feature, benchmark and hot reload checks.',
      '结构检查、功能组合检查、基准测量和热更新验证。',
    ],
  ],
  [
    'examples/',
    ['Examples', '示例程序'],
    [
      'Runnable examples of language features and host integration.',
      '演示语言功能和宿主集成的可运行示例。',
    ],
  ],
  [
    'docs/',
    ['Engineering docs', '工程文档'],
    [
      'Architecture, specifications, test guides and implementation roadmap.',
      '架构说明、规范、测试指南与实施路线图。',
    ],
  ],
  [
    'site/',
    ['Documentation site', '文档站'],
    ['Astro site and its build scripts.', '基于 Astro 的站点和构建脚本。'],
  ],
]
function Support() {
  const t = useText()
  const [excerpt, show] = useState<Excerpt>()
  return (
    <section className="support">
      <h2>
        <FolderTree size={18} />
        {t(['Other project directories', '配套工程目录'])}
      </h2>
      {supporting.map(([dir, name, desc]) => {
        const file = files[('support/' + dir) as keyof typeof files]
        return (
          <div key={dir}>
            <button onClick={() => show({ ...file, start: 1, line: 1 })}>
              <code>{dir}</code>
              <ArrowUpRight size={13} />
            </button>
            <strong>{t(name)}</strong>
            <p>{t(desc)}</p>
          </div>
        )
      })}
      {excerpt && (
        <Modal wide close={() => show(undefined)}>
          <Source loc={excerpt} />
        </Modal>
      )}
    </section>
  )
}

function Directory() {
  const t = useText()
  const [filter, setFilter] = useState(''),
    [id, setGroup] = useState('')
  const visible = names.filter(
    (n) =>
      (!id || owners[n].id === id) &&
      [n, ...profiles[n].name, entries[n].folder, ...entries[n].modules.map((m) => m.name)]
        .join(' ')
        .toLowerCase()
        .includes(filter.toLowerCase().trim()),
  )
  return (
    <article className="atlas reader">
      <div className="atlas-title">
        <h1>{t(directoryLabel)}</h1>
        <span>
          {visible.length} / {names.length} {t(memberLabel)}
        </span>
      </div>
      <div className="filters">
        <label>
          <Search size={16} />
          <input
            aria-label={t(directoryLabel)}
            placeholder={t(['Filter crates or modules…', '筛选 crate、职责或一级模块…'])}
            value={filter}
            onChange={(e) => setFilter(e.target.value)}
          />
        </label>
        <select aria-label={t(groupLabel)} value={id} onChange={(e) => setGroup(e.target.value)}>
          <option value="">{t(['All subsystems', '所有子系统'])}</option>
          {groups.map((g) => (
            <option key={g.id} value={g.id}>
              {t(g.title)}
            </option>
          ))}
        </select>
      </div>
      <div className="index-rows">
        {visible.map((n) => {
          const g = owners[n]
          return (
            <a href={indexLink(n)} className={g.color} key={n}>
              <g.icon size={16} />
              <code>{n}</code>
              <strong>{t(profiles[n].name)}</strong>
              <span>{t(g.title)}</span>
              <small>{deep[n] ? t(detailed) : t(['Overview', '概览'])}</small>
              <ChevronRight size={15} />
            </a>
          )
        })}
        {!visible.length && <p>{t(['No matching crates.', '没有符合条件的 crate。'])}</p>}
      </div>
      {!filter && (!id || id === 'tools') && <Support />}
    </article>
  )
}

function CrateLink({ name, detail }: { name: string; detail?: Label }) {
  const t = useText()
  const g = owners[name]
  return (
    <a href={indexLink(name)} className={'profile-link ' + g.color}>
      <g.icon size={17} />
      <div>
        <code>{name}</code>
        <p>{t(detail ?? profiles[name].purpose)}</p>
      </div>
      <ChevronRight size={15} />
    </a>
  )
}

function GroupView({ group: g }: { group: Group }) {
  const t = useText()
  const neighbors = groups.filter(
    (h) => g !== h && g.crates.some((n) => profiles[n].links.some(([other]) => owners[other] === h)),
  )
  return (
    <article className={'atlas reader ' + g.color}>
      <div className="intro">
        <div>
          <h1>
            <span className="emblem">
              <g.icon />
            </span>
            {t(g.title)}
          </h1>
          <p>{t(g.scope)}</p>
        </div>
        <span>
          {g.crates.length} {t(memberLabel)}
        </span>
      </div>
      <div className="group-columns">
        <div>
          <h2>
            <Boxes size={18} />
            {t(['Crate responsibilities', 'Crate 职责'])}
          </h2>
          {g.crates.map((n) => (
            <CrateLink name={n} key={n} />
          ))}
          <DeepLinks items={g.crates} />
        </div>
        <div>
          <h2>
            <Network size={18} />
            {t(['Cross-subsystem handoffs', '跨子系统协作'])}
          </h2>
          {neighbors.map((h) => (
            <section className="handoff-row" key={h.id}>
              <a className={h.color} href={groupLink(h)}>
                <h.icon size={16} />
                {t(h.title)}
                <ArrowUpRight size={14} />
              </a>
              {g.crates.flatMap((n) =>
                profiles[n].links
                  .filter(([other]) => owners[other] === h)
                  .map(([other, desc]) => (
                    <a key={n + other} href={indexLink(other)}>
                      <code>
                        {short(n)} · {short(other)}
                      </code>
                      <p>{t(desc)}</p>
                    </a>
                  )),
              )}
            </section>
          ))}
        </div>
      </div>
      {g.id === 'tools' && <Support />}
    </article>
  )
}

function CrateView({ page }: { page: Page }) {
  const t = useText()
  const { key: name, module } = page
  const g = owners[name],
    entry = entries[name],
    profile = profiles[name],
    topic = deep[name]
  const dependants = names.filter((n) => entries[n].dependencies.includes(name))
  const [excerpt, show] = useState<Excerpt>()
  useEffect(() => show(entry.modules.find((m) => m.name === page.module)), [page, entry])
  return (
    <article className={'atlas reader profile ' + g.color}>
      <div className="intro">
        <div>
          <h1>
            <span className="emblem">
              <g.icon />
            </span>
            {name}
          </h1>
          <p>{t(profile.purpose)}</p>
        </div>
        {topic && (
          <a href={'#' + topic} className="start">
            <Workflow size={16} />
            {t(guides[topic].name)}
            <ArrowRight size={16} />
          </a>
        )}
      </div>
      <div className="profile-io">
        <span>{t(['Input', '输入'])}</span>
        <code>{profile.input}</code>
        <ArrowRight size={16} />
        <span>{t(['Output', '输出'])}</span>
        <code>{profile.output}</code>
      </div>
      <div className="group-columns">
        <div>
          <h2>
            <ListOrdered size={18} />
            {t(profile.parallel ? ['Responsibilities', '主要职责'] : ['Processing steps', '处理流程'])}
          </h2>
          <div className={'profile-steps' + (profile.parallel ? ' parallel' : '')}>
            {profile.steps.map(([title, desc], i) => (
              <div key={i}>
                <span>{profile.parallel ? <Box size={15} /> : String(i + 1).padStart(2, '0')}</span>
                <div>
                  <strong>{t(title)}</strong>
                  <p>{t(desc)}</p>
                </div>
              </div>
            ))}
          </div>
          <h2>
            <Network size={18} />
            {t(['Related crates', '上下游协作'])}
          </h2>
          {profile.links.map(([n, label]) => (
            <CrateLink key={n} name={n} detail={label} />
          ))}
        </div>
        <div>
          <section className="example">
            <h3>
              <FlaskConical size={15} />
              {t(['Worked example', '实际用例'])}
            </h3>
            <p>{t(profile.example)}</p>
            <button onClick={() => show(entry.snippet)}>
              <FileCode2 size={15} />
              {t(['View source', '查看源码'])}
              <code>{profile.source.split('/').at(-1)}</code>
              <ArrowUpRight size={14} />
            </button>
          </section>
          <section className="profile-files">
            <h2>
              <Code2 size={17} />
              {t(directLabel)} <small>{entry.modules.length}</small>
            </h2>
            <code>{entry.folder}/</code>
            <div className="crate-tags">
              {entry.modules.map((m) => (
                <button
                  key={m.name}
                  className={module === m.name ? 'selected' : ''}
                  title={m.path + ':' + m.line}
                  onClick={() => show(m)}
                >
                  {m.name}
                </button>
              ))}
            </div>
            <p>
              {t(
                entry.modules.length
                  ? [
                      'Declared in crate roots, including conditional modules.',
                      '列出入口文件中的模块声明，包含条件编译项。',
                    ]
                  : ['No direct module declarations in the entry files.', '入口文件没有直接声明子模块。'],
              )}
            </p>
            <details>
              <summary>
                {t(['Entry files', '入口文件'])} · {entry.roots.length}
              </summary>
              {entry.roots.map((r) => (
                <code key={r}>{r}</code>
              ))}
            </details>
          </section>
        </div>
      </div>
      <section className="manifest">
        <h2>
          <GitBranch size={17} />
          {t(['Workspace dependencies', '工作区依赖'])}
        </h2>
        <p>
          {t([
            'Declared in Cargo.toml, including optional and target-specific dependencies. Build and test dependencies are excluded.',
            '按 Cargo.toml 的直接依赖统计，含可选和平台相关项，排除构建与测试专用依赖。',
          ])}
        </p>
        {(
          [
            [['Depends on', '依赖项'], entry.dependencies],
            [['Used by', '被依赖'], dependants],
          ] as [Label, string[]][]
        ).map(([label, items]) => (
          <div key={t(label)}>
            <strong>
              {t(label)} · {items.length}
            </strong>
            <CrateTags items={items} />
          </div>
        ))}
      </section>
      {excerpt && (
        <Modal wide close={() => show(undefined)}>
          <Source loc={excerpt} />
        </Modal>
      )}
    </article>
  )
}

export function Project({ page }: { page: Page }) {
  if (page.kind === 'crate') return <CrateView page={page} />
  if (page.kind === 'directory') return <Directory />
  if (page.kind === 'subsystem') return <GroupView group={groups.find((g) => g.id === page.key)!} />
  return <SystemMap choice={page.key} />
}
