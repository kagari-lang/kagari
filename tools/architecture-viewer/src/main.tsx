import { useEffect, useMemo, useRef, useState } from 'react'
import { createRoot } from 'react-dom/client'
import {
  Boxes,
  GitCommitHorizontal,
  GitCompare,
  Moon,
  Radar,
  Search,
  Sun,
  Workflow,
  X,
} from 'lucide-react'
import '@fontsource-variable/inter/wght.css'
import '@fontsource-variable/jetbrains-mono/wght.css'
import './style.css'
import { LanguageContext, textFor, type Label, type Language } from './language'
import { PipelineView } from './PipelineView'
import { TypesView } from './TypesView'
import { DiffView } from './DiffView'
import { RadarView } from './RadarView'
import { data, shortCrate, type ViewTab } from './types'

const lightMark = new URL('../../../assets/brand/mark.svg', import.meta.url).href
const darkMark = new URL('../../../assets/brand/mark-dark.svg', import.meta.url).href
const favicon = new URL('../../../assets/brand/favicon.svg', import.meta.url).href

function parseHash(): { tab: ViewTab; typeId: string } {
  const raw = location.hash.replace(/^#/, '')
  const [first, ...rest] = raw.split('/')
  const valid: ViewTab[] = ['pipeline', 'types', 'diff', 'radar']
  const tab = valid.includes(first as ViewTab) ? (first as ViewTab) : 'pipeline'
  const typeId = rest.length ? decodeURIComponent(rest.join('/')) : ''
  return { tab, typeId }
}

function SearchModal({
  onClose,
  onOpenType,
}: {
  onClose: () => void
  onOpenType: (id: string) => void
}) {
  const [query, setQuery] = useState('')
  const [idx, setIdx] = useState(0)
  const inputRef = useRef<HTMLInputElement>(null)
  useEffect(() => {
    inputRef.current?.focus()
  }, [])

  const matches = useMemo(() => {
    const q = query.trim().toLowerCase()
    const all = Object.values(data.types)
    if (!q) return all.slice().sort((a, b) => b.centrality - a.centrality).slice(0, 30)
    return all
      .filter(
        (t) =>
          `${t.name} ${t.crate} ${t.module} ${t.doc}`.toLowerCase().includes(q) ||
          t.fields.some((f) => f.name.toLowerCase().includes(q)),
      )
      .sort((a, b) => {
        const aExact = a.name.toLowerCase().startsWith(q) ? 1 : 0
        const bExact = b.name.toLowerCase().startsWith(q) ? 1 : 0
        return bExact - aExact || b.centrality - a.centrality
      })
      .slice(0, 40)
  }, [query])

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal-box" onClick={(e) => e.stopPropagation()}>
        <div className="modal-search-bar">
          <Search size={17} />
          <input
            ref={inputRef}
            value={query}
            onChange={(e) => {
              setQuery(e.target.value)
              setIdx(0)
            }}
            onKeyDown={(e) => {
              if (e.key === 'Escape') onClose()
              if (e.key === 'ArrowDown') {
                e.preventDefault()
                setIdx((i) => Math.min(matches.length - 1, i + 1))
              }
              if (e.key === 'ArrowUp') {
                e.preventDefault()
                setIdx((i) => Math.max(0, i - 1))
              }
              if (e.key === 'Enter' && matches[idx]) {
                onOpenType(matches[idx].id)
                onClose()
              }
            }}
            placeholder="Search struct / enum / trait / field name…"
          />
          <button type="button" className="icon-btn" onClick={onClose}>
            <X size={16} />
          </button>
        </div>
        <div className="modal-results">
          {matches.map((item, i) => (
            <button
              key={item.id}
              type="button"
              className={'modal-row' + (i === idx ? ' active' : '')}
              onClick={() => {
                onOpenType(item.id)
                onClose()
              }}
            >
              <span className="vis-pill">{item.kind}</span>
              <code>{item.name}</code>
              <small>{shortCrate(item.crate)}</small>
              <span className="modal-doc">{item.doc || `${item.fieldCount} fields`}</span>
            </button>
          ))}
          {!matches.length && <p className="empty-hint" style={{ padding: 16 }}>No matches.</p>}
        </div>
      </div>
    </div>
  )
}

