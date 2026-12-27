import { useCallback, useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { AlertTriangle, CheckCircle2, Cpu, HeartPulse, Play, PlugZap, RefreshCw } from 'lucide-react'
import { invoke, listen } from '../lib/webBridge'

interface RunnerPreset {
  id: string
  label: string
  binary: string
  base_args: string[]
  resume_flag?: string | null
  mcp_config_hint: string
}

interface LoadedPlugin {
  manifest: { id: string; name: string; version: string; description: string; kind: string; entrypoint: string; enabled: boolean }
  status: string
  reload_count: number
  last_error?: string | null
}

interface DoctorReport {
  overall: string
  version: string
  checks: Array<{ id: string; label: string; status: string; detail: string }>
}

export function AgentsRunners({ active = true }: { active?: boolean }) {
  const { t } = useTranslation()
  const [presets, setPresets] = useState<RunnerPreset[]>([])
  const [plugins, setPlugins] = useState<LoadedPlugin[]>([])
  const [doctor, setDoctor] = useState<DoctorReport | null>(null)
  const [reloading, setReloading] = useState(false)

  const refresh = useCallback(async () => {
    const [pr, pl, dr] = await Promise.all([
      invoke<RunnerPreset[]>('runner_presets'),
      invoke<LoadedPlugin[]>('hotplug_list'),
      invoke<DoctorReport>('system_doctor'),
    ])
    setPresets(pr)
    setPlugins(pl)
    setDoctor(dr)
  }, [])

  useEffect(() => {
    if (!active) return
    void refresh()
  }, [active, refresh])

  useEffect(() => {
    let unlisten: (() => void) | undefined
    void listen('hotplug-updated', () => void refresh()).then((fn) => { unlisten = fn })
    return () => unlisten?.()
  }, [refresh])

  async function reloadPlugins() {
    setReloading(true)
    try {
      await invoke('hotplug_reload_all')
      await refresh()
    } finally {
      setReloading(false)
    }
  }

  return (
    <div className="flex h-full flex-col bg-[var(--app-canvas)]">
      <header className="fluent-page-header flex flex-wrap items-center justify-between border-b border-[var(--app-stroke)] bg-[var(--app-surface)] px-[var(--app-page-gutter)] py-4">
        <div className="min-w-0">
          <h1 className="font-semibold text-[var(--app-text)]">{t('hubPages.agentsRunners.title')}</h1>
          <p className="mt-0.5 text-xs text-[var(--app-secondary)]">{t('hubPages.agentsRunners.subtitle')}</p>
        </div>
        <button
          type="button"
          onClick={() => void reloadPlugins()}
          disabled={reloading}
          className="inline-flex items-center gap-1.5 rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700 disabled:opacity-50"
        >
          <RefreshCw className={`h-3.5 w-3.5 ${reloading ? 'animate-spin' : ''}`} />
          {t('hubPages.agentsRunners.reloadPlugins')}
        </button>
      </header>

      <div className="flex-1 space-y-6 overflow-y-auto px-[var(--app-page-gutter)] py-6">
        <section>
          <h2 className="mb-3 flex items-center gap-2 text-sm font-semibold text-[var(--app-text)]">
            <Cpu className="h-4 w-4 text-[var(--app-accent)]" /> {t('hubPages.agentsRunners.presetsTitle', { count: presets.length })}
          </h2>
          <div className="grid gap-3 md:grid-cols-2 xl:grid-cols-4">
            {presets.map((p) => (
              <div key={p.id} className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-3.5">
                <div className="flex items-center justify-between gap-2">
                  <span className="text-sm font-semibold text-[var(--app-text)]">{p.label}</span>
                  <span className="rounded bg-[var(--app-accent-soft)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--app-accent)]">{p.binary}</span>
                </div>
                <p className="mt-1.5 font-mono text-[10px] text-[var(--app-secondary)]">{t('hubPages.agentsRunners.argsPrefix', { args: p.base_args.join(' ') })}</p>
                <p className="mt-1 font-mono text-[10px] text-[var(--app-secondary)]">{t('hubPages.agentsRunners.mcpPrefix', { hint: p.mcp_config_hint })}</p>
              </div>
            ))}
          </div>
        </section>

        <section>
          <h2 className="mb-3 flex items-center gap-2 text-sm font-semibold text-[var(--app-text)]">
            <PlugZap className="h-4 w-4 text-[var(--app-accent)]" /> {t('hubPages.agentsRunners.pluginsTitle', { count: plugins.length })}
          </h2>
          {plugins.length === 0 ? (
            <div className="rounded-xl border border-dashed border-[var(--app-control-stroke)] bg-[var(--app-surface)] p-6 text-center text-xs text-[var(--app-secondary)]">
              {t('hubPages.agentsRunners.pluginsEmpty')}
            </div>
          ) : (
            <div className="grid gap-3 md:grid-cols-2">
              {plugins.map((pl) => (
                <div key={pl.manifest.id} className="flex items-start justify-between gap-3 rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-3.5 text-xs">
                  <div className="min-w-0">
                    <span className="font-semibold text-[var(--app-text)]">{pl.manifest.name}</span>
                    <span className="ml-2 rounded bg-[var(--app-selected)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--app-secondary)]">{pl.manifest.kind}</span>
                    <p className="mt-1 text-[var(--app-secondary)]">{pl.manifest.description || pl.manifest.entrypoint}</p>
                    <p className="mt-1 font-mono text-[10px] text-[var(--app-secondary)]">{t('hubPages.agentsRunners.reloadsStatus', { count: pl.reload_count, status: pl.status })}</p>
                  </div>
                  <button
                    type="button"
                    onClick={() => void invoke('hotplug_invoke', { id: pl.manifest.id })}
                    className="inline-flex shrink-0 items-center gap-1 rounded-lg bg-blue-600 px-2.5 py-1 text-[11px] font-medium text-white hover:bg-blue-700"
                  >
                    <Play className="h-3 w-3" /> {t('hubPages.agentsRunners.run')}
                  </button>
                </div>
              ))}
            </div>
          )}
        </section>

        {doctor && (
          <section>
            <h2 className="mb-3 flex items-center gap-2 text-sm font-semibold text-[var(--app-text)]">
              <HeartPulse className="h-4 w-4 text-emerald-500" /> {t('hubPages.agentsRunners.doctorTitle', { overall: doctor.overall })}
            </h2>
            <div className="grid gap-2.5 sm:grid-cols-2 lg:grid-cols-3">
              {doctor.checks.map((c) => (
                <div key={c.id} className="flex items-start gap-2.5 rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-3 text-xs">
                  {c.status === 'ok' ? (
                    <CheckCircle2 className="mt-0.5 h-4 w-4 shrink-0 text-emerald-500" />
                  ) : (
                    <AlertTriangle className={`mt-0.5 h-4 w-4 shrink-0 ${c.status === 'error' ? 'text-red-500' : 'text-amber-500'}`} />
                  )}
                  <div className="min-w-0">
                    <p className="font-semibold text-[var(--app-text)]">{c.label}</p>
                    <p className="truncate font-mono text-[10px] text-[var(--app-secondary)]">{c.detail}</p>
                  </div>
                </div>
              ))}
            </div>
          </section>
        )}
      </div>
    </div>
  )
}
