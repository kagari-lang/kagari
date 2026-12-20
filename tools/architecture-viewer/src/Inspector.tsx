import { useText, type Label } from './language'
import { useState, useRef, useLayoutEffect } from 'react'
import { icons, symbols, files, type Loc, type Placed, type Graph, type SymbolName } from './model'
import {
  X,
  ChevronRight,
  ChevronDown,
  ArrowUpRight,
  PanelRight,
  Box,
  ArrowLeft,
  ArrowDownRight,
  ArrowUpLeft,
  Code2,
  FlaskConical,
  ChevronLeft,
  Check,
} from 'lucide-react'

function fieldHint(s: Loc, field: { line: number; name: string }) {
  const lines = files[s.key].src.split('\n')
  const docs = []
  for (let index = field.line - 2; index >= 0 && lines[index].trimStart().startsWith('///'); index--) {
    docs.unshift(lines[index].trimStart().slice(3).trim())
  }
  return docs.join(' ')
}

type Props = {
  cross?: () => void
  crossTitle: string
  drill?: () => void
  node: Placed
  g: Graph
  pick: (n: Placed) => void
  source: (loc: Loc) => void
  close: () => void
  test: Loc
  field?: string
  meanings: boolean
  toggleMeanings: () => void
  extra?: SymbolName
}
export function Inspector({
  cross,
  crossTitle,
  drill,
  node,
  g,
  pick,
  source,
  close,
  test,
  extra,
  field,
  meanings,
  toggleMeanings,
}: Props) {
  const text = useText()
  const [stack, setStack] = useState<SymbolName[]>(extra ? [extra] : [])
  const [expanded, setExpanded] = useState<SymbolName | undefined>(extra ?? node.types[0])
  const current = stack.at(-1)
  const highlight = useRef<HTMLDivElement>(null)
  useLayoutEffect(() => {
    highlight.current?.scrollIntoView({ block: 'nearest' })
  }, [current, field, expanded])
  const testName = files[test.key].src.split('\n')[test.line - 1].split('fn ')[1].split('(')[0]
  const tests: Partial<Record<Loc['key'], string>> = {
    'mir/passes/cleanup_tests': '合并取值相同的汇合参数，并保留第一次可能触发的陷阱',
    'bytecode/verify/tests/async_cases': '区分恢复时的观察值和 Await 写入前的旧值',
    'runtime/vm/tests/async_execution': '已挂起和未启动的 Future 保留旧恢复代码，并调用当前辅助函数',
  }
  const detail = current ? symbols[current] : null
  const loc = detail ?? node.loc
  const Icon = current ? Box : icons[node.icon]
  const links = g.edges.filter(([a, b]) => a !== b && (a === node.id || b === node.id))
  function follow(t: SymbolName) {
    // Prefer the edge from this holder when two versions share a Rust type.
    const target =
      g.nodes.find((n) => n.title === t && links.some(([a, b]) => a === node.id && b === n.id)) ??
      g.nodes.find((n) => n.id === t)
    if (target && target.id !== node.id) {
      pick(target)
      return
    }
    setStack((prev) => (prev.includes(t) ? prev.slice(0, prev.indexOf(t) + 1) : [...prev, t]))
    setExpanded(t)
  }
  return (
    <aside className="inspector">
      <div className="inspector-head">
        <PanelRight size={16} />
        {text(['Inspector', '节点详情'])}
        <button className="icon" title={text(['Close inspector', '关闭详情'])} onClick={close}>
          <X />
        </button>
      </div>
      <div className="scroll" key={current}>
        <div className="detail">
          {current && (
            <button
              className="back"
              onClick={() => {
                setStack(stack.slice(0, -1))
                setExpanded(stack.at(-2) ?? node.types[0])
              }}
            >
              <ArrowLeft size={15} />
              {stack.at(-2) ?? text(node.title)}
            </button>
          )}
          <div className={'object-title ' + (current ? 'blue' : node.color)}>
            <span className="glyph">
              <Icon size={20} />
            </span>
            <div>
              <h2>{current ?? text(node.title) + (node.version ? ' · ' + node.version : '')}</h2>
              <div className="role">
                {text([
                  detail?.kind ?? node.role,
                  (
                    { operation: '操作', struct: '结构体', enum: '枚举', function: '函数' } as Record<
                      string,
                      string
                    >
                  )[(detail?.kind ?? node.role).toLowerCase()],
                ])}
              </div>
            </div>
          </div>
          {current ? <p>{text(symbols[current].caption)}</p> : <p>{text(node.summary)}</p>}
          <button className="source-link" title={files[loc.key].path} onClick={() => source(loc)}>
            <Code2 size={16} />
            <code>
              {loc.key.startsWith('bytecode/') && test.key.startsWith('runtime/') ? 'bytecode/' : ''}
              {loc.key.split('/').slice(1).join('/')}.rs:{loc.line}
            </code>
            <ArrowUpRight size={15} />
          </button>
          {cross && (current ? current === 'ParkLiveness' : node.types.includes('ParkLiveness')) && (
            <button className="drill cross" onClick={cross}>
              {crossTitle}
              <ArrowUpRight size={14} />
            </button>
          )}
          {!current && drill && (
            <button className="drill" onClick={drill}>
              {text(['Explore this step', '展开内部流程'])}
              <ChevronRight size={15} />
            </button>
          )}
        </div>
        <div className="detail">
          <div className="type-toolbar">
            <h3>
              {text(['Data structures', '数据结构'])} <b>{current ? 1 : node.types.length}</b>
            </h3>
            <button className="explain" role="switch" aria-checked={meanings} onClick={toggleMeanings}>
              {text(['Definitions', '字段释义'])}
              <i />
            </button>
          </div>
          <div className="types">
            {(current ? [current] : node.types).map((t) => {
              const s = symbols[t],
                open = expanded === t
              const Chevron = open ? ChevronDown : ChevronRight
              return (
                <div className={'type ' + (open ? 'open' : '')} key={t}>
                  <div className="type-heading">
                    <button aria-expanded={open} onClick={() => setExpanded(open ? undefined : t)}>
                      <Chevron size={14} />
                      <Box size={15} />
                      {t}
                    </button>
                    <button
                      className="icon"
                      title={text(['Open ' + t + ' definition', '查看 ' + t + ' 的定义'])}
                      onClick={() => source(s)}
                    >
                      <ArrowUpRight />
                    </button>
                  </div>
                  {open && (
                    <div className="fields">
                      {s.fields.map((f) => (
                        <div
                          key={f.name}
                          ref={extra === t && field === f.name ? highlight : null}
                          data-hit={(extra === t && field === f.name) || undefined}
                          className={meanings ? 'explained' : ''}
                        >
                          <div className={'field' + (f.name.length + f.type.length > 31 ? ' long' : '')}>
                            <button
                              title={
                                fieldHint(s, f) ||
                                text(['View ' + f.name + ' in source', '在源码中查看 ' + f.name])
                              }
                              onClick={() => source({ ...s, line: f.line })}
                            >
                              {f.name}
                            </button>
                            <span>
                              {f.type.split(/(\b[A-Za-z_]\w*\b)/).map((word, i) => {
                                const name =
                                  t === 'Analysis' && word === 'Block' ? 'liveness::Block' : word
                                return Object.hasOwn(symbols, name) && name !== t ? (
                                  <button
                                    key={i}
                                    title={text(['Inspect ' + name, '查看 ' + name])}
                                    onClick={() => follow(name as SymbolName)}
                                  >
                                    {word}
                                  </button>
                                ) : (
                                  word
                                )
                              })}
                            </span>
                          </div>
                          {meanings && <div className="meaning">{text(f.meaning)}</div>}
                        </div>
                      ))}
                    </div>
                  )}
                </div>
              )
            })}
          </div>
        </div>
        {!current && links.length > 0 && (
          <div className="detail">
            <h3>
              {text(['Connections', '相邻节点'])} <b>{links.length}</b>
            </h3>
            {links.map(([a, b, relation]) => {
              const out = a === node.id
              const item = g.nodes.find((n) => n.id === (out ? b : a))!
              const Icon = out ? ArrowDownRight : ArrowUpLeft
              return (
                <button key={a + b} className="connection" onClick={() => pick(item)}>
                  <Icon size={15} />
                  <i className={item.color} />
                  {text(item.title)}
                  {item.version && ' · ' + item.version}
                  <small title={relation ? text(relation) : undefined}>
                    {relation ? text(relation) : text(out ? ['Out', '出边'] : ['In', '入边'])}
                  </small>
                </button>
              )
            })}
          </div>
        )}
        <div className="detail">
          <h3>{text(['Related test', '相关测试'])}</h3>
          <button className="test" title={testName} onClick={() => source(test)}>
            <FlaskConical size={16} />
            <span>{text([testName.replaceAll('_', ' '), tests[test.key] ?? testName])}</span>
            <ArrowUpRight size={14} />
          </button>
        </div>
      </div>
    </aside>
  )
}
export function Walk({
  steps,
  index,
  move,
  exit,
  scenario,
  test,
}: {
  steps: [string, Label][]
  index: number
  move: (i: number) => void
  exit: () => void
  scenario: Label
  test: () => void
}) {
  const text = useText()
  const last = index === steps.length - 1
  return (
    <div className="walk">
      <div className="walk-head">
        <b>{text(scenario)}</b>
        <span>
          {index + 1} / {steps.length}
        </span>
        <button className="icon" onClick={exit} title={text(['End walkthrough', '结束演示'])}>
          <X />
        </button>
      </div>
      <div className="progress">
        {steps.map(([id], i) => (
          <button
            key={id}
            aria-label={text(['Step ' + (i + 1), '第 ' + (i + 1) + ' 步'])}
            className={i <= index ? 'filled' : ''}
            onClick={() => move(i)}
          />
        ))}
      </div>
      <p>{text(steps[index][1])}</p>
      <div className="walk-actions">
        <button className="text" onClick={test}>
          <FlaskConical size={14} />
          {text(['Open test', '查看测试'])}
        </button>
        <button
          className="icon"
          title={text(['Previous step', '上一步'])}
          disabled={!index}
          onClick={() => move(index - 1)}
        >
          <ChevronLeft />
        </button>
        <button className="primary" onClick={() => (last ? exit() : move(index + 1))}>
          {text(last ? ['Finish', '完成'] : ['Next', '下一步'])}
          {last ? <Check size={15} /> : <ChevronRight size={15} />}
        </button>
      </div>
    </div>
  )
}