function App() {
  const [route, setRoute] = useState(parseHash)
  const [light, setLight] = useState(() => localStorage.getItem('kagari-theme') !== 'dark')
  const [language, setLanguage] = useState<Language>(() =>
    localStorage.getItem('kagari-language') === 'en' ? 'en' : 'zh-CN',
  )
  const [searchOpen, setSearchOpen] = useState(false)
  const t = textFor(language)

  useEffect(() => {
    document.documentElement.lang = language
    document.title = 'Kagari · ' + t(['Architecture X-Ray', '全自动架构浏览器'])
  }, [language])

  useEffect(() => {
    const onHash = () => setRoute(parseHash())
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') {
        e.preventDefault()
        setSearchOpen((v) => !v)
      }
    }
    window.addEventListener('hashchange', onHash)
    window.addEventListener('keydown', onKey)
    return () => {
      window.removeEventListener('hashchange', onHash)
      window.removeEventListener('keydown', onKey)
    }
  }, [])

  function navigate(tab: ViewTab, typeId = '') {
    const hash = '#' + tab + (typeId ? '/' + encodeURIComponent(typeId) : '')
    if (location.hash !== hash) location.hash = hash
    setRoute({ tab, typeId })
  }

  function openType(id: string) {
    navigate('types', id)
  }

  const navItems: { id: ViewTab; label: Label; icon: typeof Workflow; badge?: string }[] = [
    { id: 'pipeline', label: ['Type Pipeline', '核心流程与类型流转'], icon: Workflow },
    {
      id: 'types',
      label: ['Data Structures', '核心数据结构'],
      icon: Boxes,
      badge: String(data.totals.pubTypes),
    },
    {
      id: 'diff',
      label: ['New Types & Diff', '新增结构与演进 Diff'],
      icon: GitCompare,
      badge: data.diff.hasBase ? `+${data.diff.addedTotal ?? data.diff.addedTypes.length}` : undefined,
    },
    {
      id: 'radar',
      label: ['Over-Engineering Radar', '过度设计与膨胀雷达'],
      icon: Radar,
      badge: String(data.radar.singleConsumerSubmodules.length),
    },
  ]

  const ThemeIcon = light ? Moon : Sun

  return (
    <LanguageContext.Provider value={language}>
      <link rel="icon" type="image/svg+xml" href={favicon} />
      <div className={'app-shell ' + (light ? 'light' : 'dark')}>
        <header className="top-header">
          <div className="brand-group">
            <img src={light ? lightMark : darkMark} width="30" height="30" alt="" />
            <strong>Kagari</strong>
            <span className="brand-sub">{t(['Auto Architecture', '全自动架构浏览器'])}</span>
          </div>

          <nav className="top-nav">
            {navItems.map((item) => {
              const Icon = item.icon
              return (
                <button
                  key={item.id}
                  type="button"
                  className={'nav-tab' + (route.tab === item.id ? ' active' : '')}
                  onClick={() => navigate(item.id, item.id === 'types' ? route.typeId : '')}
                >
                  <Icon size={15} />
                  <span>{t(item.label)}</span>
                  {item.badge && <b>{item.badge}</b>}
                </button>
              )
            })}
          </nav>

          <div className="top-right">
            <button type="button" className="search-trigger" onClick={() => setSearchOpen(true)}>
              <Search size={14} />
              <span>{t(['Search types…', '搜类型/字段…'])}</span>
              <kbd>Ctrl K</kbd>
            </button>
            <span className="rev-pill" title={`${data.revision} (${data.revDate})\n${data.revSubject}`}>
              <GitCommitHorizontal size={14} />
              <code>{data.shortRev}</code>
            </span>
            <div className="lang-switch">
              {(['zh-CN', 'en'] as const).map((lang) => (
                <button
                  key={lang}
                  type="button"
                  className={language === lang ? 'active' : ''}
                  onClick={() => {
                    localStorage.setItem('kagari-language', lang)
                    setLanguage(lang)
                  }}
                >
                  {lang === 'en' ? 'EN' : '简中'}
                </button>
              ))}
            </div>
            <button
              type="button"
              className="icon-btn"
              title={t(light ? ['Dark theme', '深色主题'] : ['Light theme', '浅色主题'])}
              onClick={() => {
                localStorage.setItem('kagari-theme', light ? 'dark' : 'light')
                setLight(!light)
              }}
            >
              <ThemeIcon size={16} />
            </button>
          </div>
        </header>

        <main className="main-scroll">
          {route.tab === 'pipeline' && <PipelineView openType={openType} />}
          {route.tab === 'types' && (
            <TypesView selectedId={route.typeId} onSelect={(id) => navigate('types', id)} />
          )}
          {route.tab === 'diff' && <DiffView openType={openType} />}
          {route.tab === 'radar' && <RadarView openType={openType} />}
        </main>

        {searchOpen && <SearchModal onClose={() => setSearchOpen(false)} onOpenType={openType} />}
      </div>
    </LanguageContext.Provider>
  )
}

createRoot(document.getElementById('root')!).render(<App />)
