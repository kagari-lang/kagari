import { useState, useEffect, Fragment } from 'react'
import { createRoot } from 'react-dom/client'
import {
  Search,
  ArrowUpRight,
  FlaskConical,
  ArrowLeft,
  Sun,
  Moon,
  Info,
  ChevronRight,
  ChevronDown,
  GitCommitHorizontal,
  PanelLeft,
  PanelRight,
  Maximize2,
  Minimize2,
  Workflow,
  Boxes,
  Network,
  BookOpen,
  Waypoints,
  ChevronLeft,
  LayoutGrid,
  CirclePlay,
  Keyboard,
  BookOpenText,
  Menu,
} from 'lucide-react'
import '@fontsource-variable/inter/wght.css'
import '@fontsource-variable/jetbrains-mono/wght.css'
import './style.css'
import './reading.css'
import './details.css'
import { details, inside, graphAt } from './details/catalog'
import { ParentMap } from './ParentMap'
import { Overview } from './Overview'
import { Navigation, Project, ProjectCrumbs } from './project/Project'
import { projectPage, type Page } from './project/catalog'
import { guides, mechanisms, topics } from './guides'
import {
  icons,
  revision,
  symbols,
  type SymbolName,
  type Chapter,
  type Placed,
  type Loc,
  type View,
  type Id,
} from './model'
import { LanguageContext, textFor, type Language } from './language'
import { bytecode } from './bytecode'
import { mir } from './mir'
import { runtime } from './runtime'
import Graph from './Graph'
import { Glossary } from './Glossary'
import { Inspector, Walk } from './Inspector'
import { Modal, About, SearchBox, Source, type Target } from './Dialogs'

const chapters = [mir, bytecode, runtime]
const views = { Flow: Workflow, Data: Boxes, Ownership: Network }
function home(c: Chapter, page: 'system' | 'overview' = 'overview'): Target {
  return { id: c.id, page, view: 'Flow', node: c.steps[0][0] }
}

function fromUrl(): Target {
  const [path, query] = location.hash.slice(1).split('?')
  const parts = path.split('/')
  const id = parts.shift()
  const project = projectPage(id ?? '', parts[0], parts[1])
  if (project) return { ...home(mir, 'system'), project }
  const chapter = chapters.find((c) => c.id === id)
  if (!chapter) return home(mir, 'system')
  const trail: string[] = []
  if (parts[0] === 'detail') {
    parts.shift()
    while (parts.length && Object.hasOwn(details[chapter.id], parts[0])) trail.push(parts.shift()!)
    if (!trail.length) return home(chapter)
    if (!parts.length) return inside(chapter, trail)
  }
  const [v, name, extra, field] = parts
  const view = (Object.keys(views) as View[]).find((x) => x.toLowerCase() === v)
  if (!view || (trail.length && view === 'Ownership')) return home(chapter)
  const stage = new URLSearchParams(query).get('stage')
  const context = graphAt(chapter, trail, 'Flow').nodes.find((n) => n.id === stage)
  const diagram = graphAt(chapter, trail, view)
  const node =
    diagram.nodes.find((n) => n.id === name) ?? (trail.length && !context ? diagram.nodes[0] : undefined)
  const typeName =
    node && Object.hasOwn(symbols, extra) && symbols[extra as SymbolName].key.startsWith(chapter.id + '/')
      ? (extra as SymbolName)
      : undefined
  return {
    id: chapter.id,
    view,
    node: node?.id ?? '',
    trail,
    stage: context?.id,
    extra: typeName,
    field: typeName ? symbols[typeName].fields.find((f) => f.name === field)?.name : undefined,
  }
}

