import { useCallback, useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import {
  AlertTriangle,
  Bell,
  Check,
  CheckCircle2,
  Copy,
  Cpu,
  HardDrive,
  HeartPulse,
  KeyRound,
  ListChecks,
  Loader2,
  Play,
  PlugZap,
  RefreshCw,
  RotateCw,
  ShieldAlert,
  Trash2,
  Workflow,
  X,
} from 'lucide-react'
import { invoke, listen } from '../lib/webBridge'

interface RunnerPreset {
  id: string
  label: string
  binary: string
  base_args: string[]
  resume_flag?: string | null
  mcp_config_hint: string
  installed?: boolean
  binary_path?: string | null
}

interface LoadedPlugin {
  manifest: { id: string; name: string; version: string; description: string; kind: string; entrypoint: string; enabled: boolean }
  status: string
  reloads?: number
  reload_count?: number
  last_error?: string | null
}

interface DoctorReport {
  overall: string
  version: string
  checks: Array<{ id: string; label: string; status: string; detail: string }>
}

interface WebDavStatus {
  enabled: boolean
  engine: string
  files_endpoint: string
  vault_endpoint: string
  files_root: string
  vault_root: string
  public_files_url: string
  public_vault_url: string
}

interface AgentKeySummary {
  id: string
  agent_id: string
  label: string
  key_prefix: string
  role: string
  scopes: string[]
  project_ids: string[]
  read_only: boolean
  expires_at?: number | null
  revoked_at?: string | null
  created_by: string
  created_at: string
  last_used_at?: string | null
}

interface JobRecord {
  id: string
  queue: string
  priority: number
  job_type: string
  status: string
  owner?: string | null
  attempt: number
  max_attempts: number
  last_error?: string | null
  updated_at: string
}

interface WorkflowRecord {
  id: string
  name: string
  description: string
  enabled: boolean
  updated_at: string
}

interface NotificationRecord {
  id: string
  recipient: string
  channel: string
  subject: string
  body: string
  status: string
  created_at: string
}

interface AuditRecord {
  id: string
  actor_id: string
  actor_kind: string
  action: string
  resource: string
  allowed: boolean
  detail: string
  created_at: string
}

type Tab = 'overview' | 'keys' | 'jobs' | 'automation'

const JSON_HEADERS = {
  'Content-Type': 'application/json',
  'X-Requested-With': 'HiveDock',
}

export function AgentsRunners({ active = true }: { active?: boolean }) {
  const { t } = useTranslation()
  const [tab, setTab] = useState<Tab>('overview')
  const [presets, setPresets] = useState<RunnerPreset[]>([])
  const [plugins, setPlugins] = useState<LoadedPlugin[]>([])
  const [doctor, setDoctor] = useState<DoctorReport | null>(null)
  const [webdav, setWebdav] = useState<WebDavStatus | null>(null)
  const [reloading, setReloading] = useState(false)
  const [notice, setNotice] = useState<{ kind: 'ok' | 'err' | 'info'; text: string } | null>(null)

  // Agent Keys state
  const [agentKeys, setAgentKeys] = useState<AgentKeySummary[]>([])
  const [keysBusy, setKeysBusy] = useState(false)
  const [newAgentId, setNewAgentId] = useState('')
  const [newKeyLabel, setNewKeyLabel] = useState('')
  const [newKeyRole, setNewKeyRole] = useState('agent')
  const [newKeyScopes, setNewKeyScopes] = useState('mcp:read,memory:write,workspace:write')
  const [newKeyReadOnly, setNewKeyReadOnly] = useState(false)
  const [newKeyTtl, setNewKeyTtl] = useState(30)
  const [revealedKey, setRevealedKey] = useState<{ label: string; apiKey: string } | null>(null)
  const [copiedKey, setCopiedKey] = useState(false)

  // Jobs state
  const [jobs, setJobs] = useState<JobRecord[]>([])
  const [jobsUnavailable, setJobsUnavailable] = useState(false)
  const [jobsBusy, setJobsBusy] = useState(false)
  const [jobType, setJobType] = useState('')
  const [jobQueue, setJobQueue] = useState('default')
  const [jobPriority, setJobPriority] = useState(0)

  // Automation state
  const [workflows, setWorkflows] = useState<WorkflowRecord[]>([])
  const [notifications, setNotifications] = useState<NotificationRecord[]>([])
  const [auditLogs, setAuditLogs] = useState<AuditRecord[]>([])
  const [autoBusy, setAutoBusy] = useState(false)

  const flash = useCallback((kind: 'ok' | 'err' | 'info', text: string) => {
    setNotice({ kind, text })
    window.setTimeout(() => setNotice((c) => (c?.text === text ? null : c)), 5000)
  }, [])

  const refreshOverview = useCallback(async () => {
    const [pr, pl, dr, wd] = await Promise.all([
      invoke<RunnerPreset[]>('runner_presets'),
      invoke<LoadedPlugin[]>('hotplug_list'),
      invoke<DoctorReport>('system_doctor'),
      invoke<WebDavStatus>('webdav_status').catch(() => null),
    ])
    setPresets(pr)
    setPlugins(pl)
    setDoctor(dr)
    setWebdav(wd)
  }, [])

  const loadKeys = useCallback(async () => {
    setKeysBusy(true)
    try {
      const resp = await fetch('/api/v1/admin/agent-keys', {
        credentials: 'same-origin',
        headers: { 'X-Requested-With': 'HiveDock' },
      })
      const body = await resp.json() as { ok?: boolean; data?: AgentKeySummary[]; error?: string }
      if (!resp.ok || body.ok === false) {
        flash('err', body.error || `HTTP ${resp.status}`)
        return
      }
      setAgentKeys(body.data ?? [])
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    } finally {
      setKeysBusy(false)
    }
  }, [flash])

  const loadJobs = useCallback(async () => {
    setJobsBusy(true)
    try {
      const resp = await fetch('/api/v1/runner/jobs', {
        credentials: 'same-origin',
        headers: { 'X-Requested-With': 'HiveDock' },
      })
      if (resp.status === 503) {
        setJobsUnavailable(true)
        setJobs([])
        return
      }
      const body = await resp.json() as { ok?: boolean; data?: JobRecord[]; error?: string }
      if (!resp.ok || body.ok === false) {
        flash('err', body.error || `HTTP ${resp.status}`)
        return
      }
      setJobsUnavailable(false)
      setJobs(body.data ?? [])
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    } finally {
      setJobsBusy(false)
    }
  }, [flash])

  const loadAutomation = useCallback(async () => {
    setAutoBusy(true)
    try {
      const [wfResp, nResp, aResp] = await Promise.all([
        fetch('/api/v1/workflows', { credentials: 'same-origin', headers: { 'X-Requested-With': 'HiveDock' } }),
        fetch('/api/v1/notifications', { credentials: 'same-origin', headers: { 'X-Requested-With': 'HiveDock' } }),
        fetch('/api/v1/admin/audit', { credentials: 'same-origin', headers: { 'X-Requested-With': 'HiveDock' } }),
      ])
      if (wfResp.ok) {
        const b = await wfResp.json() as { data?: WorkflowRecord[] }
        setWorkflows(b.data ?? [])
      }
      if (nResp.ok) {
        const b = await nResp.json() as { data?: NotificationRecord[] }
        setNotifications(b.data ?? [])
      }
      if (aResp.ok) {
        const b = await aResp.json() as { data?: AuditRecord[] }
        setAuditLogs(b.data ?? [])
      }
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    } finally {
      setAutoBusy(false)
    }
  }, [flash])

  useEffect(() => {
    if (!active) return
    if (tab === 'overview') void refreshOverview()
    if (tab === 'keys') void loadKeys()
    if (tab === 'jobs') void loadJobs()
    if (tab === 'automation') void loadAutomation()
  }, [active, tab, refreshOverview, loadKeys, loadJobs, loadAutomation])

  useEffect(() => {
    let unlisten: (() => void) | undefined
    void listen('hotplug-updated', () => {
      if (tab === 'overview') void refreshOverview()
    }).then((fn) => { unlisten = fn })
    return () => unlisten?.()
  }, [refreshOverview, tab])

  async function reloadPlugins() {
    setReloading(true)
    try {
      await invoke('hotplug_reload_all')
      await refreshOverview()
    } finally {
      setReloading(false)
    }
  }

  async function createKey() {
    if (!newAgentId.trim() || !newKeyLabel.trim()) {
      flash('err', t('hubPages.agentsRunners.keyRequired'))
      return
    }
    setKeysBusy(true)
    try {
      const resp = await fetch('/api/v1/admin/agent-keys', {
        method: 'POST',
        credentials: 'same-origin',
        headers: JSON_HEADERS,
        body: JSON.stringify({
          agent_id: newAgentId.trim(),
          label: newKeyLabel.trim(),
          role: newKeyRole,
          scopes: newKeyScopes.split(',').map((s) => s.trim()).filter(Boolean),
          read_only: newKeyReadOnly,
          ttl_days: newKeyTtl > 0 ? newKeyTtl : null,
        }),
      })
      const body = await resp.json() as { ok?: boolean; data?: { summary: AgentKeySummary; api_key: string }; error?: string }
      if (!resp.ok || !body.ok || !body.data) {
        flash('err', body.error || `HTTP ${resp.status}`)
        return
      }
      setRevealedKey({ label: body.data.summary.label, apiKey: body.data.api_key })
      setNewAgentId('')
      setNewKeyLabel('')
      await loadKeys()
      flash('ok', t('hubPages.agentsRunners.keyCreated'))
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    } finally {
      setKeysBusy(false)
    }
  }

  async function rotateKey(id: string) {
    setKeysBusy(true)
    try {
      const resp = await fetch(`/api/v1/admin/agent-keys/${encodeURIComponent(id)}/rotate`, {
        method: 'POST',
        credentials: 'same-origin',
        headers: { 'X-Requested-With': 'HiveDock' },
      })
      const body = await resp.json() as { ok?: boolean; data?: { summary: AgentKeySummary; api_key: string }; error?: string }
      if (!resp.ok || !body.ok || !body.data) {
        flash('err', body.error || `HTTP ${resp.status}`)
        return
      }
      setRevealedKey({ label: body.data.summary.label, apiKey: body.data.api_key })
      await loadKeys()
      flash('ok', t('hubPages.agentsRunners.keyRotated'))
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    } finally {
      setKeysBusy(false)
    }
  }

  async function revokeKey(id: string) {
    setKeysBusy(true)
    try {
      const resp = await fetch(`/api/v1/admin/agent-keys/${encodeURIComponent(id)}`, {
        method: 'DELETE',
        credentials: 'same-origin',
        headers: { 'X-Requested-With': 'HiveDock' },
      })
      if (!resp.ok) {
        const body = await resp.json().catch(() => ({})) as { error?: string }
        flash('err', body.error || `HTTP ${resp.status}`)
        return
      }
      await loadKeys()
      flash('ok', t('hubPages.agentsRunners.keyRevoked'))
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    } finally {
      setKeysBusy(false)
    }
  }

  async function enqueueJob() {
    if (!jobType.trim()) {
      flash('err', t('hubPages.agentsRunners.jobTypeRequired'))
      return
    }
    setJobsBusy(true)
    try {
      const resp = await fetch('/api/v1/runner/jobs', {
        method: 'POST',
        credentials: 'same-origin',
        headers: JSON_HEADERS,
        body: JSON.stringify({
          job_type: jobType.trim(),
          queue: jobQueue.trim() || 'default',
          priority: jobPriority,
          payload: {},
        }),
      })
      if (resp.status === 503) {
        setJobsUnavailable(true)
        return
      }
      const body = await resp.json() as { ok?: boolean; error?: string }
      if (!resp.ok || body.ok === false) {
        flash('err', body.error || `HTTP ${resp.status}`)
        return
      }
      setJobType('')
      await loadJobs()
      flash('ok', t('hubPages.agentsRunners.jobEnqueued'))
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    } finally {
      setJobsBusy(false)
    }
  }

  const inputClass =
    'rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2.5 py-1.5 text-xs text-[var(--app-text)] placeholder:text-[var(--app-tertiary)] focus:border-[var(--app-accent)] focus:outline-none'

  return (
    <div className="flex h-full flex-col bg-[var(--app-canvas)]">
      <header className="fluent-page-header flex flex-wrap items-center justify-between gap-3 border-b border-[var(--app-stroke)] bg-[var(--app-surface)] px-[var(--app-page-gutter)] py-4">
        <div className="min-w-0">
          <h1 className="font-semibold text-[var(--app-text)]">{t('hubPages.agentsRunners.title')}</h1>
          <p className="mt-0.5 text-xs text-[var(--app-secondary)]">{t('hubPages.agentsRunners.subtitle')}</p>
        </div>
        {tab === 'overview' && (
          <button
            type="button"
            onClick={() => void reloadPlugins()}
            disabled={reloading}
            className="inline-flex items-center gap-1.5 rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700 disabled:opacity-50"
          >
            <RefreshCw className={`h-3.5 w-3.5 ${reloading ? 'animate-spin' : ''}`} />
            {t('hubPages.agentsRunners.reloadPlugins')}
          </button>
        )}
      </header>

      {notice && (
        <div
          className={`mx-[var(--app-page-gutter)] mt-3 rounded-lg border px-3 py-2 text-xs ${
            notice.kind === 'ok'
              ? 'border-emerald-500/30 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300'
              : notice.kind === 'info'
                ? 'border-sky-500/30 bg-sky-500/10 text-sky-700 dark:text-sky-300'
                : 'border-red-500/30 bg-red-500/10 text-red-700 dark:text-red-300'
          }`}
        >
          {notice.text}
        </div>
      )}

      <div className="flex flex-wrap items-center gap-1 border-b border-[var(--app-stroke)] px-[var(--app-page-gutter)] pt-2">
        {([
          { id: 'overview', label: t('hubPages.agentsRunners.tabOverview'), icon: Cpu },
          { id: 'keys', label: t('hubPages.agentsRunners.tabKeys'), icon: KeyRound },
          { id: 'jobs', label: t('hubPages.agentsRunners.tabJobs'), icon: ListChecks },
          { id: 'automation', label: t('hubPages.agentsRunners.tabAutomation'), icon: Workflow },
        ] as const).map((item) => (
          <button
            key={item.id}
            type="button"
            onClick={() => setTab(item.id)}
            className={`inline-flex items-center gap-1.5 border-b-2 px-3 py-2 text-xs font-medium transition ${
              tab === item.id
                ? 'border-[var(--app-accent)] text-[var(--app-accent)]'
                : 'border-transparent text-[var(--app-secondary)] hover:text-[var(--app-text)]'
            }`}
          >
            <item.icon className="h-3.5 w-3.5" />
            {item.label}
          </button>
        ))}
        {(keysBusy || jobsBusy || autoBusy) && (
          <Loader2 className="ml-auto h-3.5 w-3.5 animate-spin text-[var(--app-secondary)]" />
        )}
      </div>

      <div className="flex-1 space-y-6 overflow-y-auto px-[var(--app-page-gutter)] py-6">
        {tab === 'overview' && (
          <>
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
                    <div className="mt-1.5 flex items-center gap-1.5">
                      <span className={`rounded px-1.5 py-0.5 text-[10px] font-medium ${
                        p.installed
                          ? 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
                          : 'bg-[var(--app-selected)] text-[var(--app-secondary)]'
                      }`}>
                        {p.installed ? t('hubPages.agentsRunners.cliInstalled') : t('hubPages.agentsRunners.cliMissing')}
                      </span>
                      {p.binary_path && (
                        <span className="truncate font-mono text-[10px] text-[var(--app-secondary)]" title={p.binary_path}>
                          {p.binary_path}
                        </span>
                      )}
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
                        <p className="mt-1 font-mono text-[10px] text-[var(--app-secondary)]">
                          {t('hubPages.agentsRunners.reloadsStatus', { count: pl.reloads ?? pl.reload_count ?? 0, status: pl.status })}
                        </p>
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

            {webdav && (
              <section>
                <h2 className="mb-3 flex items-center gap-2 text-sm font-semibold text-[var(--app-text)]">
                  <HardDrive className="h-4 w-4 text-[var(--app-accent)]" /> {t('hubPages.agentsRunners.webdavTitle')}
                </h2>
                <div className="grid gap-3 md:grid-cols-2">
                  {[
                    { label: t('hubPages.agentsRunners.webdavFiles'), url: webdav.public_files_url, root: webdav.files_root },
                    { label: t('hubPages.agentsRunners.webdavVault'), url: webdav.public_vault_url, root: webdav.vault_root },
                  ].map((ep) => (
                    <div key={ep.url} className="flex items-start justify-between gap-2 rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-3.5 text-xs">
                      <div className="min-w-0">
                        <p className="font-semibold text-[var(--app-text)]">{ep.label}</p>
                        <p className="mt-1 truncate font-mono text-[11px] text-[var(--app-accent)]">{ep.url}</p>
                        <p className="mt-0.5 truncate font-mono text-[10px] text-[var(--app-secondary)]">{ep.root}</p>
                      </div>
                      <button
                        type="button"
                        onClick={() => {
                          void navigator.clipboard.writeText(ep.url)
                          flash('ok', t('common.copied'))
                        }}
                        className="inline-flex shrink-0 items-center gap-1 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2.5 py-1 text-[11px] font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)]"
                      >
                        <Copy className="h-3 w-3" /> {t('common.copy')}
                      </button>
                    </div>
                  ))}
                </div>
                <p className="mt-2 text-[11px] text-[var(--app-secondary)]">{t('hubPages.agentsRunners.webdavAuthHint')}</p>
              </section>
            )}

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
          </>
        )}

        {tab === 'keys' && (
          <div className="mx-auto max-w-5xl space-y-4">
            {revealedKey && (
              <div className="rounded-xl border border-amber-500/40 bg-amber-500/10 p-4 text-xs">
                <div className="flex items-center justify-between gap-2">
                  <span className="font-semibold text-[var(--app-text)]">
                    {t('hubPages.agentsRunners.revealKeyTitle', { label: revealedKey.label })}
                  </span>
                  <button
                    type="button"
                    onClick={() => setRevealedKey(null)}
                    className="rounded p-1 text-[var(--app-secondary)] hover:bg-[var(--app-hover)]"
                  >
                    <X className="h-3.5 w-3.5" />
                  </button>
                </div>
                <p className="mt-1 text-[var(--app-secondary)]">{t('hubPages.agentsRunners.revealKeyHint')}</p>
                <div className="mt-2 flex items-center gap-2">
                  <code className="min-w-0 flex-1 overflow-x-auto rounded border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2.5 py-1.5 font-mono text-[11px] text-[var(--app-text)]">
                    {revealedKey.apiKey}
                  </code>
                  <button
                    type="button"
                    onClick={() => {
                      void navigator.clipboard.writeText(revealedKey.apiKey)
                      setCopiedKey(true)
                      window.setTimeout(() => setCopiedKey(false), 1800)
                    }}
                    className="inline-flex shrink-0 items-center gap-1 rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700"
                  >
                    {copiedKey ? <Check className="h-3.5 w-3.5" /> : <Copy className="h-3.5 w-3.5" />}
                    {copiedKey ? t('common.copied') : t('common.copy')}
                  </button>
                </div>
              </div>
            )}

            <section className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
              <h2 className="mb-3 text-sm font-semibold text-[var(--app-text)]">
                {t('hubPages.agentsRunners.createKeyTitle')}
              </h2>
              <div className="grid gap-2 sm:grid-cols-3">
                <input
                  value={newAgentId}
                  onChange={(e) => setNewAgentId(e.target.value)}
                  placeholder={t('hubPages.agentsRunners.agentIdPlaceholder')}
                  className={`font-mono ${inputClass}`}
                />
                <input
                  value={newKeyLabel}
                  onChange={(e) => setNewKeyLabel(e.target.value)}
                  placeholder={t('hubPages.agentsRunners.keyLabelPlaceholder')}
                  className={inputClass}
                />
                <select value={newKeyRole} onChange={(e) => setNewKeyRole(e.target.value)} className={inputClass}>
                  <option value="agent">agent</option>
                  <option value="operator">operator</option>
                  <option value="read_only">read_only</option>
                </select>
                <input
                  value={newKeyScopes}
                  onChange={(e) => setNewKeyScopes(e.target.value)}
                  placeholder={t('hubPages.agentsRunners.scopesPlaceholder')}
                  className={`font-mono sm:col-span-2 ${inputClass}`}
                />
                <input
                  type="number"
                  min={1}
                  value={newKeyTtl}
                  onChange={(e) => setNewKeyTtl(Number(e.target.value))}
                  placeholder={t('hubPages.agentsRunners.ttlPlaceholder')}
                  className={`font-mono ${inputClass}`}
                />
              </div>
              <div className="mt-3 flex flex-wrap items-center justify-between gap-2">
                <label className="inline-flex items-center gap-1.5 text-xs text-[var(--app-text)]">
                  <input
                    type="checkbox"
                    checked={newKeyReadOnly}
                    onChange={(e) => setNewKeyReadOnly(e.target.checked)}
                    className="h-3.5 w-3.5 accent-[var(--app-accent)]"
                  />
                  {t('hubPages.agentsRunners.readOnlyLabel')}
                </label>
                <button
                  type="button"
                  disabled={keysBusy}
                  onClick={() => void createKey()}
                  className="inline-flex items-center gap-1.5 rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700 disabled:opacity-50"
                >
                  <KeyRound className="h-3.5 w-3.5" />
                  {t('hubPages.agentsRunners.createKeyBtn')}
                </button>
              </div>
            </section>

            <section className="space-y-2">
              {agentKeys.length === 0 ? (
                <div className="rounded-xl border border-dashed border-[var(--app-control-stroke)] bg-[var(--app-surface)] p-6 text-center text-xs text-[var(--app-secondary)]">
                  {t('hubPages.agentsRunners.keysEmpty')}
                </div>
              ) : (
                agentKeys.map((k) => (
                  <div key={k.id} className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] px-4 py-3 text-xs">
                    <div className="min-w-0">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="font-semibold text-[var(--app-text)]">{k.label}</span>
                        <span className="rounded bg-[var(--app-accent-soft)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--app-accent)]">
                          {k.role}
                        </span>
                        <span className="font-mono text-[10px] text-[var(--app-secondary)]">{k.key_prefix}…</span>
                        {k.read_only && (
                          <span className="rounded bg-[var(--app-selected)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--app-secondary)]">
                            read-only
                          </span>
                        )}
                        {k.revoked_at && (
                          <span className="rounded bg-red-500/15 px-1.5 py-0.5 font-mono text-[10px] text-red-700 dark:text-red-300">
                            {t('hubPages.agentsRunners.revokedBadge')}
                          </span>
                        )}
                      </div>
                      <p className="mt-1 font-mono text-[10px] text-[var(--app-secondary)]">
                        {k.agent_id} · {k.scopes.join(', ') || '*'}
                      </p>
                    </div>
                    {!k.revoked_at && (
                      <div className="flex items-center gap-1.5">
                        <button
                          type="button"
                          onClick={() => void rotateKey(k.id)}
                          className="inline-flex items-center gap-1 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2.5 py-1 text-[11px] font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)]"
                        >
                          <RotateCw className="h-3 w-3" />
                          {t('hubPages.agentsRunners.rotateBtn')}
                        </button>
                        <button
                          type="button"
                          onClick={() => void revokeKey(k.id)}
                          className="inline-flex items-center gap-1 rounded-lg border border-red-500/30 bg-red-500/10 px-2.5 py-1 text-[11px] font-medium text-red-700 hover:bg-red-500/20 dark:text-red-300"
                        >
                          <Trash2 className="h-3 w-3" />
                          {t('hubPages.agentsRunners.revokeBtn')}
                        </button>
                      </div>
                    )}
                  </div>
                ))
              )}
            </section>
          </div>
        )}

        {tab === 'jobs' && (
          <div className="mx-auto max-w-5xl space-y-4">
            {jobsUnavailable ? (
              <div className="rounded-xl border border-sky-500/30 bg-sky-500/10 p-4 text-xs text-sky-800 dark:text-sky-200">
                {t('hubPages.agentsRunners.jobsAgoraRequired')}
              </div>
            ) : (
              <>
                <section className="flex flex-wrap items-center gap-2 rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
                  <input
                    value={jobType}
                    onChange={(e) => setJobType(e.target.value)}
                    placeholder={t('hubPages.agentsRunners.jobTypePlaceholder')}
                    className={`min-w-[200px] flex-1 font-mono ${inputClass}`}
                  />
                  <input
                    value={jobQueue}
                    onChange={(e) => setJobQueue(e.target.value)}
                    placeholder={t('hubPages.agentsRunners.jobQueuePlaceholder')}
                    className={`w-36 font-mono ${inputClass}`}
                  />
                  <input
                    type="number"
                    value={jobPriority}
                    onChange={(e) => setJobPriority(Number(e.target.value))}
                    className={`w-24 font-mono ${inputClass}`}
                  />
                  <button
                    type="button"
                    disabled={jobsBusy}
                    onClick={() => void enqueueJob()}
                    className="inline-flex items-center gap-1.5 rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700 disabled:opacity-50"
                  >
                    <Play className="h-3.5 w-3.5" />
                    {t('hubPages.agentsRunners.enqueueBtn')}
                  </button>
                </section>

                <section className="overflow-x-auto rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)]">
                  <table className="w-full text-left text-xs">
                    <thead className="border-b border-[var(--app-stroke)] bg-[var(--app-layer)] text-[11px] text-[var(--app-secondary)]">
                      <tr>
                        <th className="px-3 py-2 font-medium">ID</th>
                        <th className="px-3 py-2 font-medium">{t('hubPages.agentsRunners.colJobType')}</th>
                        <th className="px-3 py-2 font-medium">{t('hubPages.agentsRunners.colQueue')}</th>
                        <th className="px-3 py-2 font-medium">{t('hubPages.agentsRunners.colStatus')}</th>
                        <th className="px-3 py-2 font-medium">{t('hubPages.agentsRunners.colAttempts')}</th>
                        <th className="px-3 py-2 font-medium">{t('hubPages.agentsRunners.colOwner')}</th>
                      </tr>
                    </thead>
                    <tbody className="divide-y divide-[var(--app-stroke)]">
                      {jobs.length === 0 ? (
                        <tr>
                          <td colSpan={6} className="px-3 py-6 text-center text-[var(--app-secondary)]">
                            {t('hubPages.agentsRunners.jobsEmpty')}
                          </td>
                        </tr>
                      ) : (
                        jobs.map((j) => (
                          <tr key={j.id}>
                            <td className="px-3 py-2 font-mono text-[10px] text-[var(--app-secondary)]">{j.id.slice(0, 12)}</td>
                            <td className="px-3 py-2 font-mono text-[var(--app-text)]">{j.job_type}</td>
                            <td className="px-3 py-2 font-mono text-[var(--app-secondary)]">{j.queue}</td>
                            <td className="px-3 py-2">
                              <span className="rounded bg-[var(--app-accent-soft)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--app-accent)]">
                                {j.status}
                              </span>
                            </td>
                            <td className="px-3 py-2 font-mono text-[var(--app-secondary)]">{j.attempt}/{j.max_attempts}</td>
                            <td className="px-3 py-2 font-mono text-[var(--app-secondary)]">{j.owner || '—'}</td>
                          </tr>
                        ))
                      )}
                    </tbody>
                  </table>
                </section>
              </>
            )}
          </div>
        )}

        {tab === 'automation' && (
          <div className="mx-auto max-w-5xl space-y-5">
            <section className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
              <h2 className="mb-2.5 flex items-center gap-2 text-sm font-semibold text-[var(--app-text)]">
                <Workflow className="h-4 w-4 text-[var(--app-accent)]" />
                {t('hubPages.agentsRunners.workflowsTitle', { count: workflows.length })}
              </h2>
              {workflows.length === 0 ? (
                <p className="text-xs text-[var(--app-secondary)]">{t('hubPages.agentsRunners.workflowsEmpty')}</p>
              ) : (
                <div className="space-y-2">
                  {workflows.map((wf) => (
                    <div key={wf.id} className="rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] px-3 py-2 text-xs">
                      <span className="font-semibold text-[var(--app-text)]">{wf.name}</span>
                      <p className="mt-0.5 text-[var(--app-secondary)]">{wf.description}</p>
                    </div>
                  ))}
                </div>
              )}
            </section>

            <section className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
              <h2 className="mb-2.5 flex items-center gap-2 text-sm font-semibold text-[var(--app-text)]">
                <Bell className="h-4 w-4 text-[var(--app-accent)]" />
                {t('hubPages.agentsRunners.notificationsTitle', { count: notifications.length })}
              </h2>
              {notifications.length === 0 ? (
                <p className="text-xs text-[var(--app-secondary)]">{t('hubPages.agentsRunners.notificationsEmpty')}</p>
              ) : (
                <div className="space-y-2">
                  {notifications.map((n) => (
                    <div key={n.id} className="rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] px-3 py-2 text-xs">
                      <div className="flex items-center justify-between gap-2">
                        <span className="font-semibold text-[var(--app-text)]">{n.subject}</span>
                        <span className="font-mono text-[10px] text-[var(--app-secondary)]">{n.channel} · {n.status}</span>
                      </div>
                      <p className="mt-0.5 text-[var(--app-secondary)]">{n.body}</p>
                    </div>
                  ))}
                </div>
              )}
            </section>

            <section className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
              <h2 className="mb-2.5 flex items-center gap-2 text-sm font-semibold text-[var(--app-text)]">
                <ShieldAlert className="h-4 w-4 text-[var(--app-accent)]" />
                {t('hubPages.agentsRunners.auditTitle', { count: auditLogs.length })}
              </h2>
              {auditLogs.length === 0 ? (
                <p className="text-xs text-[var(--app-secondary)]">{t('hubPages.agentsRunners.auditEmpty')}</p>
              ) : (
                <div className="space-y-1.5">
                  {auditLogs.slice(0, 40).map((a) => (
                    <div key={a.id} className="flex flex-wrap items-center gap-2 rounded border border-[var(--app-stroke)] bg-[var(--app-layer)] px-2.5 py-1.5 font-mono text-[10px]">
                      <span className={a.allowed ? 'text-emerald-600 dark:text-emerald-400' : 'text-red-600 dark:text-red-400'}>
                        {a.allowed ? 'ALLOW' : 'DENY'}
                      </span>
                      <span className="text-[var(--app-text)]">{a.action}</span>
                      <span className="text-[var(--app-secondary)]">{a.actor_id}</span>
                      <span className="text-[var(--app-secondary)]">{a.resource}</span>
                    </div>
                  ))}
                </div>
              )}
            </section>
          </div>
        )}
      </div>
    </div>
  )
}
