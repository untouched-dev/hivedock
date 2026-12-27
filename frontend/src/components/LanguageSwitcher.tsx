import { useState, useRef, useEffect } from 'react'
import { useTranslation } from 'react-i18next'
import { Languages, Check } from 'lucide-react'
import { LANGUAGES, setLanguage, getLanguage, type LangCode } from '../i18n'

export function LanguageSwitcher() {
  const { i18n } = useTranslation()
  const [open, setOpen] = useState(false)
  const ref = useRef<HTMLDivElement>(null)
  const current = getLanguage()

  useEffect(() => {
    function onClick(e: MouseEvent) {
      if (ref.current && !ref.current.contains(e.target as Node)) setOpen(false)
    }
    document.addEventListener('mousedown', onClick)
    return () => document.removeEventListener('mousedown', onClick)
  }, [])

  function pick(code: LangCode) {
    setLanguage(code)
    setOpen(false)
  }

  void i18n.language

  return (
    <div ref={ref} className="relative">
      <button
        type="button"
        onClick={() => setOpen((o) => !o)}
        className="app-icon-button"
        title={LANGUAGES.find((l) => l.code === current)?.label}
        aria-label={LANGUAGES.find((l) => l.code === current)?.label ?? 'Language'}
      >
        <Languages className="h-4 w-4" />
      </button>
      {open && (
        <div className="absolute bottom-full end-0 z-50 mb-1 max-h-72 min-w-[180px] overflow-y-auto rounded-lg border border-gray-200 bg-white py-1 shadow-lg dark:border-gray-700 dark:bg-gray-800">
          {LANGUAGES.map((lang) => (
            <button
              key={lang.code}
              type="button"
              onClick={() => pick(lang.code)}
              className={`flex w-full items-center justify-between gap-2 px-3 py-1.5 text-sm transition-colors ${
                current === lang.code
                  ? 'text-blue-600 dark:text-blue-400'
                  : 'text-gray-600 hover:bg-gray-100 dark:text-gray-300 dark:hover:bg-gray-700'
              }`}
            >
              <span className="truncate">{lang.label}</span>
              {current === lang.code && <Check className="h-3.5 w-3.5 shrink-0" />}
            </button>
          ))}
        </div>
      )}
    </div>
  )
}
