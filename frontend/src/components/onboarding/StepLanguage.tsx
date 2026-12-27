import { useTranslation } from 'react-i18next'
import { ArrowRight, Check, Languages } from 'lucide-react'
import { LANGUAGES, getLanguage, setLanguage, type LangCode } from '../../i18n'

// Each language caption stays written in its own native language before selection.
const CAPTIONS: Record<LangCode, string> = {
  id: 'Gunakan antarmuka dalam Bahasa Indonesia',
  de: 'Oberfläche auf Deutsch verwenden',
  en: 'Use the interface in English',
  'es-ES': 'Usar la interfaz en español',
  fr: 'Utiliser l’interface en français',
  it: 'Usa l’interfaccia in italiano',
  'pt-BR': 'Usar a interface em português (Brasil)',
  tr: 'Arayüzü Türkçe kullan',
  ru: 'Использовать интерфейс на русском',
  uk: 'Використовувати інтерфейс українською',
  ar: 'استخدام الواجهة باللغة العربية',
  fa: 'استفاده از رابط کاربری به زبان فارسی',
  'zh-CN': '使用简体中文界面',
  'zh-TW': '使用繁體中文介面',
  ko: '한국어 인터페이스 사용',
}

const HTML_LANG: Record<LangCode, string> = {
  id: 'id',
  de: 'de',
  en: 'en',
  'es-ES': 'es-ES',
  fr: 'fr',
  it: 'it',
  'pt-BR': 'pt-BR',
  tr: 'tr',
  ru: 'ru',
  uk: 'uk',
  ar: 'ar',
  fa: 'fa',
  'zh-CN': 'zh-CN',
  'zh-TW': 'zh-TW',
  ko: 'ko',
}

/** First-run step 1: pick a language; applies immediately for all following steps. */
export function StepLanguage({ onNext }: { onNext: () => void }) {
  const { t } = useTranslation()
  const current = getLanguage()
  return (
    <div>
      <div className="mb-4 inline-flex rounded-lg bg-blue-50 p-3 text-blue-600 dark:bg-blue-500/15 dark:text-blue-400"><Languages size={26} aria-hidden="true" /></div>
      <h2 className="text-xl font-semibold text-gray-900 dark:text-gray-100">
        <span lang="de">Sprache wählen</span> · <span lang="en">Choose your language</span> · <span lang="zh-CN">选择语言</span>
      </h2>
      <p className="mt-2 text-sm leading-6 text-gray-600 dark:text-gray-300">{t('onboarding.language.hint')}</p>
      <div role="radiogroup" aria-label="Sprache wählen / Choose your language / 选择语言" className="mt-5 grid max-h-72 gap-3 overflow-y-auto pr-1 sm:grid-cols-2">
        {LANGUAGES.map(({ code, label }) => (
          <label key={code} className="relative flex cursor-pointer items-center gap-3 rounded-xl border border-gray-200 p-4 transition-colors hover:bg-gray-50 has-[:checked]:border-blue-500 has-[:checked]:bg-blue-50 has-[:focus-visible]:outline-2 has-[:focus-visible]:outline-offset-2 has-[:focus-visible]:outline-blue-500 dark:border-gray-700 dark:hover:bg-gray-800 dark:has-[:checked]:bg-blue-500/10">
            <input type="radio" name="onboarding-language" value={code} checked={current === code} onChange={() => setLanguage(code)} className="sr-only" />
            <span className="min-w-0 flex-1">
              <span lang={HTML_LANG[code]} className="block text-base font-semibold text-gray-900 dark:text-gray-100">{label}</span>
              <span lang={HTML_LANG[code]} className="mt-0.5 block text-xs text-gray-600 dark:text-gray-300">{CAPTIONS[code]}</span>
            </span>
            {current === code && <Check size={18} className="shrink-0 text-blue-600 dark:text-blue-400" aria-hidden="true" />}
          </label>
        ))}
      </div>
      <button type="button" onClick={onNext} className="mt-5 inline-flex w-full items-center justify-center gap-2 rounded-lg bg-blue-600 px-4 py-2.5 text-sm font-medium text-white hover:bg-blue-500">
        {t('onboarding.language.continue')}<ArrowRight size={16} aria-hidden="true" />
      </button>
    </div>
  )
}
