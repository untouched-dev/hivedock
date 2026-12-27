import { useState, type FormEvent } from 'react'
import { useTranslation } from 'react-i18next'
import { KeyRound, Loader2, Mail, ShieldCheck } from 'lucide-react'
import { LanguageSwitcher } from './LanguageSwitcher'

interface LoginScreenProps {
  mailConfigured: boolean
  onAuthenticated: (email: string) => void
}

export function LoginScreen({ mailConfigured, onAuthenticated }: LoginScreenProps) {
  const { t } = useTranslation()
  const [email, setEmail] = useState('')
  const [apiKey, setApiKey] = useState('')
  const [mode, setMode] = useState<'apikey' | 'challenge'>('apikey')
  const [busy, setBusy] = useState(false)
  const [sending, setSending] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [notice, setNotice] = useState<string | null>(null)

  async function handleLogin(e: FormEvent) {
    e.preventDefault()
    setError(null)
    setNotice(null)
    if (!email.trim() || !apiKey.trim()) {
      setError(t('auth.missingFields'))
      return
    }
    setBusy(true)
    try {
      const endpoint = mode === 'challenge' ? '/api/auth/verify-challenge' : '/api/auth/login'
      const body =
        mode === 'challenge'
          ? { email: email.trim(), challenge: apiKey.trim() }
          : { email: email.trim(), api_key: apiKey.trim() }
      const resp = await fetch(endpoint, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json', 'X-Requested-With': 'HiveDock' },
        body: JSON.stringify(body),
      })
      const data = await resp.json()
      if (!resp.ok || !data.ok) {
        setError(data.error || `HTTP ${resp.status}`)
        return
      }
      onAuthenticated((data.email as string) || email.trim())
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
    } finally {
      setBusy(false)
    }
  }

  async function handleSendChallenge() {
    setError(null)
    setNotice(null)
    if (!email.trim()) {
      setError(t('auth.missingEmail'))
      return
    }
    setSending(true)
    try {
      const resp = await fetch('/api/auth/email-challenge', {
        method: 'POST',
        headers: { 'Content-Type': 'application/json', 'X-Requested-With': 'HiveDock' },
        body: JSON.stringify({ email: email.trim() }),
      })
      const data = await resp.json()
      if (!resp.ok || !data.ok) {
        setError(data.error || `HTTP ${resp.status}`)
        return
      }
      setMode('challenge')
      setApiKey('')
      setNotice(t('auth.sendKeySuccess'))
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
    } finally {
      setSending(false)
    }
  }

  return (
    <div className="flex min-h-screen items-center justify-center bg-[var(--app-canvas)] px-4">
      <div className="w-full max-w-md rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-6 shadow-lg">
        <div className="mb-4 flex items-center justify-end">
          <LanguageSwitcher />
        </div>
        <div className="mb-6 flex flex-col items-center text-center">
          <div className="mb-3 flex h-11 w-11 items-center justify-center rounded-xl bg-[var(--app-accent-soft)] text-[var(--app-accent)]">
            <ShieldCheck className="h-6 w-6" aria-hidden="true" />
          </div>
          <h1 className="text-lg font-semibold text-[var(--app-text)]">HiveDock</h1>
          <p className="mt-1 text-xs text-[var(--app-secondary)]">{t('auth.subtitle')}</p>
        </div>

        <form onSubmit={(e) => void handleLogin(e)} className="space-y-4">
          <div>
            <label htmlFor="hd-login-email" className="mb-1 block text-xs font-medium text-[var(--app-text)]">
              {t('auth.emailLabel')}
            </label>
            <div className="relative">
              <Mail className="pointer-events-none absolute start-3 top-2.5 h-4 w-4 text-[var(--app-secondary)]" aria-hidden="true" />
              <input
                id="hd-login-email"
                type="email"
                value={email}
                onChange={(e) => setEmail(e.target.value)}
                placeholder={t('auth.emailPlaceholder')}
                autoComplete="email"
                className="w-full rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] py-2 pe-3 ps-9 text-sm text-[var(--app-text)] placeholder:text-[var(--app-tertiary)] focus:border-[var(--app-accent)] focus:outline-none focus-visible:ring-2 focus-visible:ring-[var(--app-accent)]"
              />
            </div>
          </div>

          <div>
            <label htmlFor="hd-login-secret" className="mb-1 block text-xs font-medium text-[var(--app-text)]">
              {mode === 'challenge' ? t('auth.challengeLabel') : t('auth.apiKeyLabel')}
            </label>
            <div className="relative">
              <KeyRound className="pointer-events-none absolute start-3 top-2.5 h-4 w-4 text-[var(--app-secondary)]" aria-hidden="true" />
              <input
                id="hd-login-secret"
                type="password"
                value={apiKey}
                onChange={(e) => setApiKey(e.target.value)}
                placeholder={mode === 'challenge' ? 'hdc_...' : t('auth.apiKeyPlaceholder')}
                autoComplete="current-password"
                className="w-full rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] py-2 pe-3 ps-9 font-mono text-sm text-[var(--app-text)] placeholder:text-[var(--app-tertiary)] focus:border-[var(--app-accent)] focus:outline-none focus-visible:ring-2 focus-visible:ring-[var(--app-accent)]"
              />
            </div>
          </div>

          {error && (
            <div
              role="alert"
              aria-live="assertive"
              className="rounded-lg border border-red-500/30 bg-red-500/10 px-3 py-2 text-xs text-red-700 dark:text-red-300"
            >
              {error}
            </div>
          )}
          {notice && (
            <div
              role="status"
              aria-live="polite"
              className="rounded-lg border border-emerald-500/30 bg-emerald-500/10 px-3 py-2 text-xs text-emerald-700 dark:text-emerald-300"
            >
              {notice}
            </div>
          )}

          <button
            type="submit"
            disabled={busy}
            className="flex w-full items-center justify-center gap-2 rounded-lg bg-blue-600 px-4 py-2 text-sm font-medium text-white transition hover:bg-blue-700 disabled:opacity-50"
          >
            {busy && <Loader2 className="h-4 w-4 animate-spin" aria-hidden="true" />}
            {t('auth.signIn')}
          </button>

          {mailConfigured && (
            <button
              type="button"
              disabled={sending}
              onClick={() => void handleSendChallenge()}
              className="flex w-full items-center justify-center gap-2 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] px-4 py-2 text-xs font-medium text-[var(--app-text)] transition hover:bg-[var(--app-hover)] disabled:opacity-50"
            >
              {sending ? <Loader2 className="h-3.5 w-3.5 animate-spin" aria-hidden="true" /> : <Mail className="h-3.5 w-3.5" aria-hidden="true" />}
              {t('auth.sendKey')}
            </button>
          )}
        </form>
      </div>
    </div>
  )
}
