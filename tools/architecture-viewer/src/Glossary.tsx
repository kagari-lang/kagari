import { useState } from 'react'
import { Search } from 'lucide-react'
import { terms } from './terms'
import { useText } from './language'

export function Glossary() {
  const text = useText()
  const [query, setQuery] = useState('')
  const matches = Object.values(terms).filter(({ label, description }) =>
    [...label, ...description].join(' ').toLowerCase().includes(query.toLowerCase().trim()),
  )
  const prompt = text(['Search terms in either language…', '用中文或英文查找术语…'])
  return (
    <div className="glossary">
      <div className="glossary-head">
        <h2>
          {text(['Glossary', '术语表'])}
          <small>{matches.length}</small>
        </h2>
        <p>
          {text([
            'Rust identifiers and source code keep their original spelling.',
            'Rust 标识符和源码保留原文。',
          ])}
        </p>
        <label>
          <Search size={16} />
          <input
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            placeholder={prompt}
            aria-label={prompt}
          />
        </label>
      </div>
      <div className="term-list" key={query}>
        {matches.map(({ label, description }) => (
          <div key={label[0]}>
            <div>
              <strong>{text(label)}</strong>
              {label[0] !== label[1] && <span>{text([label[1], label[0]])}</span>}
            </div>
            <p>{text(description)}</p>
          </div>
        ))}
        {!matches.length && <p>{text(['No matching term.', '没有匹配的术语。'])}</p>}
      </div>
    </div>
  )
}
