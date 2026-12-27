import i18n from 'i18next'
import { initReactI18next } from 'react-i18next'
import zh from './locales/zh'
import en from './locales/en'
import de from './locales/de'
import {
  DEFAULT_LOCALE,
  LOCALES,
  LOCALE_COOKIE,
  LOCALE_LABELS,
  localeDirection,
  normalizeLocale,
  type Locale,
} from './locales'
import { localeFromAcceptLanguage } from './accept-language'
import { LOCALE_OVERLAYS } from './overlays'

export const LANGUAGES = LOCALES.map((code) => ({
  code,
  label: LOCALE_LABELS[code],
}))

export type LangCode = Locale

const STORAGE_KEY = 'app.lang'

function deepMerge(base: Record<string, unknown>, override: Record<string, unknown>): Record<string, unknown> {
  const out: Record<string, unknown> = { ...base }
  for (const [k, v] of Object.entries(override)) {
    if (v && typeof v === 'object' && !Array.isArray(v) && out[k] && typeof out[k] === 'object') {
      out[k] = deepMerge(out[k] as Record<string, unknown>, v as Record<string, unknown>)
    } else if (v !== undefined) {
      out[k] = v
    }
  }
  return out
}

function readCookie(name: string): string | null {
  try {
    const match = document.cookie.split(';').map((s) => s.trim()).find((s) => s.startsWith(`${name}=`))
    return match ? decodeURIComponent(match.slice(name.length + 1)) : null
  } catch {
    return null
  }
}

function writeCookie(name: string, value: string) {
  try {
    document.cookie = `${name}=${encodeURIComponent(value)}; Path=/; Max-Age=31536000; SameSite=Lax`
  } catch {
    // ignore cookie errors in restricted contexts
  }
}

function detectInitialLang(): LangCode {
  try {
    const fromStorage = normalizeLocale(localStorage.getItem(STORAGE_KEY))
    if (fromStorage) return fromStorage
  } catch {
    // ignore storage errors
  }
  const fromCookie = normalizeLocale(readCookie(LOCALE_COOKIE))
  if (fromCookie) return fromCookie
  const navList = navigator.languages?.length ? navigator.languages.join(',') : navigator.language ?? ''
  return localeFromAcceptLanguage(navList)
}

function applyDocumentLang(lang: LangCode) {
  document.documentElement.lang = lang
  document.documentElement.dir = localeDirection(lang)
}

const resources: Record<string, { translation: Record<string, unknown> }> = {}
for (const code of LOCALES) {
  if (code === 'zh-CN') {
    resources[code] = { translation: zh as unknown as Record<string, unknown> }
  } else if (code === 'en') {
    resources[code] = { translation: en as unknown as Record<string, unknown> }
  } else if (code === 'de') {
    resources[code] = { translation: de as unknown as Record<string, unknown> }
  } else {
    const overlay = LOCALE_OVERLAYS[code]
    resources[code] = {
      translation: overlay
        ? deepMerge(en as unknown as Record<string, unknown>, overlay as Record<string, unknown>)
        : (en as unknown as Record<string, unknown>),
    }
  }
}

const initialLang = detectInitialLang()

i18n
  .use(initReactI18next)
  .init({
    resources,
    lng: initialLang,
    fallbackLng: DEFAULT_LOCALE,
    interpolation: { escapeValue: false },
    returnNull: false,
  })
applyDocumentLang(initialLang)

export function setLanguage(lang: LangCode | 'zh') {
  const canonical = normalizeLocale(lang) ?? DEFAULT_LOCALE
  void i18n.changeLanguage(canonical)
  applyDocumentLang(canonical)
  try {
    localStorage.setItem(STORAGE_KEY, canonical)
  } catch {
    // ignore
  }
  writeCookie(LOCALE_COOKIE, canonical)
}

export function getLanguage(): LangCode {
  return normalizeLocale(i18n.language) ?? DEFAULT_LOCALE
}

export function hasChosenLanguage(): boolean {
  try {
    return normalizeLocale(localStorage.getItem(STORAGE_KEY)) !== null || normalizeLocale(readCookie(LOCALE_COOKIE)) !== null
  } catch {
    return false
  }
}

export function intlLocale(): string {
  const lang = getLanguage()
  return lang === 'en' ? 'en-US' : lang
}

export { LOCALES, LOCALE_COOKIE, LOCALE_LABELS, localeDirection, localeFromAcceptLanguage, normalizeLocale }
export default i18n
