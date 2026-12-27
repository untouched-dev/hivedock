/**
 * 15-language locale registry aligned with bkg-know2plan's i18n architecture,
 * extended with German (`de`) and kept backward-compatible with legacy `zh`.
 *
 * Ordering follows self-name script order: Latin -> Cyrillic -> Arabic -> CJK -> Korean.
 */

export const LOCALES = [
  'id',
  'de',
  'en',
  'es-ES',
  'fr',
  'it',
  'pt-BR',
  'tr',
  'ru',
  'uk',
  'ar',
  'fa',
  'zh-CN',
  'zh-TW',
  'ko',
] as const

export type Locale = (typeof LOCALES)[number]

export const DEFAULT_LOCALE: Locale = 'de'

/** Cookie persisted across reloads and read by the login screen / server. */
export const LOCALE_COOKIE = 'HIVEDOCK_LOCALE'

/** Native display name for each supported locale. */
export const LOCALE_LABELS: Record<Locale, string> = {
  id: 'Bahasa Indonesia',
  de: 'Deutsch',
  en: 'English',
  'es-ES': 'Español (España)',
  fr: 'Français',
  it: 'Italiano',
  'pt-BR': 'Português (Brasil)',
  tr: 'Türkçe',
  ru: 'Русский',
  uk: 'Українська',
  ar: 'العربية',
  fa: 'فارسی',
  'zh-CN': '简体中文',
  'zh-TW': '繁體中文（台灣）',
  ko: '한국어',
}

/** Explicit right-to-left locale list. */
export const RTL_LOCALES: readonly Locale[] = ['ar', 'fa']

export function isLocale(value: string | undefined | null): value is Locale {
  return value != null && (LOCALES as readonly string[]).includes(value)
}

/** Map legacy short codes (`zh`) and case variants onto canonical `Locale`. */
export function normalizeLocale(value: string | undefined | null): Locale | null {
  if (!value) return null
  const trimmed = value.trim()
  if (isLocale(trimmed)) return trimmed
  const lower = trimmed.toLowerCase()
  if (lower === 'zh' || lower === 'zh-hans' || lower === 'zh-cn') return 'zh-CN'
  if (lower === 'zh-hant' || lower === 'zh-tw' || lower === 'zh-hk') return 'zh-TW'
  const exact = LOCALES.find((loc) => loc.toLowerCase() === lower)
  if (exact) return exact
  const base = lower.split('-')[0]
  return LOCALES.find((loc) => loc.toLowerCase().split('-')[0] === base) ?? null
}

export function localeDirection(locale: Locale): 'ltr' | 'rtl' {
  return RTL_LOCALES.includes(locale) ? 'rtl' : 'ltr'
}