function route(t: Target) {
  if (t.project)
    return (
      '#' +
      t.project.kind +
      (t.project.key ? '/' + t.project.key : '') +
      (t.project.module ? '/' + t.project.module : '')
    )
  if (t.page === 'system') return '#system'
  if (t.page) return '#' + t.id
  return (
    '#' +
    t.id +
    (t.trail?.length ? '/detail/' + t.trail.join('/') : '') +
    '/' +
    t.view.toLowerCase() +
    (t.node ? '/' + t.node : '') +
    (t.extra ? '/' + t.extra : '') +
    (t.field ? '/' + t.field : '') +
    (t.stage ? '?stage=' + t.stage : '')
  )
}
function Logo() {
  return (
    <div className="brand">
      <svg viewBox="0 0 38 38" width="32" height="32">
        <path fill="#9182ff" d="M3 9 12 4v12L26 3h10L19 20 3 35Z" />
        <path fill="#6751ee" d="m3 35 10-10 10 10H12l-4-4Z" />
        <path fill="#b8adff" d="m18 21 6-6 13 20H26Z" />
      </svg>
      Kagari
    </div>
  )
}
function App() {
  const [meanings, setMeanings] = useState(true)
  const [target, setTarget] = useState(fromUrl)
  const [left, setLeft] = useState(innerWidth > 1000),
    [right, setRight] = useState(innerWidth > 760 || !!target.extra)
  const [focus, setFocus] = useState(false),
    [full, setFull] = useState(false)
  const [light, setLight] = useState(() => localStorage.getItem('kagari-theme') !== 'dark')
  const [language, setLanguage] = useState<Language>(() =>
    localStorage.getItem('kagari-language') === 'en' ? 'en' : 'zh-CN',
  )
  const text = textFor(language)
  useEffect(() => {
    document.documentElement.lang = language
    document.title = 'Kagari · ' + textFor(language)(['Architecture Explorer', '架构浏览器'])
  }, [language])
  const [dialog, open] = useState<null | 'help' | 'search' | 'glossary' | Loc>(null)
  const [step, setStep] = useState<number | null>(null)
  const [expanded, expand] = useState<Id | undefined>(target.page === 'system' ? undefined : target.id)
  const project: Page = target.project ?? { kind: 'system', key: '' }
  const [reading, setReading] = useState(true)
  const { id, view, page } = target
  const chapter = chapters.find((c) => c.id === id)!
  const trail = target.trail ?? []
  const detailKey = trail.at(-1)
  const detail = detailKey ? details[id][detailKey] : undefined
  const [parentOpen, setParentOpen] = useState(false)
  const [exampleOpen, setExampleOpen] = useState(false)
  const g = graphAt(chapter, trail, view)
  const parentTrail = trail.slice(0, -1)
  const parentGraph = graphAt(chapter, parentTrail, 'Flow')
  const origin =
    parentGraph.nodes.find((n) => (parentTrail.length ? n.child === detailKey : n.id === detailKey))
      ?.id ?? parentGraph.nodes[0].id
  const selected = g.nodes.find((n) => n.id === target.node)
  const stages = mechanisms(chapter)
  const stageKey = trail[0] ?? target.stage ?? topics[id][target.node]
  const activeIndex = stages.findIndex((m) => (stageKey ? m.key === stageKey : m[view] === target.node))
  const active = stages[activeIndex]
  const heading = detail?.title ?? active?.title ?? selected?.title ?? chapter.title
  function visitParent(node = origin) {
    go(inside(chapter, parentTrail, node))
  }
  function explore(c: Chapter, key: string) {
    go(details[c.id][key] ? inside(c, [key]) : inside(c, [], key))
  }
  function child(n: Placed) {
    return view === 'Flow' ? (detail ? n.child : details[id][n.id] ? n.id : undefined) : undefined
  }
  function drill(n: Placed) {
    const key = child(n)
    if (key) go(inside(chapter, [...trail, key]))
  }
  function localTab(v: View) {
    if (!detail || v === 'Ownership') return
    if (v === 'Data') {
      const match = selected?.types.find((t) => detail.Data.nodes.some((n) => n.id === t))
      go({ id, trail, view: v, node: match ?? '', stage: selected?.id }, null, false)
    } else {
      const match = detail.Flow.nodes.find((n) => n.types.includes(target.node as SymbolName))
      go(inside(chapter, trail, target.stage ?? match?.id), null, false)
    }
  }
  const SideIcon = left ? PanelLeft : Menu
  const Expand = full ? Minimize2 : Maximize2
  const Theme = light ? Moon : Sun
  function go(t: Target, next: number | null = null, show = true) {
    setTarget(t)
    setParentOpen(false)
    if ((t.trail ?? []).join('/') !== trail.join('/') || t.view !== view) setExampleOpen(false)
    if (t.page) setFull(false)
    if (t.field) setMeanings(true)
    setStep(next)
    open(null)
    if (show) setRight(!!t.extra || !!dialog || innerWidth > (next === null ? 760 : 960))
    if (
      (t.trail ?? []).join('/') !== trail.join('/') ||
      t.id !== id ||
      t.view !== view ||
      t.page !== page ||
      dialog ||
      !t.node
    ) {
      expand(t.page === 'system' ? undefined : t.id)
      setFocus(false)
    }
    if (innerWidth <= 1000) setLeft(false)
    const hash = route(t)
    if (location.hash !== hash) history.pushState(null, '', hash)
  }
  function pick(n: Placed) {
    const index = chapter.steps.findIndex(([key]) => key === n.id)
    go({ id, view, trail, node: n.id }, step !== null && index >= 0 ? index : null)
    if (!full && step === null) setRight(true)
  }
  function switchView(v: View) {
    if (view === v) return
    if (detail) {
      localTab(v)
      return
    }
    // A data record can appear in several steps. Return to the originating step.
    const same = v !== 'Flow' ? chapter.views[v].nodes.find((n) => n.id === selected?.id) : undefined
    const related = active?.[v]
    if (!same && !related) setReading(true)
    go(
      {
        id,
        view: v,
        node: same?.id ?? related ?? '',
        stage: v === 'Flow' ? undefined : active?.key,
      },
      null,
      false,
    )
  }
  function jump(key: string) {
    go({ id, view: 'Flow', node: key })
  }
  function inspect(sym: SymbolName) {
    const node = chapter.views.Flow.nodes.find((n) => n.types.includes(sym))!
    go({ id, view: 'Flow', node: node.id, extra: sym })
  }
  function walk(c: Chapter, index = 0) {
    go({ id: c.id, node: c.steps[index][0], view: 'Flow' }, index)
  }
  function enter(c: Chapter) {
    go(home(c))
    expand(c.id)
  }
  function system() {
    go(home(mir, 'system'))
    expand(undefined)
  }
  useEffect(() => {
    const narrow = matchMedia('(max-width: 1000px)')
    const phone = matchMedia('(max-width: 760px)')
    const nav = () => setLeft(!narrow.matches)
    const inspect = () => setRight(!phone.matches)
    narrow.addEventListener('change', nav)
    phone.addEventListener('change', inspect)
    const back = () => {
      const t = fromUrl()
      if (narrow.matches) setLeft(false)
      setTarget(t)
      setParentOpen(false)
      setExampleOpen(false)
      expand(t.page === 'system' ? undefined : t.id)
      if (t.page) setFull(false)
      if (t.field) setMeanings(true)
      setRight(innerWidth > 760 || !!t.extra)
      open(null)
      setStep(null)
      setFocus(false)
    }
    window.addEventListener('popstate', back)
    return () => {
      window.removeEventListener('popstate', back)
      narrow.removeEventListener('change', nav)
      phone.removeEventListener('change', inspect)
    }
  }, [])
  useEffect(() => {
    const keys = (e: KeyboardEvent) => {
      if (!dialog && document.querySelector('dialog[open]')) return
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') {
        e.preventDefault()
        open('search')
        return
      }
      if (dialog) return
      if (e.key === 'Escape') {
        if (parentOpen) setParentOpen(false)
        else if (exampleOpen) setExampleOpen(false)
        else if (full) setFull(false)
        else if (step !== null) setStep(null)
        else if (innerWidth <= 1000 && left) setLeft(false)
        else setRight(false)
      }
      if (step !== null && e.key === 'ArrowLeft' && step > 0) walk(chapter, step - 1)
      if (step !== null && e.key === 'ArrowRight' && step < chapter.steps.length - 1)
        walk(chapter, step + 1)
    }
    window.addEventListener('keydown', keys)
    return () => window.removeEventListener('keydown', keys)
  })
  return (
    <LanguageContext.Provider value={language}>
      <main className={(light ? 'light' : 'dark') + (full ? ' full' : '')}>
        <header>
          <div className="mast">
            <Logo />
            <span>{text(['Architecture Explorer', '架构浏览器'])}</span>
          </div>
          <button className="search" aria-label={text(['Search', '搜索'])} onClick={() => open('search')}>
            <Search size={17} />{' '}
            <span>{text(['Search crates, modules, fields…', '搜索 crate、模块、字段…'])}</span>
            <kbd>Ctrl K</kbd>
          </button>
          <div className="top-actions">
            <button
              className="revision"
              title={text(['About this snapshot', '关于此快照'])}
              onClick={() => open('help')}
            >
              <GitCommitHorizontal size={17} />
              {revision.slice(0, 9)}
            </button>
            <i />
            <div className="languages" role="group" aria-label={text(['Language', '语言'])}>
              {(['zh-CN', 'en'] as const).map((lang) => {
                const label = lang === 'en' ? 'English' : '简体中文'
                return (
                  <button
                    key={lang}
                    lang={lang}
                    title={label}
                    aria-label={label}
                    aria-pressed={language === lang}
                    onClick={() => {
                      localStorage.setItem('kagari-language', lang)
                      setLanguage(lang)
                    }}
                  >
                    <span>{label}</span>
                    <b>{lang === 'en' ? 'EN' : '简中'}</b>
                  </button>
                )
              })}
            </div>
            <button
              className="icon"
              title={text(light ? ['Dark theme', '深色主题'] : ['Light theme', '浅色主题'])}
              onClick={() => {
                localStorage.setItem('kagari-theme', light ? 'dark' : 'light')
                setLight(!light)
              }}
            >
              <Theme />
            </button>
          </div>
        </header>
        <div className="shell">
          {left && !full && (
            <>
              <button
                className="scrim"
                aria-label={text(['Close navigation', '关闭导航'])}
                onClick={() => setLeft(false)}
              />
              <nav>
                <div className="nav-content">
                  <button
                    className={
                      'nav-row overview' +
                      (page === 'system' && project.kind === 'system' ? ' current' : '')
                    }
                    onClick={system}
                  >
                    <LayoutGrid />
                    {text(['System map', '系统全景'])}
                  </button>
                  <button className="nav-row glossary-button" onClick={() => open('glossary')}>
                    <BookOpenText />
                    {text(['Glossary', '术语表'])}
                  </button>
                  <Navigation page={page === 'system' ? project : undefined} />
                  <h3>{text(['Detailed flows', '详细流程'])}</h3>
                  {chapters.map((c) => {
                    const Icon = icons[c.icon],
                      Caret = expanded === c.id ? ChevronDown : ChevronRight
                    const current = id === c.id && page !== 'system'
                    return (
                      <div key={c.id}>
                        <button
                          className={'nav-row module-link ' + c.color + (current ? ' current' : '')}
                          onClick={() =>
                            current && page === 'overview'
                              ? expand(expanded === c.id ? undefined : c.id)
                              : enter(c)
                          }
                          aria-expanded={expanded === c.id}
                        >
                          <Icon />
                          {text(guides[c.id].name)}
                          <Caret className="caret" />
                        </button>
                        {expanded === c.id && (
                          <div className="sub-list">
                            <button className={current && page ? 'active' : ''} onClick={() => enter(c)}>
                              {text(['Module overview', '模块概览'])}
                            </button>
                            <button
                              className={!page && current && !detail ? 'active' : ''}
                              onClick={() => go(inside(c, []))}
                            >
                              {text(['Main flow', '模块主流程'])}
                            </button>
                            {mechanisms(c).map((m) => (
                              <Fragment key={m.key}>
                                <button
                                  key={m.key}
                                  className={
                                    !page && !!detail && current && m.key === active?.key ? 'active' : ''
                                  }
                                  title={text(m.title)}
                                  onClick={() => explore(c, m.key)}
                                >
                                  {text(m.title)}
                                </button>
                                {current &&
                                  trail[0] === m.key &&
                                  trail.flatMap((part, depth) => {
                                    return details[id][part].Flow.nodes
                                      .filter((n) => n.child)
                                      .map((n) => {
                                        const key = n.child!
                                        return (
                                          <button
                                            key={part + key}
                                            className={
                                              'sub-mechanism' + (detailKey === key ? ' active' : '')
                                            }
                                            style={{ paddingLeft: 32 + depth * 11 }}
                                            onClick={() =>
                                              go(inside(chapter, [...trail.slice(0, depth + 1), key]))
                                            }
                                          >
                                            {text(details[id][key].title)}
                                          </button>
                                        )
                                      })
                                  })}
                              </Fragment>
                            ))}
                          </div>
                        )}
                      </div>
                    )
                  })}
                  <div className="divider" />
                  <h3>{text(['Walkthroughs', '分步演示'])}</h3>
                  {chapters.map((c) => (
                    <button
                      className={'nav-row demo' + (step !== null && c.id === id ? ' current' : '')}
                      key={c.id}
                      onClick={() => walk(c)}
                    >
                      <CirclePlay />
                      {text(c.scenario)}
                    </button>
                  ))}
                </div>
                <button className="shortcut" onClick={() => open('help')}>
                  <Keyboard size={17} />
                  {text(['Keyboard shortcuts', '键盘快捷键'])}
                </button>
              </nav>
            </>
          )}
          {page ? (
            <section className="reading-area">
              <div className="reader-bar">
                <button
                  className="icon"
                  title={text(['Toggle navigation', '显示或隐藏导航'])}
                  onClick={() => setLeft(!left)}
                >
                  <SideIcon />
                </button>
                {page === 'system' ? (
                  <ProjectCrumbs page={project} />
                ) : (
                  <>
                    <button onClick={system}>{text(['System map', '系统全景'])}</button>
                    <ChevronRight size={14} />
                    <a href={'#crate/kagari-' + id}>kagari-{id}</a>
                    <ChevronRight size={14} />
                    <strong>{text(['Module overview', '模块概览'])}</strong>
                  </>
                )}
              </div>
              <div
                className="reader-scroll"
                key={
                  page === 'system'
                    ? project.kind + (project.kind === 'system' ? '' : project.key)
                    : page + id
                }
              >
                {page === 'system' ? (
                  <Project key={project.module} page={project} />
                ) : (
                  <Overview
                    chapters={chapters}
                    chapter={chapter}
                    enter={enter}
                    walk={walk}
                    jump={(key) => explore(chapter, key)}
                    start={() => jump(chapter.steps[0][0])}
                    inspect={inspect}
                    test={() => open(chapter.test)}
                  />
                )}
              </div>
            </section>
          ) : (
            <>
              <section className={'workspace' + (detail ? ' internal' : '')}>
                <div className="toolbar">
                  <div className="context">
                    {!full && (
                      <button
                        title={text(['Toggle navigation', '显示或隐藏导航'])}
                        className="icon"
                        onClick={() => setLeft(!left)}
                      >
                        <SideIcon />
                      </button>
                    )}
                    {!full && (
                      <>
                        <button
                          className="back-module"
                          onClick={() => enter(chapter)}
                          title={text(['Module overview', '模块概览'])}
                        >
                          <BookOpen size={16} />
                          {text(chapter.title)}
                        </button>
                        <ChevronRight size={14} />
                      </>
                    )}
                    {detail && (
                      <>
                        <button
                          className="to-parent"
                          title={text(['Return to parent', '返回上层流程'])}
                          onClick={() => visitParent()}
                        >
                          <ArrowLeft size={14} />
                          <span>
                            {parentTrail.length
                              ? text(details[id][parentTrail.at(-1)!].title)
                              : text(['Main flow', '主流程'])}
                          </span>
                        </button>
                        <ChevronRight size={14} />
                      </>
                    )}
                    <h1 title={text(heading)}>{text(heading)}</h1> <div className="stretch" />
                    {!full && step === null && (
                      <button
                        className="icon read-toggle"
                        aria-pressed={reading}
                        title={text(
                          reading ? ['Hide explanation', '收起说明'] : ['Show explanation', '展开说明'],
                        )}
                        onClick={() => setReading(!reading)}
                      >
                        <BookOpenText />
                      </button>
                    )}{' '}
                    <button className="hint icon" aria-label={text(['About this diagram', '关于此图'])}>
                      <Info size={16} />
                      <span>{text(g.hint)}</span>
                    </button>
                    <button
                      className={'focus-btn' + (focus ? ' on' : '')}
                      disabled={!selected}
                      aria-pressed={focus}
                      title={text(['Highlight upstream and downstream nodes', '高亮上游和下游节点'])}
                      onClick={() => setFocus(!focus)}
                    >
                      <Waypoints size={16} />
                      <span>{text(['Focus path', '高亮路径'])}</span>
                    </button>
                    <button
                      title={text(
                        full ? ['Exit canvas view', '退出全屏画布'] : ['Expand canvas', '展开画布'],
                      )}
                      className="icon"
                      onClick={() => setFull(!full)}
                    >
                      <Expand />
                    </button>
                    {!full && !right && selected && (
                      <button
                        className="icon"
                        title={text(['Show inspector', '显示详情'])}
                        onClick={() => setRight(true)}
                      >
                        <PanelRight />
                      </button>
                    )}
                  </div>
                  <div className="tabs">
                    {(Object.keys(views) as View[])
                      .filter((v) => !detail || v !== 'Ownership')
                      .map((v) => {
                        const Icon = views[v]
                        return (
                          <button
                            key={v}
                            className={v === view ? 'active' : ''}
                            onClick={() => switchView(v)}
                          >
                            <Icon size={16} />
                            {text([
                              detail
                                ? v === 'Flow'
                                  ? 'Internal flow'
                                  : 'Local data'
                                : v === 'Data'
                                  ? 'Data structures'
                                  : v,
                              detail
                                ? v === 'Flow'
                                  ? '内部流程'
                                  : '局部数据'
                                : { Flow: '执行流程', Data: '数据结构', Ownership: '所有权' }[v],
                            ])}
                          </button>
                        )
                      })}
                    {detail && (
                      <>
                        <div className="stretch" />
                        <button
                          className={'local-action ' + (parentOpen ? 'chosen' : '')}
                          aria-expanded={parentOpen}
                          onClick={() => setParentOpen(!parentOpen)}
                          title={text(['Parent map', '上层流程缩略图'])}
                        >
                          <Network size={15} />
                          <span>{text(['Parent', '上层流程'])}</span>
                        </button>
                        <button
                          className={'local-action ' + (exampleOpen ? 'chosen' : '')}
                          aria-expanded={exampleOpen}
                          onClick={() => {
                            setExampleOpen(!exampleOpen)
                            setParentOpen(false)
                          }}
                        >
                          <FlaskConical size={15} />
                          {text(['Example', '示例'])}
                        </button>
                      </>
                    )}
                  </div>
                </div>
                {detail && parentOpen && (
                  <ParentMap
                    graph={parentGraph}
                    current={origin}
                    visit={visitParent}
                    close={() => setParentOpen(false)}
                  />
                )}
                {detail && exampleOpen && (
                  <div className="guide-strip worked">
                    <p>{text(detail.example)}</p>
                    <button onClick={() => open(detail.exampleSource ?? chapter.test)}>
                      {text(['Source', '查看依据'])}
                      <ArrowUpRight size={14} />
                    </button>
                  </div>
                )}
                {detail && !full && reading && !exampleOpen && (
                  <div className="guide-strip">
                    <p>
                      {!selected &&
                        text(['No direct node for this step. ', '本图没有直接对应此步骤的节点。'])}
                      {text(g.hint)}
                    </p>
                  </div>
                )}
                {!detail && !full && step === null && reading && (
                  <div className="guide-strip">
                    <p>
                      {!selected ? (
                        <>
                          {text(['No direct node for this step. ', '本图没有直接对应此步骤的节点。'])}
                          {text(g.hint)}
                        </>
                      ) : view === 'Flow' && active ? (
                        text(active.description)
                      ) : (
                        <>
                          {active && (
                            <button onClick={() => jump(active.key)}>
                              <Workflow size={13} />
                              {text(active.title)}
                            </button>
                          )}
                          {text(g.hint)}
                        </>
                      )}
                    </p>
                    {active && (
                      <div className="guide-controls">
                        <button
                          className="icon"
                          title={text(['Previous mechanism', '上一个机制'])}
                          disabled={activeIndex === 0}
                          onClick={() => jump(stages[activeIndex - 1].key)}
                        >
                          <ChevronLeft />
                        </button>
                        <button
                          className="play-step"
                          title={text(['Show this test step', '演示当前步骤'])}
                          onClick={() => walk(chapter, activeIndex)}
                        >
                          <CirclePlay size={15} />
                          {activeIndex + 1} / {stages.length}
                        </button>
                        <button
                          className="icon"
                          title={text(['Next mechanism', '下一个机制'])}
                          disabled={activeIndex === stages.length - 1}
                          onClick={() => jump(stages[activeIndex + 1].key)}
                        >
                          <ChevronRight />
                        </button>
                      </div>
                    )}
                  </div>
                )}
                <Graph
                  drill={drill}
                  canDrill={(n) => !!child(n)}
                  key={id + view + trail.join('/')}
                  g={g}
                  selected={target.node}
                  pick={pick}
                  focus={focus && !!selected}
                  tour={step !== null}
                />
                {step !== null && (
                  <Walk
                    scenario={chapter.scenario}
                    index={step}
                    steps={chapter.steps}
                    move={(i) => walk(chapter, i)}
                    exit={() => setStep(null)}
                    test={() => open(chapter.test)}
                  />
                )}
              </section>
              {right && !full && selected && (
                <Inspector
                  cross={
                    id === 'runtime'
                      ? () => go(inside(bytecode, ['live', 'transfer']))
                      : id === 'bytecode'
                        ? () => go(inside(runtime, ['park', 'refs']))
                        : undefined
                  }
                  crossTitle={
                    id === 'runtime'
                      ? text(['How Compact computes the masks', '查看 Compact 如何推导掩码'])
                      : text(['How the VM reads the masks', '查看 VM 如何使用掩码'])
                  }
                  drill={child(selected) ? () => drill(selected) : undefined}
                  key={[id, ...trail, view, selected.id, target.extra, target.field].join('/')}
                  field={target.field}
                  meanings={meanings}
                  toggleMeanings={() => setMeanings(!meanings)}
                  extra={target.extra}
                  node={selected}
                  g={g}
                  pick={pick}
                  test={chapter.test}
                  source={open}
                  close={() => setRight(false)}
                />
              )}
            </>
          )}
        </div>
        {dialog && (
          <Modal close={() => open(null)} wide={typeof dialog === 'object'}>
            {dialog === 'glossary' ? (
              <Glossary />
            ) : dialog === 'help' ? (
              <About />
            ) : dialog === 'search' ? (
              <SearchBox
                chapters={chapters}
                go={(t) => {
                  setFull(false)
                  go(t)
                }}
              />
            ) : (
              <Source loc={dialog} />
            )}
          </Modal>
        )}
      </main>
    </LanguageContext.Provider>
  )
}
createRoot(document.getElementById('root')!).render(<App />)
