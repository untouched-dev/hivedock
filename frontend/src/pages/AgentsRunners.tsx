import { useCallback, useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { CheckCircle2, Cpu, HeartPulse, Play, PlugZap, RefreshCw, AlertTriangle } from 'lucide-react'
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
    <div className="flex flex-1 flex-col overflow-hidden">
      <header
        className="flex flex-wrap items-center justify-between gap-3 border-b border-gray-200 bg-white py-3.5 dark:border-gray-800 dark:bg-gray-900"
        style={{ paddingInline: 'var(--app-page-gutter)' }}
      >
        <div className="flex items-center gap-3">
          <div className="flex h-9 w-9 items-center justify-center rounded-xl bg-violet-100 text-violet-700 dark:bg-violet-900/40 dark:text-violet-300">
            <Cpu className="h-5 w-5" />
          </div>
          <div>
            <h1 className="text-base font-semibold text-gray-900 dark:text-gray-100">
              {t('nav.agentsRunners')}
            </h1>
            <p className="text-xs text-gray-500 dark:text-gray-400">
              8 Native CLI Runner Presets · Hot-Load Plugins · System Doctor Diagnostics
            </p>
          </div>
        </div>
        <button
          type="button"
          onClick={() => void reloadPlugins()}
          disabled={reloading}
          className="inline-flex items-center gap-1.5 rounded-lg bg-violet-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-violet-500 disabled:opacity-50"
        >
          <RefreshCw className={`h-3.5 w-3.5 ${reloading ? 'animate-spin' : ''}`} />
          Hot-Reload Plugins
        </button>
      </header>

      <div className="flex-1 space-y-5 overflow-y-auto py-4" style={{ paddingInline: 'var(--app-page-gutter)' }}>
        <section>
          <h2 className="mb-2.5 flex items-center gap-2 text-sm font-semibold text-gray-900 dark:text-gray-100">
            <Cpu className="h-4 w-4 text-violet-500" /> CLI Runner Presets ({presets.length})
          </h2>
          <div className="grid gap-3 md:grid-cols-2 xl:grid-cols-4">
            {presets.map((p) => (
              <div key={p.id} className="rounded-xl border border-gray-200 bg-white p-3.5 dark:border-gray-800 dark:bg-gray-900">
                <div className="flex items-center justify-between">
                  <span className="text-sm font-semibold text-gray-900 dark:text-gray-100">{p.label}</span>
                  <span className="rounded bg-violet-100 px-1.5 py-0.5 font-mono text-[10px] text-violet-800 dark:bg-violet-900/40 dark:text-violet-300">{p.binary}</span>
                </div>
                <p className="mt-1.5 font-mono text-[10px] text-gray-500">args: {p.base_args.join(' ')}</p>
                <p className="mt-1 font-mono text-[10px] text-gray-400">MCP: {p.mcp_config_hint}</p>
              </div>
            ))}
          </div>
        </section>

        <section>
          <h2 className="mb-2.5 flex items-center gap-2 text-sm font-semibold text-gray-900 dark:text-gray-100">
            <PlugZap className="h-4 w-4 text-violet-500" /> Hot-Load Plugins ({plugins.length})
          </h2>
          {plugins.length === 0 ? (
            <div className="rounded-xl border border-dashed border-gray-300 p-6 text-center text-xs text-gray-500 dark:border-gray-700">
              Drop a <code className="font-mono">plugin.json</code> into <code className="font-mono">~/.config/agent-manager/plugins/&lt;id&gt;/</code> and click Hot-Reload.
            </div>
          ) : (
            <div className="grid gap-3 md:grid-cols-2">
              {plugins.map((pl) => (
                <div key={pl.manifest.id} className="flex items-start justify-between rounded-xl border border-gray-200 bg-white p-3.5 text-xs dark:border-gray-800 dark:bg-gray-900">
                  <div>
                    <span className="font-semibold text-gray-900 dark:text-gray-100">{pl.manifest.name}</span>
                    <span className="ml-2 rounded bg-gray-100 px-1.5 py-0.5 font-mono text-[10px] dark:bg-gray-800">{pl.manifest.kind}</span>
                    <p className="mt-1 text-gray-500">{pl.manifest.description || pl.manifest.entrypoint}</p>
                    <p className="mt-1 font-mono text-[10px] text-gray-400">reloads: {pl.reload_count} · status: {pl.status}</p>
                  </div>
                  <button
                    type="button"
                    onClick={() => void invoke('hotplug_invoke', { id: pl.manifest.id })}
                    className="inline-flex items-center gap-1 rounded bg-violet-600 px-2.5 py-1 text-[11px] text-white"
                  >
                    <Play className="h-3 w-3" /> Run
                  </button>
                </div>
              ))}
            </div>
          )}
        </section>

        {doctor && (
          <section>
            <h2 className="mb-2.5 flex items-center gap-2 text-sm font-semibold text-gray-900 dark:text-gray-100">
              <HeartPulse className="h-4 w-4 text-emerald-500" /> System Doctor ({doctor.overall})
            </h2>
            <div className="grid gap-2 sm:grid-cols-2 lg:grid-cols-3">
              {doctor.checks.map((c) => (
                <div key={c.id} className="flex items-start gap-2 rounded-xl border border-gray-200 bg-white p-3 text-xs dark:border-gray-800 dark:bg-gray-900">
                  {c.status === 'ok' ? (
                    <CheckCircle2 className="mt-0.5 h-4 w-4 shrink-0 text-emerald-500" />
                  ) : (
                    <AlertTriangle className={`mt-0.5 h-4 w-4 shrink-0 ${c.status === 'error' ? 'text-red-500' : 'text-amber-500'}`} />
                  )}
                  <div className="min-w-0">
                    <p className="font-semibold text-gray-900 dark:text-gray-100">{c.label}</p>
                    <p className="truncate font-mono text-[10px] text-gray-500">{c.detail}</p>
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
