import { useCallback, useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import {
  AlertTriangle,
  Bell,
  Bot,
  Check,
  CheckCircle2,
  Copy,
  Cpu,
  GitBranch,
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
  Users,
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

interface OrchAgent {
  id: string
  name: string
  role: string
  model: string
  runner: string
  skills: string[]
  system_prompt: string
  memory_enabled: boolean
  permissions: string[]
  status: string
}

interface OrchRunner {
  id: string
  label: string
  kind: string
  binary: string
  base_args: string[]
  resume_flag?: string | null
  endpoint?: string | null
  mcp_config_hint: string
}

interface OrchStatus {
  agents: OrchAgent[]
  custom_runners: OrchRunner[]
  agent_count: number
  custom_runner_count: number
}

interface OrchTeam {
  id: string
  name: string
  source: string
  repo_path?: string | null
  plan?: string | null
  agent_ids: string[]
  tier: string
  policy_id: string
  push_branch: boolean
  status: string
}

interface PipelineTask {
  id: string
  team_id: string
  title: string
  description: string
  acceptance: string
  task_type: string
  priority: string
  status: string
  assigned_agent?: string | null
  reviewer_agent?: string | null
  tsk_task_id?: string | null
  review_tsk_task_id?: string | null
  review_note?: string | null
  commit_sha?: string | null
  created_at: string
  updated_at: string
}

interface AgentLoad {
  id: string
  name: string
  role: string
  runner: string
  model: string
  status: string
  active_tasks: number
}

interface PipelineSnapshot {
  teams: OrchTeam[]
  team_count: number
  tasks: PipelineTask[]
  task_count: number
  task_counts: Record<string, number>
  agent_load: AgentLoad[]
  worker?: { queued_tasks: number; running_tasks: number; max_workers: number; paused: boolean } | null
}

interface RepoRegistration {
  id: string
  name: string
  url?: string | null
  local_path: string
  branch?: string | null
  commit_sha?: string | null
  status: string
  created_at: string
  updated_at: string
}

interface ProjectPlan {
  id: string
  repo_id?: string | null
  team_id?: string | null
  status: string
  current_version: number
  plan_json: Record<string, unknown>
  created_at: string
  updated_at: string
}

interface ReadinessCriterion {
  name: string
  met: boolean
  detail: string
}

interface ReadinessReport {
  team_id: string
  ready: boolean
  criteria: ReadinessCriterion[]
  task_counts: Record<string, number>
  report_markdown: string
  generated_at: string
}

type Tab = 'overview' | 'keys' | 'jobs' | 'automation' | 'team'

const JSON_HEADERS = {
  'Content-Type': 'application/json',
  'X-Requested-With': 'HiveDock',
}

const BUILTIN_RUNNERS = [
  'claude',
  'codex',
  'gemini',
  'opencode',
  'antigravity',
  'copilot',
  'pi',
  'omp',
  'mastracode',
]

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

  // Team & pipeline state
  const [orch, setOrch] = useState<OrchStatus | null>(null)
  const [pipeline, setPipeline] = useState<PipelineSnapshot | null>(null)
  const [teamBusy, setTeamBusy] = useState(false)
  const [buildName, setBuildName] = useState('')
  const [buildRepo, setBuildRepo] = useState('')
  const [buildPlan, setBuildPlan] = useState('')
  const [buildWorkers, setBuildWorkers] = useState(2)
  const [buildRunner, setBuildRunner] = useState('claude')
  const [buildModel, setBuildModel] = useState('auto')
  const [taskTeamId, setTaskTeamId] = useState('')
  const [taskTitle, setTaskTitle] = useState('')
  const [taskDesc, setTaskDesc] = useState('')
  const [taskAccept, setTaskAccept] = useState('')
  const [assignChoice, setAssignChoice] = useState<Record<string, string>>({})
  const [reviewNotes, setReviewNotes] = useState<Record<string, string>>({})
  const [runnerLabel, setRunnerLabel] = useState('')
  const [runnerKind, setRunnerKind] = useState<'cli' | 'remote'>('cli')
  const [runnerBinary, setRunnerBinary] = useState('')
  const [runnerEndpoint, setRunnerEndpoint] = useState('')

  // Repo registration + plan versioning + production-readiness state
  const [repos, setRepos] = useState<RepoRegistration[]>([])
  const [plans, setPlans] = useState<ProjectPlan[]>([])
  const [readiness, setReadiness] = useState<ReadinessReport | null>(null)
  const [readinessTeamId, setReadinessTeamId] = useState('')
  const [planGenTeamId, setPlanGenTeamId] = useState('')
  const [repoName, setRepoName] = useState('')
  const [repoUrl, setRepoUrl] = useState('')
  const [repoPath, setRepoPath] = useState('')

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

  const loadTeam = useCallback(async () => {
    setTeamBusy(true)
    try {
      const [os, ps, rs, pls] = await Promise.all([
        invoke<OrchStatus>('orchestrator_status'),
        invoke<PipelineSnapshot>('pipeline_status'),
        invoke<RepoRegistration[]>('repo_list').catch(() => [] as RepoRegistration[]),
        invoke<ProjectPlan[]>('plan_list').catch(() => [] as ProjectPlan[]),
      ])
      setOrch(os)
      setPipeline(ps)
      setRepos(rs)
      setPlans(pls)
      setTaskTeamId((cur) => cur || ps.teams[0]?.id || '')
      setReadinessTeamId((cur) => cur || ps.teams[0]?.id || '')
      setPlanGenTeamId((cur) => cur || ps.teams[0]?.id || '')
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    } finally {
      setTeamBusy(false)
    }
  }, [flash])

  useEffect(() => {
    if (!active) return
    if (tab === 'overview') void refreshOverview()
    if (tab === 'keys') void loadKeys()
    if (tab === 'jobs') void loadJobs()
    if (tab === 'automation') void loadAutomation()
    if (tab === 'team') void loadTeam()
  }, [active, tab, refreshOverview, loadKeys, loadJobs, loadAutomation, loadTeam])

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

  // ── Team & pipeline actions ──────────────────────────────────────────────

  async function runTeamAction(fn: () => Promise<unknown>, okMsg: string) {
    setTeamBusy(true)
    try {
      await fn()
      await loadTeam()
      flash('ok', okMsg)
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    } finally {
      setTeamBusy(false)
    }
  }

  async function buildTeam() {
    if (!buildRepo.trim() && !buildPlan.trim()) {
      flash('err', t('hubPages.agentsRunners.buildRequired'))
      return
    }
    await runTeamAction(
      () =>
        invoke('team_build', {
          input: {
            name: buildName.trim() || undefined,
            repo_path: buildRepo.trim() || undefined,
            plan: buildPlan.trim() || undefined,
            workers: buildWorkers,
            runner: buildRunner,
            model: buildModel.trim() || 'auto',
          },
        }),
      t('hubPages.agentsRunners.teamBuilt'),
    )
  }

  async function createTask() {
    if (!taskTeamId || !taskTitle.trim()) {
      flash('err', t('hubPages.agentsRunners.taskRequired'))
      return
    }
    await runTeamAction(
      () =>
        invoke('pipeline_task_create', {
          input: {
            team_id: taskTeamId,
            title: taskTitle.trim(),
            description: taskDesc.trim(),
            acceptance: taskAccept.trim(),
          },
        }),
      t('hubPages.agentsRunners.taskCreated'),
    )
    setTaskTitle('')
    setTaskDesc('')
    setTaskAccept('')
  }

  async function assignTask(taskId: string) {
    const agentId = assignChoice[taskId]
    if (!agentId) {
      flash('err', t('hubPages.agentsRunners.assignRequired'))
      return
    }
    await runTeamAction(
      () => invoke('pipeline_task_assign', { task_id: taskId, agent_id: agentId }),
      t('hubPages.agentsRunners.taskAssigned'),
    )
  }

  async function syncTask(taskId: string) {
    await runTeamAction(() => invoke('pipeline_task_sync', { task_id: taskId }), t('hubPages.agentsRunners.taskSynced'))
  }

  async function reviewTask(taskId: string, approved: boolean) {
    await runTeamAction(
      () =>
        invoke('pipeline_task_review', {
          task_id: taskId,
          input: { approved, note: (reviewNotes[taskId] || '').trim() },
        }),
      approved ? t('hubPages.agentsRunners.taskApproved') : t('hubPages.agentsRunners.taskRejected'),
    )
  }

  async function pushTask(taskId: string) {
    await runTeamAction(() => invoke('pipeline_task_push', { task_id: taskId }), t('hubPages.agentsRunners.taskPushed'))
  }

  async function cancelTask(taskId: string) {
    await runTeamAction(() => invoke('pipeline_task_cancel', { task_id: taskId }), t('hubPages.agentsRunners.taskCancelled'))
  }

  async function deleteTask(taskId: string) {
    await runTeamAction(() => invoke('pipeline_task_delete', { task_id: taskId }), t('hubPages.agentsRunners.taskDeleted'))
  }

  async function deleteTeam(teamId: string) {
    await runTeamAction(() => invoke('team_delete', { id: teamId }), t('hubPages.agentsRunners.teamDeleted'))
  }

  async function deleteAgent(agentId: string) {
    await runTeamAction(() => invoke('agent_delete', { id: agentId }), t('hubPages.agentsRunners.agentDeleted'))
  }

  async function deleteRunner(runnerId: string) {
    await runTeamAction(() => invoke('runner_delete', { id: runnerId }), t('hubPages.agentsRunners.runnerDeleted'))
  }

  async function addRunner() {
    if (!runnerLabel.trim() || (runnerKind === 'cli' && !runnerBinary.trim()) || (runnerKind === 'remote' && !runnerEndpoint.trim())) {
      flash('err', t('hubPages.agentsRunners.runnerRequired'))
      return
    }
    await runTeamAction(
      () =>
        invoke('runner_upsert', {
          input: {
            label: runnerLabel.trim(),
            kind: runnerKind,
            binary: runnerKind === 'cli' ? runnerBinary.trim() : '',
            endpoint: runnerKind === 'remote' ? runnerEndpoint.trim() : undefined,
          },
        }),
      t('hubPages.agentsRunners.runnerAdded'),
    )
    setRunnerLabel('')
    setRunnerBinary('')
    setRunnerEndpoint('')
  }

  async function registerRepo() {
    if (!repoName.trim() || !repoPath.trim()) {
      flash('err', t('hubPages.agentsRunners.repoRequired'))
      return
    }
    await runTeamAction(
      () =>
        invoke('repo_register', {
          input: {
            name: repoName.trim(),
            url: repoUrl.trim() || undefined,
            local_path: repoPath.trim(),
          },
        }),
      t('hubPages.agentsRunners.repoRegistered'),
    )
    setRepoName('')
    setRepoUrl('')
    setRepoPath('')
  }

  async function deleteRepo(repoId: string) {
    await runTeamAction(() => invoke('repo_delete', { id: repoId }), t('hubPages.agentsRunners.repoDeleted'))
  }

  async function releasePlan(planId: string, approved: boolean) {
    await runTeamAction(
      () => invoke('plan_release', { plan_id: planId, approved, approved_by: 'operator' }),
      approved ? t('hubPages.agentsRunners.planReleased') : t('hubPages.agentsRunners.planRejected'),
    )
  }

  async function checkReadiness() {
    if (!readinessTeamId) {
      flash('err', t('hubPages.agentsRunners.readinessRequired'))
      return
    }
    setTeamBusy(true)
    try {
      const report = await invoke<ReadinessReport>('production_readiness', { team_id: readinessTeamId })
      setReadiness(report)
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    } finally {
      setTeamBusy(false)
    }
  }

  async function generatePlan() {
    if (!planGenTeamId) {
      flash('err', t('hubPages.agentsRunners.planGenerateRequired'))
      return
    }
    await runTeamAction(
      () => invoke('generate_plan', { input: { team_id: planGenTeamId, only_approved: true } }),
      t('hubPages.agentsRunners.planGenerated'),
    )
  }

  const inputClass =
    'rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2.5 py-1.5 text-xs text-[var(--app-text)] placeholder:text-[var(--app-tertiary)] focus:border-[var(--app-accent)] focus:outline-none'

  const statusTone = (s: string) =>
    s === 'pushed' || s === 'succeeded' || s === 'approved'
      ? 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
      : s === 'failed' || s === 'rejected'
        ? 'bg-red-500/15 text-red-700 dark:text-red-300'
        : s === 'cancelled' || s === 'archived'
          ? 'bg-[var(--app-selected)] text-[var(--app-secondary)]'
          : 'bg-[var(--app-accent-soft)] text-[var(--app-accent)]'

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
          { id: 'team', label: t('hubPages.agentsRunners.tabTeam'), icon: Users },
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
        {(keysBusy || jobsBusy || autoBusy || teamBusy) && (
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

        {tab === 'team' && (
          <div className="mx-auto max-w-6xl space-y-5">
            <section className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
              <h2 className="mb-3 flex items-center gap-2 text-sm font-semibold text-[var(--app-text)]">
                <Users className="h-4 w-4 text-[var(--app-accent)]" />
                {t('hubPages.agentsRunners.teamBuildTitle')}
              </h2>
              <p className="mb-3 text-xs text-[var(--app-secondary)]">{t('hubPages.agentsRunners.teamBuildHint')}</p>
              <div className="grid gap-2 sm:grid-cols-2">
                <input
                  value={buildName}
                  onChange={(e) => setBuildName(e.target.value)}
                  placeholder={t('hubPages.agentsRunners.buildNamePlaceholder')}
                  className={inputClass}
                />
                <input
                  value={buildRepo}
                  onChange={(e) => setBuildRepo(e.target.value)}
                  placeholder={t('hubPages.agentsRunners.buildRepoPlaceholder')}
                  className={`font-mono ${inputClass}`}
                />
                <textarea
                  value={buildPlan}
                  onChange={(e) => setBuildPlan(e.target.value)}
                  rows={3}
                  placeholder={t('hubPages.agentsRunners.buildPlanPlaceholder')}
                  className={`sm:col-span-2 ${inputClass}`}
                />
                <label className="flex items-center gap-2 text-xs text-[var(--app-text)]">
                  {t('hubPages.agentsRunners.buildWorkersLabel')}
                  <input
                    type="number"
                    min={1}
                    max={8}
                    value={buildWorkers}
                    onChange={(e) => setBuildWorkers(Math.min(8, Math.max(1, Number(e.target.value) || 1)))}
                    className={`w-20 font-mono ${inputClass}`}
                  />
                </label>
                <div className="grid grid-cols-2 gap-2">
                  <select value={buildRunner} onChange={(e) => setBuildRunner(e.target.value)} className={inputClass}>
                    {[...BUILTIN_RUNNERS, ...(orch?.custom_runners.map((r) => r.id) ?? [])].map((id) => (
                      <option key={id} value={id}>{id}</option>
                    ))}
                  </select>
                  <input
                    value={buildModel}
                    onChange={(e) => setBuildModel(e.target.value)}
                    placeholder={t('hubPages.agentsRunners.buildModelPlaceholder')}
                    className={`font-mono ${inputClass}`}
                  />
                </div>
              </div>
              <div className="mt-3 flex justify-end">
                <button
                  type="button"
                  disabled={teamBusy}
                  onClick={() => void buildTeam()}
                  className="inline-flex items-center gap-1.5 rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700 disabled:opacity-50"
                >
                  <Users className="h-3.5 w-3.5" />
                  {t('hubPages.agentsRunners.buildTeamBtn')}
                </button>
              </div>
            </section>

            <section>
              <h2 className="mb-3 flex items-center gap-2 text-sm font-semibold text-[var(--app-text)]">
                <Users className="h-4 w-4 text-[var(--app-accent)]" />
                {t('hubPages.agentsRunners.teamsTitle', { count: pipeline?.team_count ?? 0 })}
              </h2>
              {(pipeline?.teams.length ?? 0) === 0 ? (
                <div className="rounded-xl border border-dashed border-[var(--app-control-stroke)] bg-[var(--app-surface)] p-6 text-center text-xs text-[var(--app-secondary)]">
                  {t('hubPages.agentsRunners.teamsEmpty')}
                </div>
              ) : (
                <div className="grid gap-3 md:grid-cols-2">
                  {pipeline?.teams.map((team) => (
                    <div key={team.id} className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-3.5 text-xs">
                      <div className="flex items-center justify-between gap-2">
                        <span className="text-sm font-semibold text-[var(--app-text)]">{team.name}</span>
                        <div className="flex items-center gap-1.5">
                          <span className={`rounded px-1.5 py-0.5 font-mono text-[10px] ${statusTone(team.status)}`}>{team.status}</span>
                          <button
                            type="button"
                            onClick={() => void deleteTeam(team.id)}
                            className="rounded p-1 text-[var(--app-secondary)] hover:bg-[var(--app-hover)] hover:text-red-600"
                            title={t('hubPages.agentsRunners.deleteTeamBtn')}
                          >
                            <Trash2 className="h-3.5 w-3.5" />
                          </button>
                        </div>
                      </div>
                      <p className="mt-1 font-mono text-[10px] text-[var(--app-secondary)]">
                        {team.id} · {team.source} · {team.agent_ids.length} agents · tier {team.tier} · {team.policy_id}
                      </p>
                      {team.repo_path && (
                        <p className="mt-1 truncate font-mono text-[10px] text-[var(--app-secondary)]">{team.repo_path}</p>
                      )}
                      {team.push_branch && (
                        <span className="mt-1.5 inline-block rounded bg-amber-500/15 px-1.5 py-0.5 font-mono text-[10px] text-amber-700 dark:text-amber-300">
                          {t('hubPages.agentsRunners.pushBranchBadge')}
                        </span>
                      )}
                    </div>
                  ))}
                </div>
              )}
            </section>

            <section>
              <h2 className="mb-3 flex items-center gap-2 text-sm font-semibold text-[var(--app-text)]">
                <Bot className="h-4 w-4 text-[var(--app-accent)]" />
                {t('hubPages.agentsRunners.agentsTitle', { count: orch?.agent_count ?? 0 })}
              </h2>
              {(orch?.agents.length ?? 0) === 0 ? (
                <div className="rounded-xl border border-dashed border-[var(--app-control-stroke)] bg-[var(--app-surface)] p-6 text-center text-xs text-[var(--app-secondary)]">
                  {t('hubPages.agentsRunners.agentsEmpty')}
                </div>
              ) : (
                <div className="grid gap-3 md:grid-cols-2 xl:grid-cols-3">
                  {orch?.agents.map((a) => {
                    const load = pipeline?.agent_load.find((l) => l.id === a.id)
                    return (
                      <div key={a.id} className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-3.5 text-xs">
                        <div className="flex items-center justify-between gap-2">
                          <span className="truncate text-sm font-semibold text-[var(--app-text)]">{a.name}</span>
                          <div className="flex items-center gap-1.5">
                            <span className="rounded bg-[var(--app-accent-soft)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--app-accent)]">{a.role}</span>
                            <button
                              type="button"
                              onClick={() => void deleteAgent(a.id)}
                              className="rounded p-1 text-[var(--app-secondary)] hover:bg-[var(--app-hover)] hover:text-red-600"
                              title={t('hubPages.agentsRunners.deleteAgentBtn')}
                            >
                              <Trash2 className="h-3.5 w-3.5" />
                            </button>
                          </div>
                        </div>
                        <p className="mt-1 font-mono text-[10px] text-[var(--app-secondary)]">
                          {a.id} · runner {a.runner} · model {a.model}
                        </p>
                        <div className="mt-1.5 flex flex-wrap items-center gap-1">
                          {a.skills.map((s) => (
                            <span key={s} className="rounded bg-[var(--app-selected)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--app-secondary)]">{s}</span>
                          ))}
                          {a.memory_enabled && (
                            <span className="rounded bg-emerald-500/15 px-1.5 py-0.5 font-mono text-[10px] text-emerald-700 dark:text-emerald-300">
                              {t('hubPages.agentsRunners.memoryBadge')}
                            </span>
                          )}
                          {(load?.active_tasks ?? 0) > 0 && (
                            <span className="rounded bg-sky-500/15 px-1.5 py-0.5 font-mono text-[10px] text-sky-700 dark:text-sky-300">
                              {t('hubPages.agentsRunners.activeTasksBadge', { count: load?.active_tasks ?? 0 })}
                            </span>
                          )}
                        </div>
                        <p className="mt-1.5 truncate font-mono text-[10px] text-[var(--app-secondary)]" title={a.permissions.join(', ')}>
                          {a.permissions.join(' · ') || '—'}
                        </p>
                      </div>
                    )
                  })}
                </div>
              )}
            </section>

            <section className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
              <h2 className="mb-3 flex items-center gap-2 text-sm font-semibold text-[var(--app-text)]">
                <PlugZap className="h-4 w-4 text-[var(--app-accent)]" />
                {t('hubPages.agentsRunners.customRunnersTitle', { count: orch?.custom_runner_count ?? 0 })}
              </h2>
              <div className="grid gap-2 sm:grid-cols-4">
                <input value={runnerLabel} onChange={(e) => setRunnerLabel(e.target.value)} placeholder={t('hubPages.agentsRunners.runnerLabelPlaceholder')} className={inputClass} />
                <select value={runnerKind} onChange={(e) => setRunnerKind(e.target.value as 'cli' | 'remote')} className={inputClass}>
                  <option value="cli">cli</option>
                  <option value="remote">remote</option>
                </select>
                {runnerKind === 'cli' ? (
                  <input value={runnerBinary} onChange={(e) => setRunnerBinary(e.target.value)} placeholder={t('hubPages.agentsRunners.runnerBinaryPlaceholder')} className={`font-mono ${inputClass}`} />
                ) : (
                  <input value={runnerEndpoint} onChange={(e) => setRunnerEndpoint(e.target.value)} placeholder={t('hubPages.agentsRunners.runnerEndpointPlaceholder')} className={`font-mono sm:col-span-2 ${inputClass}`} />
                )}
                <button
                  type="button"
                  disabled={teamBusy}
                  onClick={() => void addRunner()}
                  className="inline-flex items-center justify-center gap-1.5 rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700 disabled:opacity-50"
                >
                  <PlugZap className="h-3.5 w-3.5" />
                  {t('hubPages.agentsRunners.addRunnerBtn')}
                </button>
              </div>
              {(orch?.custom_runners.length ?? 0) > 0 && (
                <div className="mt-3 space-y-1.5">
                  {orch?.custom_runners.map((r) => (
                    <div key={r.id} className="flex items-center justify-between gap-2 rounded border border-[var(--app-stroke)] bg-[var(--app-layer)] px-2.5 py-1.5 font-mono text-[10px]">
                      <span className="truncate text-[var(--app-text)]">
                        {r.label} · {r.kind} · {r.kind === 'cli' ? r.binary : r.endpoint}
                      </span>
                      <button
                        type="button"
                        onClick={() => void deleteRunner(r.id)}
                        className="rounded p-1 text-[var(--app-secondary)] hover:bg-[var(--app-hover)] hover:text-red-600"
                        title={t('hubPages.agentsRunners.deleteRunnerBtn')}
                      >
                        <Trash2 className="h-3 w-3" />
                      </button>
                    </div>
                  ))}
                </div>
              )}
            </section>

            <section className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
              <h2 className="mb-3 flex items-center gap-2 text-sm font-semibold text-[var(--app-text)]">
                <GitBranch className="h-4 w-4 text-[var(--app-accent)]" />
                {t('hubPages.agentsRunners.pipelineTitle', { count: pipeline?.task_count ?? 0 })}
              </h2>
              {pipeline?.worker && (
                <p className="mb-3 font-mono text-[10px] text-[var(--app-secondary)]">
                  {t('hubPages.agentsRunners.workerQueue', {
                    queued: pipeline.worker.queued_tasks,
                    running: pipeline.worker.running_tasks,
                    max: pipeline.worker.max_workers,
                    paused: pipeline.worker.paused ? t('hubPages.agentsRunners.workerPaused') : t('hubPages.agentsRunners.workerRunning'),
                  })}
                </p>
              )}
              <div className="grid gap-2 sm:grid-cols-2">
                <select value={taskTeamId} onChange={(e) => setTaskTeamId(e.target.value)} className={inputClass}>
                  {(pipeline?.teams ?? []).map((team) => (
                    <option key={team.id} value={team.id}>{team.name}</option>
                  ))}
                </select>
                <input value={taskTitle} onChange={(e) => setTaskTitle(e.target.value)} placeholder={t('hubPages.agentsRunners.taskTitlePlaceholder')} className={inputClass} />
                <input value={taskDesc} onChange={(e) => setTaskDesc(e.target.value)} placeholder={t('hubPages.agentsRunners.taskDescPlaceholder')} className={inputClass} />
                <input value={taskAccept} onChange={(e) => setTaskAccept(e.target.value)} placeholder={t('hubPages.agentsRunners.taskAcceptPlaceholder')} className={inputClass} />
              </div>
              <div className="mt-3 flex justify-end">
                <button
                  type="button"
                  disabled={teamBusy || (pipeline?.teams.length ?? 0) === 0}
                  onClick={() => void createTask()}
                  className="inline-flex items-center gap-1.5 rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700 disabled:opacity-50"
                >
                  <ListChecks className="h-3.5 w-3.5" />
                  {t('hubPages.agentsRunners.createTaskBtn')}
                </button>
              </div>

              <div className="mt-4 space-y-2">
                {(pipeline?.tasks.length ?? 0) === 0 ? (
                  <div className="rounded-xl border border-dashed border-[var(--app-control-stroke)] bg-[var(--app-layer)] p-6 text-center text-xs text-[var(--app-secondary)]">
                    {t('hubPages.agentsRunners.pipelineEmpty')}
                  </div>
                ) : (
                  pipeline?.tasks.map((task) => (
                    <div key={task.id} className="rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] px-3 py-2.5 text-xs">
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <div className="min-w-0">
                          <span className="font-semibold text-[var(--app-text)]">{task.title}</span>
                          <span className="ml-2 rounded bg-[var(--app-selected)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--app-secondary)]">
                            {task.task_type} · {task.priority}
                          </span>
                        </div>
                        <span className={`rounded px-1.5 py-0.5 font-mono text-[10px] ${statusTone(task.status)}`}>{task.status}</span>
                      </div>
                      <p className="mt-1 font-mono text-[10px] text-[var(--app-secondary)]">
                        {task.id}
                        {task.assigned_agent ? ` · ${task.assigned_agent}` : ''}
                        {task.commit_sha ? ` · ${task.commit_sha}` : ''}
                      </p>
                      {task.review_note && (
                        <p className="mt-1 text-[11px] text-[var(--app-secondary)]">↳ {task.review_note}</p>
                      )}
                      <div className="mt-2 flex flex-wrap items-center gap-1.5">
                        {(['open', 'rejected', 'failed'].includes(task.status)) && (
                          <>
                            <select
                              value={assignChoice[task.id] ?? ''}
                              onChange={(e) => setAssignChoice((c) => ({ ...c, [task.id]: e.target.value }))}
                              className={`max-w-[220px] ${inputClass}`}
                            >
                              <option value="">{t('hubPages.agentsRunners.assignAgentPlaceholder')}</option>
                              {(orch?.agents ?? []).filter((a) => a.status === 'active').map((a) => (
                                <option key={a.id} value={a.id}>{a.name} ({a.role})</option>
                              ))}
                            </select>
                            <button
                              type="button"
                              disabled={teamBusy}
                              onClick={() => void assignTask(task.id)}
                              className="inline-flex items-center gap-1 rounded-lg bg-blue-600 px-2.5 py-1 text-[11px] font-medium text-white hover:bg-blue-700 disabled:opacity-50"
                            >
                              <Play className="h-3 w-3" /> {t('hubPages.agentsRunners.assignBtn')}
                            </button>
                          </>
                        )}
                        {(['assigned', 'running'].includes(task.status)) && (
                          <button
                            type="button"
                            disabled={teamBusy}
                            onClick={() => void syncTask(task.id)}
                            className="inline-flex items-center gap-1 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2.5 py-1 text-[11px] font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)]"
                          >
                            <RefreshCw className="h-3 w-3" /> {t('hubPages.agentsRunners.syncBtn')}
                          </button>
                        )}
                        {task.status === 'in_review' && (
                          <>
                            <input
                              value={reviewNotes[task.id] ?? ''}
                              onChange={(e) => setReviewNotes((c) => ({ ...c, [task.id]: e.target.value }))}
                              placeholder={t('hubPages.agentsRunners.reviewNotePlaceholder')}
                              className={`min-w-[160px] flex-1 ${inputClass}`}
                            />
                            <button
                              type="button"
                              disabled={teamBusy}
                              onClick={() => void reviewTask(task.id, true)}
                              className="inline-flex items-center gap-1 rounded-lg bg-emerald-600 px-2.5 py-1 text-[11px] font-medium text-white hover:bg-emerald-700 disabled:opacity-50"
                            >
                              <Check className="h-3 w-3" /> {t('hubPages.agentsRunners.approveBtn')}
                            </button>
                            <button
                              type="button"
                              disabled={teamBusy}
                              onClick={() => void reviewTask(task.id, false)}
                              className="inline-flex items-center gap-1 rounded-lg border border-red-500/30 bg-red-500/10 px-2.5 py-1 text-[11px] font-medium text-red-700 hover:bg-red-500/20 dark:text-red-300"
                            >
                              <X className="h-3 w-3" /> {t('hubPages.agentsRunners.rejectBtn')}
                            </button>
                          </>
                        )}
                        {task.status === 'approved' && (
                          <button
                            type="button"
                            disabled={teamBusy}
                            onClick={() => void pushTask(task.id)}
                            className="inline-flex items-center gap-1 rounded-lg bg-blue-600 px-2.5 py-1 text-[11px] font-medium text-white hover:bg-blue-700 disabled:opacity-50"
                          >
                            <GitBranch className="h-3 w-3" /> {t('hubPages.agentsRunners.pushBtn')}
                          </button>
                        )}
                        {(['open', 'assigned', 'running', 'in_review', 'approved'].includes(task.status)) && (
                          <button
                            type="button"
                            disabled={teamBusy}
                            onClick={() => void cancelTask(task.id)}
                            className="inline-flex items-center gap-1 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2.5 py-1 text-[11px] font-medium text-[var(--app-secondary)] hover:bg-[var(--app-hover)]"
                          >
                            <Trash2 className="h-3 w-3" /> {t('hubPages.agentsRunners.cancelTaskBtn')}
                          </button>
                        )}
                        {(['pushed', 'cancelled'].includes(task.status)) && (
                          <button
                            type="button"
                            disabled={teamBusy}
                            onClick={() => void deleteTask(task.id)}
                            className="inline-flex items-center gap-1 rounded-lg border border-red-500/30 bg-red-500/10 px-2.5 py-1 text-[11px] font-medium text-red-700 hover:bg-red-500/20 dark:text-red-300"
                          >
                            <Trash2 className="h-3 w-3" /> {t('hubPages.agentsRunners.deleteTaskBtn')}
                          </button>
                        )}
                      </div>
                    </div>
                  ))
                )}
              </div>
            </section>

            <section className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
              <h2 className="mb-3 flex items-center gap-2 text-sm font-semibold text-[var(--app-text)]">
                <HardDrive className="h-4 w-4 text-[var(--app-accent)]" />
                {t('hubPages.agentsRunners.repoTitle', { count: repos.length })}
              </h2>
              <p className="mb-3 text-xs text-[var(--app-secondary)]">{t('hubPages.agentsRunners.repoHint')}</p>
              <div className="grid gap-2 sm:grid-cols-3">
                <input value={repoName} onChange={(e) => setRepoName(e.target.value)} placeholder={t('hubPages.agentsRunners.repoNamePlaceholder')} className={inputClass} />
                <input value={repoUrl} onChange={(e) => setRepoUrl(e.target.value)} placeholder={t('hubPages.agentsRunners.repoUrlPlaceholder')} className={`font-mono ${inputClass}`} />
                <input value={repoPath} onChange={(e) => setRepoPath(e.target.value)} placeholder={t('hubPages.agentsRunners.repoPathPlaceholder')} className={`font-mono ${inputClass}`} />
              </div>
              <div className="mt-3 flex justify-end">
                <button type="button" disabled={teamBusy} onClick={() => void registerRepo()} className="inline-flex items-center gap-1.5 rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700 disabled:opacity-50">
                  <HardDrive className="h-3.5 w-3.5" />
                  {t('hubPages.agentsRunners.registerRepoBtn')}
                </button>
              </div>
              {repos.length > 0 && (
                <div className="mt-3 space-y-1.5">
                  {repos.map((r) => (
                    <div key={r.id} className="flex items-center justify-between gap-2 rounded border border-[var(--app-stroke)] bg-[var(--app-layer)] px-2.5 py-1.5 text-xs">
                      <div className="min-w-0">
                        <span className="font-semibold text-[var(--app-text)]">{r.name}</span>
                        <span className="ml-2 font-mono text-[10px] text-[var(--app-secondary)]">{r.local_path}</span>
                        {r.branch && <span className="ml-2 rounded bg-[var(--app-selected)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--app-secondary)]">{r.branch}</span>}
                        {r.commit_sha && <span className="ml-2 font-mono text-[10px] text-[var(--app-secondary)]">{r.commit_sha.slice(0, 8)}</span>}
                      </div>
                      <button type="button" onClick={() => void deleteRepo(r.id)} className="rounded p-1 text-[var(--app-secondary)] hover:bg-[var(--app-hover)] hover:text-red-600" title={t('hubPages.agentsRunners.deleteRepoBtn')}>
                        <Trash2 className="h-3 w-3" />
                      </button>
                    </div>
                  ))}
                </div>
              )}
            </section>

            <section>
              <h2 className="mb-3 flex items-center gap-2 text-sm font-semibold text-[var(--app-text)]">
                <Workflow className="h-4 w-4 text-[var(--app-accent)]" />
                {t('hubPages.agentsRunners.plansTitle', { count: plans.length })}
              </h2>
              <div className="mb-3 flex flex-wrap items-end gap-2 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] p-2.5">
                <label className="flex flex-1 flex-col gap-1 text-xs text-[var(--app-text)]">
                  {t('hubPages.agentsRunners.planGenTeamLabel')}
                  <select value={planGenTeamId} onChange={(e) => setPlanGenTeamId(e.target.value)} className={inputClass}>
                    {(pipeline?.teams ?? []).map((team) => (
                      <option key={team.id} value={team.id}>{team.name}</option>
                    ))}
                  </select>
                </label>
                <button type="button" disabled={teamBusy || (pipeline?.teams.length ?? 0) === 0} onClick={() => void generatePlan()} className="inline-flex items-center gap-1.5 rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700 disabled:opacity-50">
                  <Workflow className="h-3.5 w-3.5" />
                  {t('hubPages.agentsRunners.generatePlanBtn')}
                </button>
              </div>
              {plans.length === 0 ? (
                <div className="rounded-xl border border-dashed border-[var(--app-control-stroke)] bg-[var(--app-surface)] p-6 text-center text-xs text-[var(--app-secondary)]">
                  {t('hubPages.agentsRunners.plansEmpty')}
                </div>
              ) : (
                <div className="grid gap-3 md:grid-cols-2">
                  {plans.map((p) => (
                    <div key={p.id} className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-3.5 text-xs">
                      <div className="flex items-center justify-between gap-2">
                        <span className="truncate text-sm font-semibold text-[var(--app-text)]">{p.id}</span>
                        <span className={`rounded px-1.5 py-0.5 font-mono text-[10px] ${statusTone(p.status === 'released' ? 'pushed' : p.status === 'rejected' ? 'rejected' : 'open')}`}>{p.status}</span>
                      </div>
                      <p className="mt-1 font-mono text-[10px] text-[var(--app-secondary)]">
                        version {p.current_version}{p.repo_id ? ` · ${p.repo_id}` : ''}{p.team_id ? ` · ${p.team_id}` : ''}
                      </p>
                      {p.status !== 'released' && p.status !== 'rejected' && (
                        <div className="mt-2 flex items-center gap-1.5">
                          <button type="button" disabled={teamBusy} onClick={() => void releasePlan(p.id, true)} className="inline-flex items-center gap-1 rounded-lg bg-emerald-600 px-2.5 py-1 text-[11px] font-medium text-white hover:bg-emerald-700 disabled:opacity-50">
                            <Check className="h-3 w-3" /> {t('hubPages.agentsRunners.releasePlanBtn')}
                          </button>
                          <button type="button" disabled={teamBusy} onClick={() => void releasePlan(p.id, false)} className="inline-flex items-center gap-1 rounded-lg border border-red-500/30 bg-red-500/10 px-2.5 py-1 text-[11px] font-medium text-red-700 hover:bg-red-500/20 dark:text-red-300">
                            <X className="h-3 w-3" /> {t('hubPages.agentsRunners.rejectPlanBtn')}
                          </button>
                        </div>
                      )}
                    </div>
                  ))}
                </div>
              )}
            </section>

            <section className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
              <h2 className="mb-3 flex items-center gap-2 text-sm font-semibold text-[var(--app-text)]">
                <CheckCircle2 className="h-4 w-4 text-[var(--app-accent)]" />
                {t('hubPages.agentsRunners.readinessTitle')}
              </h2>
              <div className="flex flex-wrap items-end gap-2">
                <label className="flex flex-1 flex-col gap-1 text-xs text-[var(--app-text)]">
                  {t('hubPages.agentsRunners.readinessTeamLabel')}
                  <select value={readinessTeamId} onChange={(e) => setReadinessTeamId(e.target.value)} className={inputClass}>
                    {(pipeline?.teams ?? []).map((team) => (
                      <option key={team.id} value={team.id}>{team.name}</option>
                    ))}
                  </select>
                </label>
                <button type="button" disabled={teamBusy || (pipeline?.teams.length ?? 0) === 0} onClick={() => void checkReadiness()} className="inline-flex items-center gap-1.5 rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700 disabled:opacity-50">
                  <CheckCircle2 className="h-3.5 w-3.5" />
                  {t('hubPages.agentsRunners.checkReadinessBtn')}
                </button>
              </div>
              {readiness && (
                <div className="mt-3 space-y-2">
                  <div className={`rounded-lg px-3 py-2 text-xs font-semibold ${readiness.ready ? 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300' : 'bg-amber-500/15 text-amber-700 dark:text-amber-300'}`}>
                    {readiness.ready ? t('hubPages.agentsRunners.readinessReady') : t('hubPages.agentsRunners.readinessNotReady')}
                  </div>
                  <div className="space-y-1">
                    {readiness.criteria.map((c) => (
                      <div key={c.name} className="flex items-start gap-2 rounded border border-[var(--app-stroke)] bg-[var(--app-layer)] px-2.5 py-1.5 text-xs">
                        {c.met ? <Check className="mt-0.5 h-3.5 w-3.5 shrink-0 text-emerald-500" /> : <X className="mt-0.5 h-3.5 w-3.5 shrink-0 text-red-500" />}
                        <div className="min-w-0">
                          <span className="font-mono text-[10px] text-[var(--app-text)]">{c.name}</span>
                          <p className="text-[11px] text-[var(--app-secondary)]">{c.detail}</p>
                        </div>
                      </div>
                    ))}
                  </div>
                </div>
              )}
            </section>
          </div>
        )}
      </div>
    </div>
  )
}
