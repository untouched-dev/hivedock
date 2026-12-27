import { useCallback, useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import {
  AlertCircle,
  CheckCircle2,
  FolderOpen,
  GitBranch,
  Layers,
  Loader2,
  Pause,
  Play,
  Plus,
  RefreshCw,
  RotateCcw,
  Shield,
  Terminal,
  Trash2,
  XCircle,
} from 'lucide-react'
import { invoke, listen } from '../lib/webBridge'
import { open } from '../lib/webDialog'

interface FleetSpec {
  id: string
  title: string
  scope: string
  acceptance_criteria: string[]
  depends_on: string[]
  workspace_path: string
  verification_cmd?: string | null
  agent_kind: string
  status: string
  branch_hint?: string | null
  last_verified_at?: string | null
  created_at: string
  updated_at: string
  blocked_by: string[]
}

interface VerificationRun {
  run_id: string
  spec_id: string
  command: string
  status: 'passed' | 'failed'
  exit_code: number
  git_branch?: string | null
  git_head?: string | null
  git_dirty: boolean
  output_tail: string
  started_at: string
  finished_at: string
}

interface TskTemplate {
  id: string
  task_type: string
  name: string
  description: string
  markdown_template: string
  default_agent: string
  default_tier: string
  default_policy_id: string
  builtin: boolean
}

interface TskTask {
  id: string
  title: string
  task_type: string
  prompt: string
  agent_kind: string
  repo_path: string
  tier: string
  policy_id: string
  verify_cmd?: string | null
  auto_commit: boolean
  branch_name: string
  worktree_path?: string | null
  status: string
  priority: string
  exit_code?: number | null
  git_diff_stat: string
  commit_sha?: string | null
  receipt_id?: string | null
  output_tail: string
  created_at: string
}

interface TskWorkerStatus {
  running: boolean
  paused: boolean
  max_workers: number
  active_workers: number
  queued_tasks: number
  running_tasks: number
  completed_tasks: number
  failed_tasks: number
}

interface SandboxPolicy {
  id: string
  name: string
  description: string
  egress_mode: string
  allowed_hosts: string[]
  allowed_tiers: string[]
  require_human_approval: boolean
  builtin: boolean
}

interface SandboxReceipt {
  id: string
  task_id?: string | null
  policy_id: string
  tier: string
  isolation_driver: string
  egress_mode: string
  agent_kind: string
  command_summary: string
  workspace_path: string
  branch_name?: string | null
  git_diff_stat: string
  git_head?: string | null
  exit_code: number
  duration_ms: number
  created_at: string
}

interface SandboxProbeStatus {
  tier1_container_online: boolean
  tier1_url: string
  tier1_bwrap_capable: boolean
  tier1_agents: string[]
  tier2_bwrap_installed: boolean
  tier2_bwrap_usable: boolean
  tier3_git_worktree_ready: boolean
  worktree_root: string
  policies_count: number
  receipts_count: number
}

function statusClass(status: string): string {
  switch (status) {
    case 'passed':
    case 'succeeded':
    case 'done':
      return 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
    case 'failed':
    case 'cancelled':
      return 'bg-red-500/12 text-red-700 dark:text-red-300'
    case 'running':
    case 'verifying':
      return 'bg-[var(--app-accent-soft)] text-[var(--app-accent)]'
    case 'blocked':
      return 'bg-amber-500/15 text-amber-800 dark:text-amber-300'
    default:
      return 'bg-[var(--app-selected)] text-[var(--app-secondary)]'
  }
}

export function FleetSpecs({ active = true }: { active?: boolean }) {
  const { t } = useTranslation()
  const [tab, setTab] = useState<'specs' | 'tasks' | 'sandbox'>('specs')
  const [specs, setSpecs] = useState<FleetSpec[]>([])
  const [runs, setRuns] = useState<VerificationRun[]>([])
  const [verifyingId, setVerifyingId] = useState<string | null>(null)
  const [notice, setNotice] = useState<{ kind: 'ok' | 'err'; text: string } | null>(null)

  // Spec form
  const [title, setTitle] = useState('')
  const [scope, setScope] = useState('')
  const [workspacePath, setWorkspacePath] = useState('/srv/workspace/home/hivedock')
  const [verificationCmd, setVerificationCmd] = useState('')
  const [agentKind, setAgentKind] = useState('claude')
  const [branchHint, setBranchHint] = useState('')
  const [criteriaText, setCriteriaText] = useState('')

  // TSK Queue & Templates state
  const [worker, setWorker] = useState<TskWorkerStatus | null>(null)
  const [templates, setTemplates] = useState<TskTemplate[]>([])
  const [tskTasks, setTskTasks] = useState<TskTask[]>([])
  const [tskTitle, setTskTitle] = useState('')
  const [tskType, setTskType] = useState('feat')
  const [tskTemplateId, setTskTemplateId] = useState('tpl-tsk-feat')
  const [tskAgent, setTskAgent] = useState('claude')
  const [tskTier, setTskTier] = useState<'container' | 'os_native' | 'worktree'>('container')
  const [tskPolicy, setTskPolicy] = useState('pol-standard')
  const [tskPriority, setTskPriority] = useState('medium')
  const [tskRepo, setTskRepo] = useState('/srv/workspace/home/hivedock')
  const [tskVerifyCmd, setTskVerifyCmd] = useState('')
  const [tskPrompt, setTskPrompt] = useState('')
  const [tskAutoCommit, setTskAutoCommit] = useState(true)

  // Sharbh Sandbox & Policies state
  const [probe, setProbe] = useState<SandboxProbeStatus | null>(null)
  const [policies, setPolicies] = useState<SandboxPolicy[]>([])
  const [receipts, setReceipts] = useState<SandboxReceipt[]>([])
  const [newPolName, setNewPolName] = useState('')
  const [newPolEgress, setNewPolEgress] = useState<'airgapped' | 'gateway_only' | 'scoped_allowlist'>('gateway_only')
  const [newPolDesc, setNewPolDesc] = useState('')

  const flash = useCallback((kind: 'ok' | 'err', text: string) => {
    setNotice({ kind, text })
    window.setTimeout(() => setNotice((c) => (c?.text === text ? null : c)), 5000)
  }, [])

  const refresh = useCallback(async () => {
    try {
      const [s, r, w, tpls, tks, prb, pols, rcpts] = await Promise.all([
        invoke<FleetSpec[]>('fleet_specs_list'),
        invoke<VerificationRun[]>('fleet_spec_runs', { spec_id: null }),
        invoke<TskWorkerStatus>('tsk_worker_status'),
        invoke<TskTemplate[]>('tsk_templates_list'),
        invoke<TskTask[]>('tsk_tasks_list'),
        invoke<SandboxProbeStatus>('sandbox_probe'),
        invoke<SandboxPolicy[]>('sandbox_policies_list'),
        invoke<SandboxReceipt[]>('sandbox_receipts_list', { limit: 40 }),
      ])
      setSpecs(s)
      setRuns(r)
      setWorker(w)
      setTemplates(tpls)
      setTskTasks(tks)
      setProbe(prb)
      setPolicies(pols)
      setReceipts(rcpts)
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    }
  }, [flash])

  useEffect(() => {
    if (!active) return
    void refresh()
  }, [active, refresh])

  useEffect(() => {
    let unlisten: (() => void) | undefined
    void listen('fleet-specs-updated', () => {
      void refresh()
    }).then((fn) => {
      unlisten = fn
    })
    return () => unlisten?.()
  }, [refresh])

  async function createSpec() {
    if (!title.trim() || !workspacePath.trim()) {
      flash('err', t('hubPages.fleetSpecs.requiredFields'))
      return
    }
    try {
      await invoke('fleet_spec_upsert', {
        input: {
          title: title.trim(),
          scope: scope.trim(),
          acceptance_criteria: criteriaText.split('\n').map((l) => l.trim()).filter(Boolean),
          depends_on: [],
          workspace_path: workspacePath.trim(),
          verification_cmd: verificationCmd.trim() || null,
          agent_kind: agentKind,
          status: 'ready',
          branch_hint: branchHint.trim() || null,
        },
      })
      setTitle('')
      setScope('')
      setVerificationCmd('')
      setCriteriaText('')
      await refresh()
      flash('ok', t('hubPages.fleetSpecs.specCreated'))
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    }
  }

  async function verifySpec(specId: string) {
    setVerifyingId(specId)
    try {
      const run = await invoke<VerificationRun>('fleet_spec_verify', { spec_id: specId })
      await refresh()
      flash(
        run.status === 'passed' ? 'ok' : 'err',
        `${run.status} (${t('hubPages.fleetSpecs.exitCode', { code: run.exit_code })}${run.git_branch ? ` · ${run.git_branch}` : ''})`,
      )
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    } finally {
      setVerifyingId(null)
    }
  }

  async function enqueueTsk() {
    if (!tskTitle.trim() || !tskRepo.trim() || !tskPrompt.trim()) {
      flash('err', t('hubPages.fleetSpecs.taskRequiredFields'))
      return
    }
    try {
      await invoke('tsk_task_enqueue', {
        input: {
          title: tskTitle.trim(),
          task_type: tskType,
          template_id: tskTemplateId || null,
          prompt: tskPrompt.trim(),
          agent_kind: tskAgent,
          repo_path: tskRepo.trim(),
          tier: tskTier,
          policy_id: tskPolicy,
          verify_cmd: tskVerifyCmd.trim() || null,
          auto_commit: tskAutoCommit,
          priority: tskPriority,
        },
      })
      setTskTitle('')
      setTskPrompt('')
      setTskVerifyCmd('')
      await refresh()
      flash('ok', t('hubPages.fleetSpecs.taskCreated'))
    } catch (e) {
      flash('err', String(e))
    }
  }

  async function createCustomPolicy() {
    if (!newPolName.trim()) return
    try {
      await invoke('sandbox_policy_upsert', {
        policy: {
          id: '',
          name: newPolName.trim(),
          description: newPolDesc.trim() || 'Custom Sharbh policy',
          egress_mode: newPolEgress,
          allowed_hosts: newPolEgress === 'airgapped' ? [] : ['gateway.untouched.dev', 'hive.untouched.dev'],
          allowed_tiers: ['container', 'os_native', 'worktree'],
          require_human_approval: false,
          rules: [
            {
              effect: 'permit',
              principals: ['claude', 'codex', 'gemini', 'opencode', 'shell'],
              actions: ['agent:exec', 'git:branch'],
            },
          ],
          builtin: false,
          updated_at: '',
        },
      })
      setNewPolName('')
      setNewPolDesc('')
      await refresh()
    } catch (e) {
      flash('err', String(e))
    }
  }

  const passed = specs.filter((s) => s.status === 'passed').length
  const failed = specs.filter((s) => s.status === 'failed').length
  const blocked = specs.filter((s) => s.blocked_by.length > 0).length
  const inputClass =
    'rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2.5 py-1.5 text-xs text-[var(--app-text)] placeholder:text-[var(--app-tertiary)] focus:border-[var(--app-accent)] focus:outline-none'

  return (
    <div className="flex h-full flex-col bg-[var(--app-canvas)]">
      <header className="fluent-page-header flex flex-wrap items-center justify-between border-b border-[var(--app-stroke)] bg-[var(--app-surface)] px-[var(--app-page-gutter)] py-4">
        <div className="min-w-0">
          <h1 className="font-semibold text-[var(--app-text)]">{t('hubPages.fleetSpecs.title')}</h1>
          <p className="mt-0.5 text-xs text-[var(--app-secondary)]">{t('hubPages.fleetSpecs.subtitle')}</p>
        </div>
        <button
          type="button"
          onClick={() => void refresh()}
          className="rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] p-1.5 text-[var(--app-secondary)] hover:bg-[var(--app-hover)]"
          title={t('common.refresh')}
        >
          <RefreshCw className="h-3.5 w-3.5" />
        </button>
      </header>

      {notice && (
        <div
          className={`mx-[var(--app-page-gutter)] mt-4 rounded-lg border px-3 py-2 text-xs ${
            notice.kind === 'ok'
              ? 'border-emerald-500/30 bg-emerald-500/10 text-emerald-800 dark:text-emerald-200'
              : 'border-red-500/30 bg-red-500/10 text-red-800 dark:text-red-200'
          }`}
        >
          {notice.text}
        </div>
      )}

      <div className="flex flex-wrap items-center gap-1 border-b border-[var(--app-stroke)] bg-[var(--app-surface)] px-[var(--app-page-gutter)] pt-2">
        <button
          type="button"
          onClick={() => setTab('specs')}
          className={`inline-flex items-center gap-1.5 border-b-2 px-3 py-2 text-xs font-medium transition ${
            tab === 'specs'
              ? 'border-[var(--app-accent)] text-[var(--app-accent)]'
              : 'border-transparent text-[var(--app-secondary)] hover:text-[var(--app-text)]'
          }`}
        >
          <CheckCircle2 className="h-3.5 w-3.5" />
          {t('hubPages.fleetSpecs.tabSpecs', { count: specs.length })}
        </button>
        <button
          type="button"
          onClick={() => setTab('tasks')}
          className={`inline-flex items-center gap-1.5 border-b-2 px-3 py-2 text-xs font-medium transition ${
            tab === 'tasks'
              ? 'border-[var(--app-accent)] text-[var(--app-accent)]'
              : 'border-transparent text-[var(--app-secondary)] hover:text-[var(--app-text)]'
          }`}
        >
          <Layers className="h-3.5 w-3.5" />
          {t('hubPages.fleetSpecs.tabTskQueue', { count: tskTasks.length })}
        </button>
        <button
          type="button"
          onClick={() => setTab('sandbox')}
          className={`inline-flex items-center gap-1.5 border-b-2 px-3 py-2 text-xs font-medium transition ${
            tab === 'sandbox'
              ? 'border-[var(--app-accent)] text-[var(--app-accent)]'
              : 'border-transparent text-[var(--app-secondary)] hover:text-[var(--app-text)]'
          }`}
        >
          <Shield className="h-3.5 w-3.5" />
          {t('hubPages.fleetSpecs.tabSharbhSandbox', { count: receipts.length })}
        </button>
      </div>

      <div className="flex-1 space-y-5 overflow-y-auto px-[var(--app-page-gutter)] py-5">
        {tab === 'specs' && (
          <>
            <div className="grid grid-cols-2 gap-3 sm:grid-cols-4">
              {[
                { label: t('hubPages.fleetSpecs.kpiTotal'), value: specs.length },
                { label: t('hubPages.fleetSpecs.kpiPassed'), value: passed },
                { label: t('hubPages.fleetSpecs.kpiFailed'), value: failed },
                { label: t('hubPages.fleetSpecs.kpiBlocked'), value: blocked },
              ].map((k) => (
                <div key={k.label} className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] px-3.5 py-2.5">
                  <p className="text-[11px] text-[var(--app-secondary)]">{k.label}</p>
                  <p className="text-lg font-semibold text-[var(--app-text)]">{k.value}</p>
                </div>
              ))}
            </div>

            <section className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
              <h2 className="mb-3 text-sm font-semibold text-[var(--app-text)]">
                {t('hubPages.fleetSpecs.createSpec')}
              </h2>
              <div className="grid gap-2 sm:grid-cols-4">
                <input
                  value={title}
                  onChange={(e) => setTitle(e.target.value)}
                  placeholder={t('hubPages.fleetSpecs.specTitle')}
                  className={`${inputClass} sm:col-span-2`}
                />
                <select value={agentKind} onChange={(e) => setAgentKind(e.target.value)} className={inputClass}>
                  <option value="claude">Claude Code</option>
                  <option value="codex">Codex CLI</option>
                  <option value="gemini">Gemini CLI</option>
                  <option value="opencode">OpenCode</option>
                </select>
                <input
                  value={branchHint}
                  onChange={(e) => setBranchHint(e.target.value)}
                  placeholder={t('hubPages.fleetSpecs.branchPlaceholder')}
                  className={`font-mono ${inputClass}`}
                />
                <div className="flex gap-1 sm:col-span-2">
                  <input
                    value={workspacePath}
                    onChange={(e) => setWorkspacePath(e.target.value)}
                    placeholder={t('hubPages.fleetSpecs.workspacePlaceholder')}
                    className={`min-w-0 flex-1 font-mono ${inputClass}`}
                  />
                  <button
                    type="button"
                    onClick={() => {
                      void open({ directory: true, title: t('hubPages.fleetSpecs.selectWorkspaceTitle') }).then((p) => {
                        if (typeof p === 'string') setWorkspacePath(p)
                      })
                    }}
                    className="rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2 text-xs text-[var(--app-secondary)] hover:bg-[var(--app-hover)]"
                  >
                    <FolderOpen className="h-3.5 w-3.5" />
                  </button>
                </div>
                <input
                  value={verificationCmd}
                  onChange={(e) => setVerificationCmd(e.target.value)}
                  placeholder={t('hubPages.fleetSpecs.verifyCmdPlaceholder')}
                  className={`font-mono sm:col-span-2 ${inputClass}`}
                />
                <input
                  value={scope}
                  onChange={(e) => setScope(e.target.value)}
                  placeholder={t('hubPages.fleetSpecs.scopePlaceholder')}
                  className={`${inputClass} sm:col-span-2`}
                />
                <textarea
                  rows={2}
                  value={criteriaText}
                  onChange={(e) => setCriteriaText(e.target.value)}
                  placeholder={t('hubPages.fleetSpecs.criteriaPlaceholder')}
                  className={`${inputClass} sm:col-span-2`}
                />
              </div>
              <div className="mt-2.5 flex justify-end">
                <button
                  type="button"
                  onClick={() => void createSpec()}
                  className="inline-flex items-center gap-1.5 rounded-lg bg-blue-600 px-3.5 py-1.5 text-xs font-medium text-white hover:bg-blue-700"
                >
                  <Plus className="h-3.5 w-3.5" />
                  {t('hubPages.fleetSpecs.addSpec')}
                </button>
              </div>
            </section>

            <section className="space-y-2.5">
              {specs.map((spec) => (
                <div key={spec.id} className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
                  <div className="flex flex-wrap items-start justify-between gap-2">
                    <div className="min-w-0">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className={`rounded px-1.5 py-0.5 text-[10px] font-medium uppercase ${statusClass(spec.status)}`}>
                          {spec.status}
                        </span>
                        <h3 className="text-sm font-semibold text-[var(--app-text)]">{spec.title}</h3>
                        <span className="rounded bg-[var(--app-selected)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--app-secondary)]">
                          {spec.agent_kind}
                        </span>
                      </div>
                      <p className="mt-1 text-xs text-[var(--app-secondary)]">{spec.scope}</p>
                      <p className="mt-1 font-mono text-[10px] text-[var(--app-secondary)]">
                        {spec.workspace_path}
                        {spec.branch_hint ? ` · branch: ${spec.branch_hint}` : ''}
                      </p>
                    </div>
                    <div className="flex items-center gap-1.5">
                      {spec.verification_cmd && (
                        <button
                          type="button"
                          disabled={verifyingId === spec.id}
                          onClick={() => void verifySpec(spec.id)}
                          className="inline-flex items-center gap-1 rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700 disabled:opacity-50"
                        >
                          {verifyingId === spec.id ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Play className="h-3.5 w-3.5" />}
                          {t('hubPages.fleetSpecs.verify')}
                        </button>
                      )}
                      <button
                        type="button"
                        onClick={() => void invoke('fleet_spec_delete', { id: spec.id }).then(() => refresh())}
                        className="rounded-lg p-1.5 text-[var(--app-secondary)] hover:bg-red-500/10 hover:text-red-600"
                        title={t('hubPages.fleetSpecs.deleteSpec')}
                      >
                        <Trash2 className="h-3.5 w-3.5" />
                      </button>
                    </div>
                  </div>
                  {spec.blocked_by.length > 0 && (
                    <p className="mt-2 rounded bg-amber-500/10 px-2 py-1 text-[11px] text-amber-800 dark:text-amber-300">
                      {t('hubPages.fleetSpecs.blockedBy', { deps: spec.blocked_by.join(', ') })}
                    </p>
                  )}
                  {spec.acceptance_criteria.length > 0 && (
                    <ul className="mt-2.5 space-y-1 border-t border-[var(--app-stroke)] pt-2 text-xs text-[var(--app-secondary)]">
                      {spec.acceptance_criteria.map((c, idx) => (
                        <li key={idx} className="flex items-center gap-1.5">
                          <CheckCircle2 className="h-3 w-3 shrink-0 text-[var(--app-secondary)]" />
                          {c}
                        </li>
                      ))}
                    </ul>
                  )}
                  {spec.verification_cmd && (
                    <div className="mt-2 flex items-center gap-1.5 font-mono text-[11px] text-[var(--app-secondary)]">
                      <Terminal className="h-3 w-3" />
                      {spec.verification_cmd}
                    </div>
                  )}
                </div>
              ))}
            </section>

            {runs.length > 0 && (
              <section className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
                <h2 className="mb-3 text-sm font-semibold text-[var(--app-text)]">
                  {t('hubPages.fleetSpecs.recentRuns')}
                </h2>
                <div className="space-y-2.5">
                  {runs.map((run) => (
                    <details key={run.run_id} className="rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] p-2.5 text-xs">
                      <summary className="flex cursor-pointer flex-wrap items-center gap-2">
                        {run.status === 'passed' ? (
                          <CheckCircle2 className="h-3.5 w-3.5 text-emerald-500" />
                        ) : (
                          <AlertCircle className="h-3.5 w-3.5 text-red-500" />
                        )}
                        <span className="font-mono font-semibold text-[var(--app-text)]">{run.command}</span>
                        <span className="text-[var(--app-secondary)]">{t('hubPages.fleetSpecs.exitCode', { code: run.exit_code })}</span>
                        {run.git_branch && (
                          <span className="inline-flex items-center gap-1 rounded bg-[var(--app-selected)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--app-secondary)]">
                            <GitBranch className="h-2.5 w-2.5" />
                            {run.git_branch}@{run.git_head ?? '?'}
                            {run.git_dirty ? ` ${t('hubPages.fleetSpecs.dirty')}` : ''}
                          </span>
                        )}
                      </summary>
                      <pre className="mt-2 max-h-60 overflow-auto whitespace-pre-wrap rounded border border-[var(--app-stroke)] bg-[var(--app-surface)] p-2 font-mono text-[11px] text-[var(--app-text)]">
                        {run.output_tail || t('hubPages.fleetSpecs.noOutput')}
                      </pre>
                    </details>
                  ))}
                </div>
              </section>
            )}
          </>
        )}

        {tab === 'tasks' && (
          <>
            {worker && (
              <section className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] px-4 py-3 text-xs">
                <div className="flex flex-wrap items-center gap-3">
                  <span className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-1 font-medium ${worker.paused ? 'bg-amber-500/15 text-amber-800 dark:text-amber-300' : 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'}`}>
                    {worker.paused ? t('hubPages.fleetSpecs.workerPaused') : t('hubPages.fleetSpecs.workerRunning')}
                  </span>
                  <span className="text-[var(--app-secondary)]">
                    {t('hubPages.fleetSpecs.workerStats', {
                      active: worker.active_workers,
                      max: worker.max_workers,
                      queued: worker.queued_tasks,
                      done: worker.completed_tasks,
                    })}
                  </span>
                </div>
                <div className="flex items-center gap-2">
                  <label className="flex items-center gap-1.5 text-[var(--app-secondary)]">
                    <span>Workers:</span>
                    <select
                      value={worker.max_workers}
                      onChange={(e) => void invoke('tsk_worker_configure', { max_workers: Number(e.target.value) }).then(() => refresh())}
                      className={inputClass}
                    >
                      {[1, 2, 3, 4, 6, 8].map((n) => <option key={n} value={n}>{n}</option>)}
                    </select>
                  </label>
                  <button
                    type="button"
                    onClick={() => void invoke('tsk_worker_configure', { paused: !worker.paused }).then(() => refresh())}
                    className="inline-flex items-center gap-1 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] px-2.5 py-1.5 font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)]"
                  >
                    {worker.paused ? <Play className="h-3.5 w-3.5" /> : <Pause className="h-3.5 w-3.5" />}
                    {worker.paused ? t('hubPages.fleetSpecs.resumeQueue') : t('hubPages.fleetSpecs.pauseQueue')}
                  </button>
                </div>
              </section>
            )}

            <section className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
              <div className="mb-3 flex flex-wrap items-center justify-between gap-2">
                <h2 className="text-sm font-semibold text-[var(--app-text)]">
                  {t('hubPages.fleetSpecs.tskEnqueueHeading')}
                </h2>
                <div className="flex flex-wrap gap-1.5">
                  {templates.map((tpl) => (
                    <button
                      key={tpl.id}
                      type="button"
                      onClick={() => {
                        setTskTemplateId(tpl.id)
                        setTskType(tpl.task_type)
                        setTskAgent(tpl.default_agent)
                      }}
                      className={`rounded-md border px-2 py-0.5 text-[11px] transition ${
                        tskTemplateId === tpl.id
                          ? 'border-[var(--app-accent)] bg-[var(--app-accent-soft)] text-[var(--app-accent)]'
                          : 'border-[var(--app-stroke)] bg-[var(--app-layer)] text-[var(--app-secondary)]'
                      }`}
                    >
                      {tpl.task_type}.md
                    </button>
                  ))}
                </div>
              </div>

              <div className="grid gap-2 sm:grid-cols-4">
                <input
                  value={tskTitle}
                  onChange={(e) => setTskTitle(e.target.value)}
                  placeholder={t('hubPages.fleetSpecs.taskTitlePlaceholder')}
                  className={`${inputClass} sm:col-span-2`}
                />
                <select value={tskAgent} onChange={(e) => setTskAgent(e.target.value)} className={inputClass}>
                  <option value="claude">Claude Code</option>
                  <option value="codex">Codex CLI</option>
                  <option value="gemini">Gemini CLI</option>
                  <option value="opencode">OpenCode</option>
                  <option value="shell">Shell Command</option>
                </select>
                <select value={tskPriority} onChange={(e) => setTskPriority(e.target.value)} className={inputClass}>
                  <option value="urgent">urgent</option>
                  <option value="high">high</option>
                  <option value="medium">medium</option>
                  <option value="low">low</option>
                </select>

                <select value={tskTier} onChange={(e) => setTskTier(e.target.value as 'container' | 'os_native' | 'worktree')} className={inputClass}>
                  <option value="container">{t('hubPages.fleetSpecs.tierContainer')}</option>
                  <option value="os_native">{t('hubPages.fleetSpecs.tierOsNative')}</option>
                  <option value="worktree">{t('hubPages.fleetSpecs.tierWorktree')}</option>
                </select>
                <select value={tskPolicy} onChange={(e) => setTskPolicy(e.target.value)} className={inputClass}>
                  {policies.map((p) => <option key={p.id} value={p.id}>{p.name} ({p.egress_mode})</option>)}
                </select>
                <div className="flex gap-1 sm:col-span-2">
                  <input
                    value={tskRepo}
                    onChange={(e) => setTskRepo(e.target.value)}
                    placeholder={t('hubPages.fleetSpecs.workspacePlaceholder')}
                    className={`min-w-0 flex-1 font-mono ${inputClass}`}
                  />
                  <button
                    type="button"
                    onClick={() => {
                      void open({ directory: true, title: t('hubPages.fleetSpecs.selectWorkspaceTitle') }).then((p) => {
                        if (typeof p === 'string') setTskRepo(p)
                      })
                    }}
                    className="rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2 text-xs text-[var(--app-secondary)] hover:bg-[var(--app-hover)]"
                  >
                    <FolderOpen className="h-3.5 w-3.5" />
                  </button>
                </div>

                <textarea
                  rows={3}
                  value={tskPrompt}
                  onChange={(e) => setTskPrompt(e.target.value)}
                  placeholder={t('hubPages.fleetSpecs.tskPromptPlaceholder')}
                  className={`${inputClass} sm:col-span-3`}
                />
                <div className="flex flex-col justify-between gap-2">
                  <input
                    value={tskVerifyCmd}
                    onChange={(e) => setTskVerifyCmd(e.target.value)}
                    placeholder={t('hubPages.fleetSpecs.verifyCmdPlaceholder')}
                    className={`font-mono ${inputClass}`}
                  />
                  <label className="inline-flex items-center gap-1.5 text-xs text-[var(--app-secondary)]">
                    <input
                      type="checkbox"
                      checked={tskAutoCommit}
                      onChange={(e) => setTskAutoCommit(e.target.checked)}
                    />
                    {t('hubPages.fleetSpecs.autoCommitBranch')}
                  </label>
                </div>
              </div>
              <div className="mt-3 flex justify-end">
                <button
                  type="button"
                  onClick={() => void enqueueTsk()}
                  className="inline-flex items-center gap-1.5 rounded-lg bg-blue-600 px-3.5 py-1.5 text-xs font-medium text-white hover:bg-blue-700"
                >
                  <Plus className="h-3.5 w-3.5" />
                  {t('hubPages.fleetSpecs.addTask')}
                </button>
              </div>
            </section>

            <section className="space-y-2.5">
              {tskTasks.length === 0 ? (
                <div className="rounded-xl border border-dashed border-[var(--app-control-stroke)] bg-[var(--app-surface)] p-6 text-center text-xs text-[var(--app-secondary)]">
                  {t('hubPages.fleetSpecs.tasksEmpty')}
                </div>
              ) : (
                tskTasks.map((task) => (
                  <div key={task.id} className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
                    <div className="flex flex-wrap items-start justify-between gap-2">
                      <div className="min-w-0">
                        <div className="flex flex-wrap items-center gap-2">
                          <span className={`rounded px-1.5 py-0.5 text-[10px] font-medium uppercase ${statusClass(task.status)}`}>
                            {task.status}
                          </span>
                          <h3 className="text-sm font-semibold text-[var(--app-text)]">{task.title}</h3>
                          <span className="rounded bg-[var(--app-accent-soft)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--app-accent)]">
                            {task.agent_kind} · {task.tier}
                          </span>
                          <span className="inline-flex items-center gap-1 rounded bg-[var(--app-selected)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--app-secondary)]">
                            <GitBranch className="h-2.5 w-2.5" />
                            {task.branch_name}
                            {task.commit_sha ? `@${task.commit_sha}` : ''}
                          </span>
                        </div>
                        <p className="mt-1 font-mono text-[10px] text-[var(--app-secondary)]">
                          {task.repo_path} · policy={task.policy_id}
                          {task.exit_code !== null && task.exit_code !== undefined ? ` · ${t('hubPages.fleetSpecs.exitCode', { code: task.exit_code })}` : ''}
                        </p>
                      </div>
                      <div className="flex items-center gap-1.5">
                        {(task.status === 'queued' || task.status === 'running') && (
                          <button
                            type="button"
                            onClick={() => void invoke('tsk_task_cancel', { id: task.id }).then(() => refresh())}
                            className="inline-flex items-center gap-1 rounded-lg border border-[var(--app-stroke)] px-2.5 py-1 text-xs text-[var(--app-text)]"
                          >
                            <XCircle className="h-3.5 w-3.5" /> Cancel
                          </button>
                        )}
                        {(task.status === 'failed' || task.status === 'cancelled') && (
                          <button
                            type="button"
                            onClick={() => void invoke('tsk_task_retry', { id: task.id }).then(() => refresh())}
                            className="inline-flex items-center gap-1 rounded-lg bg-blue-600 px-2.5 py-1 text-xs text-white"
                          >
                            <RotateCcw className="h-3.5 w-3.5" /> Retry
                          </button>
                        )}
                        <button
                          type="button"
                          onClick={() => void invoke('tsk_task_delete', { id: task.id }).then(() => refresh())}
                          className="rounded-lg p-1.5 text-[var(--app-secondary)] hover:bg-red-500/10 hover:text-red-600"
                          title={t('hubPages.fleetSpecs.deleteTask')}
                        >
                          <Trash2 className="h-3.5 w-3.5" />
                        </button>
                      </div>
                    </div>
                    {task.output_tail && (
                      <details className="mt-2.5 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] p-2 text-xs">
                        <summary className="cursor-pointer font-medium text-[var(--app-secondary)]">
                          {t('hubPages.fleetSpecs.taskOutput')}
                        </summary>
                        <pre className="mt-2 max-h-60 overflow-auto whitespace-pre-wrap rounded border border-[var(--app-stroke)] bg-[var(--app-surface)] p-2 font-mono text-[11px] text-[var(--app-text)]">
                          {task.output_tail}
                        </pre>
                      </details>
                    )}
                  </div>
                ))
              )}
            </section>
          </>
        )}

        {tab === 'sandbox' && (
          <>
            {probe && (
              <div className="grid gap-3 sm:grid-cols-3">
                <div className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4 text-xs">
                  <div className="flex items-center justify-between">
                    <span className="font-semibold text-[var(--app-text)]">{t('hubPages.fleetSpecs.tierContainer')}</span>
                    <span className={`rounded px-1.5 py-0.5 text-[10px] uppercase ${probe.tier1_container_online ? 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300' : 'bg-amber-500/15 text-amber-800 dark:text-amber-300'}`}>
                      {probe.tier1_container_online ? 'online' : 'standby'}
                    </span>
                  </div>
                  <p className="mt-1 font-mono text-[10px] text-[var(--app-secondary)]">{probe.tier1_url || 'local fallback'}</p>
                  <p className="mt-1 text-[var(--app-secondary)]">
                    Agents: {probe.tier1_agents.length > 0 ? probe.tier1_agents.join(', ') : 'claude, codex, gemini'}
                  </p>
                </div>

                <div className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4 text-xs">
                  <div className="flex items-center justify-between">
                    <span className="font-semibold text-[var(--app-text)]">{t('hubPages.fleetSpecs.tierOsNative')}</span>
                    <span className="rounded bg-emerald-500/15 px-1.5 py-0.5 text-[10px] uppercase text-emerald-700 dark:text-emerald-300">
                      {probe.tier2_bwrap_usable ? 'bwrap active' : 'clean-room env'}
                    </span>
                  </div>
                  <p className="mt-1 text-[var(--app-secondary)]">
                    bwrap binary: {probe.tier2_bwrap_installed ? 'yes' : 'clean-env fallback'} · stripped secrets
                  </p>
                </div>

                <div className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4 text-xs">
                  <div className="flex items-center justify-between">
                    <span className="font-semibold text-[var(--app-text)]">{t('hubPages.fleetSpecs.tierWorktree')}</span>
                    <span className="rounded bg-emerald-500/15 px-1.5 py-0.5 text-[10px] uppercase text-emerald-700 dark:text-emerald-300">
                      {probe.tier3_git_worktree_ready ? 'ready' : 'unavailable'}
                    </span>
                  </div>
                  <p className="mt-1 truncate font-mono text-[10px] text-[var(--app-secondary)]">{probe.worktree_root}</p>
                </div>
              </div>
            )}

            <section className="space-y-3 rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
              <h2 className="text-sm font-semibold text-[var(--app-text)]">{t('hubPages.fleetSpecs.policiesHeading')}</h2>
              <div className="grid gap-2 sm:grid-cols-4">
                <input
                  value={newPolName}
                  onChange={(e) => setNewPolName(e.target.value)}
                  placeholder={t('hubPages.fleetSpecs.policyNamePlaceholder')}
                  className={inputClass}
                />
                <select
                  value={newPolEgress}
                  onChange={(e) => setNewPolEgress(e.target.value as 'airgapped' | 'gateway_only' | 'scoped_allowlist')}
                  className={inputClass}
                >
                  <option value="airgapped">Egress: Air-Gapped</option>
                  <option value="gateway_only">Egress: Manifest Gateway Only</option>
                  <option value="scoped_allowlist">Egress: Scoped Allowlist</option>
                </select>
                <input
                  value={newPolDesc}
                  onChange={(e) => setNewPolDesc(e.target.value)}
                  placeholder={t('hubPages.fleetSpecs.scopePlaceholder')}
                  className={inputClass}
                />
                <button
                  type="button"
                  disabled={!newPolName.trim()}
                  onClick={() => void createCustomPolicy()}
                  className="rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700 disabled:opacity-50"
                >
                  {t('hubPages.fleetSpecs.addPolicyBtn')}
                </button>
              </div>
              <div className="grid gap-2.5 sm:grid-cols-3">
                {policies.map((pol) => (
                  <div key={pol.id} className="rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] p-3 text-xs">
                    <div className="flex items-center justify-between gap-1">
                      <span className="font-semibold text-[var(--app-text)]">{pol.name}</span>
                      <span className="rounded bg-[var(--app-accent-soft)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--app-accent)]">
                        {pol.egress_mode}
                      </span>
                    </div>
                    <p className="mt-1 text-[11px] text-[var(--app-secondary)]">{pol.description}</p>
                  </div>
                ))}
              </div>
            </section>

            <section className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
              <h2 className="mb-3 text-sm font-semibold text-[var(--app-text)]">{t('hubPages.fleetSpecs.receiptsHeading')}</h2>
              <div className="space-y-2">
                {receipts.length === 0 ? (
                  <p className="text-xs text-[var(--app-secondary)]">{t('hubPages.fleetSpecs.receiptsEmpty')}</p>
                ) : (
                  receipts.map((rc) => (
                    <div key={rc.id} className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] p-2.5 text-xs">
                      <div className="min-w-0">
                        <span className="font-mono font-semibold text-[var(--app-text)]">{rc.agent_kind}</span>
                        <span className="ml-2 rounded bg-[var(--app-selected)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--app-secondary)]">
                          {rc.tier} · {rc.isolation_driver} · {rc.egress_mode}
                        </span>
                        {rc.branch_name && (
                          <span className="ml-2 font-mono text-[10px] text-[var(--app-accent)]">{rc.branch_name}</span>
                        )}
                        <p className="mt-0.5 truncate font-mono text-[10px] text-[var(--app-secondary)]">{rc.command_summary}</p>
                      </div>
                      <span className={`rounded px-1.5 py-0.5 font-mono text-[10px] ${rc.exit_code === 0 ? 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300' : 'bg-red-500/15 text-red-700 dark:text-red-300'}`}>
                        exit {rc.exit_code} · {rc.duration_ms}ms
                      </span>
                    </div>
                  ))
                )}
              </div>
            </section>
          </>
        )}
      </div>
    </div>
  )
}
