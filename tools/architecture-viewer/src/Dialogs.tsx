import { details, inside, pathFor } from './details/catalog'
import { guides } from './guides'
import { profiles, groups, names, entries as workspace, type Page, type Excerpt } from './project/catalog'
import { useText, type Label } from './language'
import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react'
import {
  Code2,
  Search,
  X,
  Box,
  ArrowRight,
  FileCode2,
  Check,
  Copy,
  GitCommitHorizontal,
} from 'lucide-react'
import {
  files,
  symbols,
  revision,
  icons,
  type Loc,
  type Chapter,
  type SymbolName,
  type Id,
  type View,
} from './model'

export function Modal({
  close,
  children,
  wide = false,
}: {
  close: () => void
  children: ReactNode
  wide?: boolean
}) {
  const text = useText()
  const ref = useRef<HTMLDialogElement>(null)
  useLayoutEffect(() => {
    ref.current!.showModal()
    ref.current!.querySelector('input')?.focus()
  }, [])
  return (
    <dialog
      className={wide ? 'wide' : ''}
      ref={ref}
      onCancel={close}
      onClick={(e) => {
        if (e.target === ref.current) close()
      }}
    >
      <div className="dialog-inner">
        <button onClick={close} title={text(['Close dialog', '关闭弹窗'])} className="icon close">
          <X />
        </button>
        {children}
      </div>
    </dialog>
  )
}

