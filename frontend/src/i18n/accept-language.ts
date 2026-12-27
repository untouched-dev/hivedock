import { DEFAULT_LOCALE, LOCALES, type Locale } from './locales'

/**
 * Resolve the best supported locale from an HTTP `Accept-Language` header or
 * `navigator.languages` list, respecting quality weights (`q=0..1`).
 */
export function localeFromAcceptLanguage(value: string | null | undefined): Locale {
  const requested = (value ?? '')
    .split(',')
    .map((part, index) => {
      const [tag, ...parameters] = part.trim().split(';')
      const qualityValue = parameters
        .map((parameter) => parameter.trim().toLowerCase())
        .find((parameter) => parameter.startsWith('q='))
        ?.slice(2)
      const quality = qualityValue === undefined ? 1 : Number(qualityValue)
      return { tag: tag.trim().toLowerCase(), quality, index }
    })
    .filter(({ tag, quality }) => tag && Number.isFinite(quality) && quality > 0 && quality <= 1)
    .sort((a, b) => b.quality - a.quality || a.index - b.index)

  for (const { tag } of requested) {
    if (tag === '*') return DEFAULT_LOCALE

    const exact = LOCALES.find((locale) => locale.toLowerCase() === tag)
    if (exact) return exact

    if (tag.startsWith('zh-hant') || tag.startsWith('zh-tw') || tag.startsWith('zh-hk')) {
      return 'zh-TW'
    }
    if (tag.startsWith('zh')) {
      return 'zh-CN'
    }

    const language = tag.split('-')[0]
    const sameLanguage = LOCALES.find((locale) => locale.toLowerCase().split('-')[0] === language)
    if (sameLanguage) return sameLanguage
  }

  return DEFAULT_LOCALE
}
