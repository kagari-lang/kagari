import { createContext, useContext } from 'react'

// Rust names and source locations are shared. Explanatory text has two forms.
export type Language = 'en' | 'zh-CN'
export type Label = string | readonly [english: string, chinese: string]

export function textFor(language: Language) {
  return (value: Label) => (typeof value === 'string' ? value : value[language === 'en' ? 0 : 1])
}

export const LanguageContext = createContext<Language>('zh-CN')

export function useText() {
  return textFor(useContext(LanguageContext))
}