function tokens(s: string) {
  return s
    .split(
      /(\/\/.*|"(?:[^"\\]|\\.)*"|\b(?:pub|fn|struct|enum|impl|use|let|const|if|match|while|mut|for|in|move|else|return|crate|super|self|type|as|mod|true|false)\b|\b[A-Z]\w*\b)/g,
    )
    .map((t, i) =>
      i % 2 === 0 ? (
        t
      ) : (
        <span
          key={i}
          className={
            t.startsWith('//') ? 'comment' : t.startsWith('"') ? 'string' : /^[A-Z]/.test(t) ? 'ty' : 'kw'
          }
        >
          {t}
        </span>
      ),
    )
}
export function Source({ loc }: { loc: Loc | Excerpt }) {
  const text = useText()
  const [copied, setCopied] = useState(false)
  const { src, path } = 'key' in loc ? files[loc.key] : loc
  const start = 'key' in loc ? 1 : loc.start
  const ref = useRef<HTMLDivElement>(null)
  useEffect(() => {
    ref.current!.scrollTop = (loc.line - start - 3) * 22
  }, [loc])
  return (
    <>
      <div className="file-head">
        <FileCode2 size={18} />
        <code>
          {path}:{loc.line}
        </code>
      </div>
      <div className="source-code" ref={ref}>
        <div>
          {src.split('\n').map((line, i) => (
            <div key={i} className={loc.line === i + start ? 'here' : ''}>
              <i>{i + start}</i>
              {tokens(line)}
            </div>
          ))}
        </div>
      </div>
      <div className="file-foot">
        <GitCommitHorizontal size={17} />
        {revision.slice(0, 9)}
        <button
          className="text"
          onClick={async () => {
            try {
              await navigator.clipboard.writeText(path + ':' + loc.line)
              setCopied(true)
            } catch {
              const r = document.createRange()
              r.selectNodeContents(document.querySelector('.file-head code')!)
              window.getSelection()?.removeAllRanges()
              window.getSelection()?.addRange(r)
            }
          }}
        >
          {copied ? <Check size={15} /> : <Copy size={15} />}
          {text(copied ? ['Copied', '已复制'] : ['Copy location', '复制源码位置'])}
        </button>
      </div>
    </>
  )
}
export type Target = {
  page?: 'system' | 'overview'
  project?: Page
  stage?: string
  trail?: string[]
  id: Id
  view: View
  node: string
  extra?: SymbolName
  field?: string
}
export function SearchBox({ chapters, go }: { chapters: Chapter[]; go: (t: Target) => void }) {
  const text = useText()
  const [query, setQuery] = useState(''),
    [index, setIndex] = useState(0)
  const list = useRef<HTMLDivElement>(null)
  const q = query
    .trim()
    .toLowerCase()
    .replace(/^kagari_[a-z_]+(?=::|$)/, (name) => name.replaceAll('_', '-'))
  const termsOf = (value: Label) => (typeof value === 'string' ? [value] : [...value])
  const entries = chapters.flatMap((c) => {
    const known = new Set<string>()
    const rows = (Object.keys(c.views) as View[]).flatMap((view) =>
      c.views[view].nodes.flatMap((n) => {
        if (!n.version && known.has(n.id)) return []
        known.add(n.id)
        return [
          {
            label: n.version ? text(n.title) + ' · ' + n.version : n.title,
            desc: n.caption,
            icon: icons[n.icon],
            t: { id: c.id, view, node: n.id } as Target,
          },
        ]
      }),
    )
    const types = (Object.keys(symbols) as SymbolName[]).filter((t) =>
      symbols[t].key.startsWith(c.id + '/'),
    )
    const internals = Object.entries(details[c.id]).flatMap(([key, d]) => {
      const trail = pathFor(c.id, key)
      return [
        { label: d.title, desc: d.Flow.hint, icon: icons.Workflow, t: inside(c, trail) },
        ...d.Flow.nodes.map((n) => ({
          label: n.title,
          desc: n.caption,
          icon: icons[n.icon],
          t: inside(c, trail, n.id),
        })),
      ]
    })
    const typeTarget = (t: SymbolName): Target => {
      const main = c.views.Flow.nodes.find((n) => n.types.includes(t))
      if (!main) {
        for (const [key, d] of Object.entries(details[c.id])) {
          if (d.Data.nodes.some((n) => n.id === t))
            return { id: c.id, trail: pathFor(c.id, key), view: 'Data', node: t, extra: t }
        }
      }
      return { id: c.id, view: 'Flow', extra: t, node: main?.id ?? c.steps[0][0] }
    }
    return [
      {
        label: guides[c.id].name,
        desc: 'kagari-' + c.id,
        icon: icons[c.icon],
        t: { page: 'overview' as const, id: c.id, view: 'Flow' as View, node: c.steps[0][0] },
      },
      ...rows,
      ...(q ? internals : []),
      ...types
        .filter((t) => !known.has(t))
        .map((t) => ({
          label: t,
          desc: symbols[t].caption,
          icon: Box,
          t: typeTarget(t),
        })),
      ...types.flatMap((t) =>
        q
          ? symbols[t].fields.map((f) => ({
              label: t + '.' + f.name,
              desc: f.meaning,
              icon: Code2,
              t: { ...typeTarget(t), field: f.name },
            }))
          : [],
      ),
    ]
  })
  function project(kind: Page['kind'], key: string): Target {
    return { id: 'mir', node: '', view: 'Flow', page: 'system', project: { kind, key } }
  }
  const catalog = [
    ...groups.map((g) => ({
      label: g.title,
      desc: g.scope,
      icon: g.icon,
      t: project('subsystem', g.id),
    })),
    ...names.flatMap((key) => {
      const t = project('crate', key)
      return [
        { label: key, desc: profiles[key].name, icon: Box, t },
        ...(q
          ? workspace[key].modules.map((m) => ({
              label: key + '::' + m.name,
              desc: profiles[key].name,
              icon: Code2,
              t: { ...t, project: { ...t.project!, module: m.name } },
            }))
          : []),
      ]
    }),
  ]
  const matches = [...catalog, ...entries]
    .map((e) => {
      const target: Target = e.t
      const mechanism =
        e.t.view === 'Flow' && !('page' in e.t) && !('extra' in e.t)
          ? guides[e.t.id].mechanisms[e.t.node]
          : undefined
      const names = termsOf(e.label).map((label) => label.toLowerCase())
      const hit = names.some((name) => name === q || name.endsWith('::' + q))
        ? 3
        : names.some((name) => name.endsWith('.' + q))
          ? 2
          : names.some((name) => name.startsWith(q))
            ? 1
            : 0
      const search = [
        ...names,
        ...termsOf(e.desc),
        ...(mechanism ? [...termsOf(mechanism.title), ...termsOf(mechanism.description)] : []),
        ...(target.page === 'overview' ? termsOf(guides[e.t.id].exampleTitle) : []),
        ...(target.project?.kind === 'crate' && !names[0].includes('::')
          ? [
              ...termsOf(profiles[target.project.key].purpose),
              profiles[target.project.key].input,
              profiles[target.project.key].output,
            ]
          : []),
        target.project?.key ?? e.t.id,
      ]
        .join(' ')
        .toLowerCase()
      return { ...e, hit, search }
    })
    .filter((e) => e.search.includes(q))
    .sort((a, b) => Number(b.hit) - Number(a.hit))
  useEffect(() => {
    list.current?.children[index]?.scrollIntoView({ block: 'nearest' })
  }, [index, query])
  return (
    <>
      <div className="search-input">
        <Search size={20} />
        <input
          autoFocus
          placeholder={text(['Search modules, nodes, types and fields…', '搜索模块、节点、类型和字段…'])}
          value={query}
          onChange={(e) => {
            setQuery(e.target.value)
            setIndex(0)
          }}
          onKeyDown={(e) => {
            if (e.nativeEvent.isComposing) return
            if (e.key === 'Enter' && matches[index]) {
              e.preventDefault()
              go(matches[index].t)
            }
            if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
              e.preventDefault()
              setIndex(
                Math.max(0, Math.min(matches.length - 1, index + (e.key === 'ArrowDown' ? 1 : -1))),
              )
            }
          }}
        />
      </div>
      <div className="matches" ref={list}>
        {matches.map(({ t, label, desc, icon: Icon }, i) => (
          <button key={i} className={i === index ? 'match' : ''} onClick={() => go(t)}>
            <Icon size={17} />
            {text(label)}
            <small>{text(desc)}</small>
            <ArrowRight size={14} />
          </button>
        ))}
        {!matches.length && <p>{text(['No matching items.', '没有符合条件的结果。'])}</p>}
      </div>
    </>
  )
}
export function About() {
  const text = useText()
  return (
    <div className="about">
      <Code2 size={24} />
      <h2>{text(['Architecture Explorer', '架构浏览器'])}</h2>
      <p>
        {text([
          'The workspace map shows nine subsystems. Examples, source excerpts and detailed diagrams refer to the same committed revision. Walkthroughs explain test cases without executing them.',
          '全景按九个子系统组织工作区。示例、源码片段和详细流程均对应下面的同一份提交。分步演示讲解已有测试，不会现场运行测试。',
        ])}
      </p>
      <code>{revision}</code>
      <h3>{text(['Reading the graph', '读图说明'])}</h3>
      <p>
        {text([
          'Flow shows processing stages. Data follows records through transformations. Ownership follows references from holder to target. Dashed edges mark conditional paths or temporary access. Select a node with an arrow badge to open its internal flow. The parent map returns to the original step.',
          '执行流程图展示处理步骤。数据结构图展示记录如何转换。所有权图的箭头从持有者指向目标。虚线表示条件路径或临时访问。点带箭头标记的节点可以展开内部流程。“上层流程”缩略图能带你回到进入时的位置。',
        ])}
      </p>
      <h3>{text(['Shortcuts', '快捷键'])}</h3>
      {[
        text(['Search|Ctrl K', '搜索|Ctrl K']),
        text(['Pan|Drag canvas', '平移|拖动画布']),
        text(['Zoom|Scroll', '缩放|滚动滚轮']),
        text(['Previous / next step|←  →', '上一步 / 下一步|←  →']),
        text(['Exit or close|Esc', '退出或关闭|Esc']),
      ].map((row) => (
        <div key={row}>
          {row.split('|')[0]}
          <kbd>{row.split('|')[1]}</kbd>
        </div>
      ))}
    </div>
  )
}
