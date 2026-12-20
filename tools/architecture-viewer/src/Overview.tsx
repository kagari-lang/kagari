import { details } from './details/catalog'
import {
  ArrowRight,
  ArrowUpRight,
  ChevronRight,
  CirclePlay,
  Code2,
  FlaskConical,
  ListOrdered,
  ShieldCheck,
  Telescope,
  Workflow,
} from 'lucide-react'
import { useText } from './language'
import { icons, type Chapter, type SymbolName } from './model'
import { guides, mechanisms } from './guides'

type Links = { chapters: Chapter[]; enter: (c: Chapter) => void; walk: (c: Chapter) => void }

export function Overview({
  chapter: c,
  chapters,
  enter,
  walk,
  jump,
  start,
  inspect,
  test,
}: {
  chapter: Chapter
  start: () => void
  jump: (key: string) => void
  inspect: (sym: SymbolName) => void
  test: () => void
} & Links) {
  const text = useText(),
    guide = guides[c.id],
    Icon = icons[c.icon],
    related = chapters.find((x) => x.id === guide.handover[0])!
  return (
    <article className={'reader module-page ' + c.color}>
      <div className="intro">
        <div>
          <h1>
            <span className="glyph">
              <Icon size={22} />
            </span>
            {text(guide.name)}
          </h1>
          <p>{text(guide.purpose)}</p>
        </div>
        <button className="start" onClick={start}>
          <Workflow size={16} />
          {text(['Open flow', '查看流程图'])}
          <ArrowRight size={15} />
        </button>
      </div>
      <div className="io">
        <span>{text(c.id === 'runtime' ? ['Candidate', '候选版本'] : ['Input', '输入'])}</span>
        <button onClick={() => inspect(guide.boundary[0])}>
          {guide.boundary[0]}
          <ArrowUpRight size={13} />
        </button>
        <i />
        <ArrowRight size={17} />
        <span>{text(c.id === 'runtime' ? ['Adopted image', '采用的镜像'] : ['Output', '输出'])}</span>
        <button onClick={() => inspect(guide.boundary[1])}>
          {guide.boundary[1]}
          <ArrowUpRight size={13} />
        </button>
      </div>
      <div className="columns">
        <section>
          <h2>
            <ListOrdered size={18} />
            {text(['Processing steps', '处理流程'])}
          </h2>
          <div className="mechanisms">
            {mechanisms(c).map((m, i) => (
              <button key={m.key} onClick={() => jump(m.key)}>
                <span>0{i + 1}</span>
                <div>
                  <div className="mechanism-heading">
                    <strong>{text(m.title)}</strong>
                    {details[c.id][m.key] && (
                      <span>
                        <Workflow size={13} />
                        {text(['Internal flow', '内部流程'])}
                      </span>
                    )}
                  </div>
                  <p>{text(m.description)}</p>
                </div>
                <ChevronRight size={16} />
              </button>
            ))}
          </div>
        </section>
        <section>
          <div className="example">
            <h3>
              <FlaskConical size={15} />
              {text(['Test case', '实际用例'])}
            </h3>
            <h2>{text(guide.exampleTitle)}</h2>
            <div className="trace">
              {guide.trace.map(([label, value]) => (
                <div key={value}>
                  <span>{text(label)}</span>
                  <code>{value}</code>
                </div>
              ))}
            </div>
            <p>{text(guide.explanation)}</p>
            <div className="example-buttons">
              <button onClick={() => walk(c)}>
                <CirclePlay size={16} />
                {text(['Walk through', '分步演示'])}
              </button>
              <button onClick={test}>
                {text(['View test', '查看测试'])}
                <ArrowUpRight size={14} />
              </button>
            </div>
          </div>
          <div className="notes">
            <h3>
              <ShieldCheck size={16} />
              {text(['Contract', '语义约束'])}
            </h3>
            <p>{text(guide.rule)}</p>
            <h3>
              <Code2 size={16} />
              {text(['Implementation', '当前实现'])}
            </h3>
            <p>{text(guide.choice)}</p>
            <details>
              <summary>
                <Telescope size={16} />
                {text(['Open review question', '审查问题 · 待验证'])}
                <ChevronRight size={14} />
              </summary>
              <p>{text(guide.review)}</p>
              {c.id === 'bytecode' && (
                <button onClick={() => inspect('Budget')}>
                  Budget <ArrowUpRight size={13} />
                </button>
              )}
            </details>
          </div>
        </section>
      </div>
      <div className="handover">
        <span>{text(guide.handover[1])}</span>
        <button onClick={() => enter(related)}>
          {text(related.title)}
          <ArrowRight size={15} />
        </button>
      </div>
    </article>
  )
}
