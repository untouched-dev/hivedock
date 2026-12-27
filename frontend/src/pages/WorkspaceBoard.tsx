import { useCallback, useEffect, useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import {
  Bot,
  CalendarRange,
  CheckSquare,
  FileText,
  Inbox,
  KanbanSquare,
  List,
  Loader2,
  Play,
  Plus,
  RefreshCw,
  Rocket,
  Search,
  Sparkles,
  Trash2,
  Wrench,
  X,
} from 'lucide-react'
import { invoke, listen } from '../lib/webBridge'

interface K2pProject {
  id: string
  key: string
  name: string
  description: string
  next_seq: number
}

interface K2pIssue {
  id: string
  project_id: string
  project_key: string
  number: number
  key: string
  title: string
  description: string
  status: string
  priority: string
  issue_type: string
  assignee?: string | null
  cycle_id?: string | null
  initiative_id?: string | null
  estimate?: number | null
  labels: string[]
  updated_at: string
}

interface K2pCycle {
  id: string
  name: string
  goal?: string
  status: string
  start_date?: string | null
  end_date?: string | null
}

interface K2pInitiative {
  id: string
  title: string
  summary?: string
  status: string
  target_date?: string | null
}

interface K2pIntake {
  id: string
  title: string
  description: string
  requester: string
  status: string
  accepted_issue_key?: string | null
}

interface K2pDocument {
  id: string
  title: string
  content: string
  locked: boolean
  pinned: boolean
  revision: number
  updated_at?: string
}

interface K2pAgent {
  id: string
  name: string
  description: string
  model: string
  runner: string
  instructions: string
  enabled: boolean
}

interface K2pAgentRun {
  id: string
  agent_id: string
  agent_name: string
  model: string
  prompt: string
  output: string
  status: string
  created_at?: string
}

interface K2pWorkflow {
  id: string
  name: string
  description: string
  steps: Array<{ id?: string; name?: string }>
}

interface K2pSchedule {
  id: string
  name: string
  cron: string
  agent_id: string
  prompt: string
}

interface K2pCatalogTool {
  name: string
  description: string
  resource: string
  tier: 'read' | 'write' | 'destructive'
  execute: string
  inputSchema: Record<string, unknown>
}

interface K2pStats {
  projects: number
  issues: number
  open_issues: number
  cycles: number
  initiatives: number
  intake_requests: number
  documents: number
  ai_agents: number
  workflows: number
  schedules: number
  catalog_functions: number
}

type BoardTab = 'issues' | 'cycles' | 'docs' | 'agents' | 'catalog'

const COLUMNS = ['backlog', 'todo', 'in_progress', 'review', 'done'] as const

function statusLabel(col: string, t: (k: string) => string): string {
  switch (col) {
    case 'backlog': return t('hubPages.workspaceBoard.statusBacklog')
    case 'todo': return t('hubPages.workspaceBoard.statusTodo')
    case 'in_progress': return t('hubPages.workspaceBoard.statusInProgress')
    case 'review': return t('hubPages.workspaceBoard.statusReview')
    case 'done': return t('hubPages.workspaceBoard.statusDone')
    default: return col
  }
}

function priorityClass(p: string): string {
  if (p === 'urgent') return 'bg-red-500/12 text-red-700 dark:text-red-300'
  if (p === 'high') return 'bg-amber-500/15 text-amber-800 dark:text-amber-300'
  if (p === 'low') return 'bg-[var(--app-selected)] text-[var(--app-secondary)]'
  return 'bg-[var(--app-accent-soft)] text-[var(--app-accent)]'
}

async function k2p<T>(name: string, args: Record<string, unknown> = {}): Promise<T> {
  return invoke<T>('k2p_call', { name, arguments: args })
}

export function WorkspaceBoard({ active = true }: { active?: boolean }) {
  const { t } = useTranslation()
  const [tab, setTab] = useState<BoardTab>('issues')
  const [stats, setStats] = useState<K2pStats | null>(null)
  const [projects, setProjects] = useState<K2pProject[]>([])
  const [projectId, setProjectId] = useState('proj_hive')
  const [issues, setIssues] = useState<K2pIssue[]>([])
  const [cycles, setCycles] = useState<K2pCycle[]>([])
  const [initiatives, setInitiatives] = useState<K2pInitiative[]>([])
  const [intakeList, setIntakeList] = useState<K2pIntake[]>([])
  const [documents, setDocuments] = useState<K2pDocument[]>([])
  const [agents, setAgents] = useState<K2pAgent[]>([])
  const [agentRuns, setAgentRuns] = useState<K2pAgentRun[]>([])
  const [workflows, setWorkflows] = useState<K2pWorkflow[]>([])
  const [schedules, setSchedules] = useState<K2pSchedule[]>([])
  const [models, setModels] = useState<string[]>(['auto'])

  const [view, setView] = useState<'board' | 'table'>('board')
  const [searchQuery, setSearchQuery] = useState('')
  const [selectedIds, setSelectedIds] = useState<string[]>([])
  const [notice, setNotice] = useState<{ kind: 'ok' | 'err'; text: string } | null>(null)
  const [busy, setBusy] = useState(false)

  // New project / issue forms
  const [showNewProj, setShowNewProj] = useState(false)
  const [projName, setProjName] = useState('')
  const [projKey, setProjKey] = useState('')

  const [showNewIssue, setShowNewIssue] = useState(false)
  const [title, setTitle] = useState('')
  const [description, setDescription] = useState('')
  const [priority, setPriority] = useState('medium')
  const [issueType, setIssueType] = useState('task')
  const [assignee, setAssignee] = useState('@claude')
  const [estimate, setEstimate] = useState('3')

  // Selected issue drawer
  const [detailIssue, setDetailIssue] = useState<K2pIssue | null>(null)
  const [commentDraft, setCommentDraft] = useState('')
  const [checklistItemDraft, setChecklistItemDraft] = useState('')
  const [worklogMinutes, setWorklogMinutes] = useState('30')
  const [tskRepoPath, setTskRepoPath] = useState('/srv/workspace/home/hivedock')

  // Cycles & Initiatives forms
  const [cycleName, setCycleName] = useState('')
  const [cycleGoal, setCycleGoal] = useState('')
  const [initTitle, setInitTitle] = useState('')
  const [initSummary, setInitSummary] = useState('')

  // Intake & Documents forms
  const [intakeTitle, setIntakeTitle] = useState('')
  const [intakeBody, setIntakeBody] = useState('')
  const [docTitle, setDocTitle] = useState('')
  const [docContent, setDocContent] = useState('')

  // Agents, Workflows & Schedules forms
  const [agentName, setAgentName] = useState('')
  const [agentModel, setAgentModel] = useState('auto')
  const [agentRunner, setAgentRunner] = useState('claude')
  const [agentInstr, setAgentInstr] = useState('')
  const [agentPrompt, setAgentPrompt] = useState('')
  const [runningAgentId, setRunningAgentId] = useState<string | null>(null)
  const [wfName, setWfName] = useState('')
  const [schedName, setSchedName] = useState('')
  const [schedCron, setSchedCron] = useState('0 9 * * *')

  // 279-Tool Live Catalog state
  const [catalogQuery, setCatalogQuery] = useState('')
  const [catalogTools, setCatalogTools] = useState<K2pCatalogTool[]>([])
  const [catalogTotal, setCatalogTotal] = useState(279)
  const [activeTool, setActiveTool] = useState<K2pCatalogTool | null>(null)
  const [toolArgsJson, setToolArgsJson] = useState('{}')
  const [toolResultJson, setToolResultJson] = useState('')

  const flash = useCallback((kind: 'ok' | 'err', text: string) => {
    setNotice({ kind, text })
    window.setTimeout(() => setNotice((c) => (c?.text === text ? null : c)), 5000)
  }, [])

  const refresh = useCallback(async () => {
    try {
      const [st, projs, iss, cycs, inits, intks, docs, agts, runs, wfs, schs] = await Promise.all([
        invoke<K2pStats>('k2p_stats'),
        k2p<{ items: K2pProject[] }>('list_projects'),
        k2p<{ items: K2pIssue[] }>('list_issues', { project_id: projectId }),
        k2p<{ items: K2pCycle[] }>('list_cycles', { project_id: projectId }),
        k2p<{ items: K2pInitiative[] }>('list_initiatives', { project_id: projectId }),
        k2p<{ items: K2pIntake[] }>('list_intake_requests', { project_id: projectId }),
        k2p<{ items: K2pDocument[] }>('list_documents', { project_id: projectId }),
        k2p<{ items: K2pAgent[] }>('list_ai_agents'),
        k2p<{ items: K2pAgentRun[] }>('list_agent_runs'),
        k2p<{ items: K2pWorkflow[] }>('list_agent_workflows'),
        k2p<{ items: K2pSchedule[] }>('list_agent_schedules'),
      ])
      setStats(st)
      setProjects(projs.items ?? [])
      setIssues(iss.items ?? [])
      setCycles(cycs.items ?? [])
      setInitiatives(inits.items ?? [])
      setIntakeList(intks.items ?? [])
      setDocuments(docs.items ?? [])
      setAgents(agts.items ?? [])
      setAgentRuns(runs.items ?? [])
      setWorkflows(wfs.items ?? [])
      setSchedules(schs.items ?? [])
    } catch (e) {
      flash('err', String(e))
    }
  }, [projectId, flash])

  const loadCatalog = useCallback(async (q: string) => {
    try {
      const res = await invoke<{ total: number; tools: K2pCatalogTool[] }>('k2p_catalog', {
        query: q.trim() || null,
        limit: 279,
      })
      setCatalogTools(res.tools ?? [])
      setCatalogTotal(res.total ?? 0)
    } catch (e) {
      flash('err', String(e))
    }
  }, [flash])

  useEffect(() => {
    if (!active) return
    void refresh()
    void loadCatalog('')
    void k2p<{ models?: string[] }>('list_provider_models')
      .then((r) => {
        if (r.models && r.models.length > 0) setModels(r.models)
      })
      .catch(() => {})
  }, [active, refresh, loadCatalog])

  useEffect(() => {
    let unlisten: (() => void) | undefined
    void listen('workspace-updated', () => void refresh()).then((fn) => { unlisten = fn })
    return () => unlisten?.()
  }, [refresh])

  const visibleIssues = useMemo(() => {
    const q = searchQuery.trim().toLowerCase()
    if (!q) return issues
    return issues.filter(
      (i) =>
        i.title.toLowerCase().includes(q) ||
        i.key.toLowerCase().includes(q) ||
        i.description.toLowerCase().includes(q),
    )
  }, [issues, searchQuery])

  async function mutate(fn: () => Promise<void>, okMsg?: string) {
    setBusy(true)
    try {
      await fn()
      await refresh()
      if (okMsg) flash('ok', okMsg)
    } catch (e) {
      flash('err', String(e))
    } finally {
      setBusy(false)
    }
  }

  async function createProject() {
    if (!projName.trim()) return
    await mutate(async () => {
      const created = await k2p<K2pProject>('create_project', {
        name: projName.trim(),
        key: projKey.trim() || undefined,
      })
      setProjectId(created.id)
      setProjName('')
      setProjKey('')
      setShowNewProj(false)
    })
  }

  async function createIssue() {
    if (!title.trim()) return
    await mutate(async () => {
      await k2p('create_issue', {
        project_id: projectId,
        title: title.trim(),
        description: description.trim(),
        status: 'todo',
        priority,
        issue_type: issueType,
        assignee: assignee.trim() || null,
        estimate: Number(estimate) || null,
      })
      setTitle('')
      setDescription('')
      setShowNewIssue(false)
    })
  }

  async function moveIssue(id: string, status: string) {
    await mutate(async () => {
      await k2p('move_issue', { issue_id: id, status })
    })
  }

  async function bulkAction(kind: 'complete' | 'archive' | 'delete') {
    if (selectedIds.length === 0) return
    await mutate(async () => {
      const tool =
        kind === 'complete'
          ? 'bulk_complete_issues'
          : kind === 'archive'
            ? 'bulk_archive_issues'
            : 'bulk_delete_issues'
      await k2p(tool, { issue_ids: selectedIds })
      setSelectedIds([])
    })
  }

  async function delegateIssueToTsk(iss: K2pIssue) {
    await mutate(async () => {
      const cleanAgent = (iss.assignee || 'claude').replace(/^@/, '')
      await invoke('tsk_task_enqueue', {
        input: {
          title: `${iss.key}: ${iss.title}`,
          task_type: iss.issue_type === 'bug' ? 'fix' : 'feat',
          prompt: iss.description || iss.title,
          agent_kind: ['claude', 'codex', 'gemini', 'opencode'].includes(cleanAgent) ? cleanAgent : 'claude',
          repo_path: tskRepoPath.trim() || '/srv/workspace/home/hivedock',
          tier: 'container',
          policy_id: 'pol-standard',
          auto_commit: true,
          priority: iss.priority,
        },
      })
    }, t('hubPages.workspaceBoard.delegatedToTsk', { key: iss.key }))
  }

  async function runAgentNow(agent: K2pAgent) {
    setRunningAgentId(agent.id)
    try {
      await k2p('run_ai_agent', {
        agent_id: agent.id,
        prompt: agentPrompt.trim() || `Status check & triage summary for project ${projectId}`,
      })
      await refresh()
      flash('ok', t('hubPages.workspaceBoard.agentRunDone', { name: agent.name }))
    } catch (e) {
      flash('err', String(e))
    } finally {
      setRunningAgentId(null)
    }
  }

  async function invokeCatalogTool() {
    if (!activeTool) return
    setBusy(true)
    try {
      const parsed = JSON.parse(toolArgsJson || '{}') as Record<string, unknown>
      const out = await k2p<unknown>(activeTool.name, parsed)
      setToolResultJson(JSON.stringify(out, null, 2))
      await refresh()
    } catch (e) {
      setToolResultJson(`Error: ${String(e)}`)
    } finally {
      setBusy(false)
    }
  }

  const inputCls =
    'rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2.5 py-1.5 text-xs text-[var(--app-text)] focus:border-[var(--app-accent)] focus:outline-none'

  return (
    <div className="flex h-full flex-col bg-[var(--app-canvas)]">
      <header className="fluent-page-header border-b border-[var(--app-stroke)] bg-[var(--app-surface)] px-[var(--app-page-gutter)] py-4">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="min-w-0">
            <h1 className="font-semibold text-[var(--app-text)]">{t('hubPages.workspaceBoard.title')}</h1>
            <p className="mt-0.5 text-xs text-[var(--app-secondary)]">{t('hubPages.workspaceBoard.subtitle')}</p>
          </div>
          <div className="flex flex-wrap items-center gap-2">
            <select
              value={projectId}
              onChange={(e) => setProjectId(e.target.value)}
              className={inputCls}
            >
              {projects.map((p) => (
                <option key={p.id} value={p.id}>{p.key} — {p.name}</option>
              ))}
            </select>
            <button
              type="button"
              onClick={() => setShowNewProj((v) => !v)}
              className="inline-flex items-center gap-1 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2.5 py-1.5 text-xs font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)]"
            >
              <Plus className="h-3.5 w-3.5" />
              {t('hubPages.workspaceBoard.newProject')}
            </button>
            <button
              type="button"
              onClick={() => void refresh()}
              aria-label={t('common.refresh')}
              className="rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] p-1.5 text-[var(--app-secondary)] hover:bg-[var(--app-hover)]"
            >
              <RefreshCw className="h-3.5 w-3.5" />
            </button>
          </div>
        </div>

        {showNewProj && (
          <div className="mt-3 flex flex-wrap items-center gap-2 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] p-2.5">
            <input
              value={projName}
              onChange={(e) => setProjName(e.target.value)}
              placeholder={t('hubPages.workspaceBoard.projectNamePlaceholder')}
              className={`min-w-48 flex-1 ${inputCls}`}
            />
            <input
              value={projKey}
              onChange={(e) => setProjKey(e.target.value.toUpperCase())}
              placeholder="KEY"
              maxLength={8}
              className={`w-24 font-mono ${inputCls}`}
            />
            <button
              type="button"
              disabled={busy || !projName.trim()}
              onClick={() => void createProject()}
              className="rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700 disabled:opacity-50"
            >
              {t('hubPages.workspaceBoard.create')}
            </button>
          </div>
        )}

        <nav role="tablist" className="mt-3 flex flex-wrap items-center gap-1 -mb-4">
          {([
            { id: 'issues', icon: KanbanSquare, label: t('hubPages.workspaceBoard.tabIssues', { count: issues.length }) },
            { id: 'cycles', icon: CalendarRange, label: t('hubPages.workspaceBoard.tabCycles', { count: cycles.length + initiatives.length }) },
            { id: 'docs', icon: FileText, label: t('hubPages.workspaceBoard.tabDocs', { count: intakeList.length + documents.length }) },
            { id: 'agents', icon: Bot, label: t('hubPages.workspaceBoard.tabAgents', { count: agents.length }) },
            { id: 'catalog', icon: Wrench, label: t('hubPages.workspaceBoard.tabCatalog', { count: stats?.catalog_functions ?? 279 }) },
          ] as const).map((item) => (
            <button
              key={item.id}
              type="button"
              role="tab"
              aria-selected={tab === item.id}
              onClick={() => setTab(item.id)}
              className={`inline-flex items-center gap-1.5 border-b-2 px-3 py-2.5 text-xs font-medium transition-colors ${
                tab === item.id
                  ? 'border-[var(--app-accent)] text-[var(--app-accent)]'
                  : 'border-transparent text-[var(--app-secondary)] hover:text-[var(--app-text)]'
              }`}
            >
              <item.icon className="h-3.5 w-3.5" />
              {item.label}
            </button>
          ))}
        </nav>
      </header>

      {notice && (
        <div
          className={`mx-[var(--app-page-gutter)] mt-3 flex items-center justify-between rounded-lg border px-3 py-2 text-xs ${
            notice.kind === 'ok'
              ? 'border-emerald-500/30 bg-emerald-500/10 text-emerald-800 dark:text-emerald-200'
              : 'border-red-500/30 bg-red-500/10 text-red-800 dark:text-red-200'
          }`}
        >
          <span>{notice.text}</span>
          <button type="button" onClick={() => setNotice(null)}><X className="h-3.5 w-3.5" /></button>
        </div>
      )}

      <div className="flex-1 overflow-auto px-[var(--app-page-gutter)] py-5">
        {tab === 'issues' && (
          <div className="space-y-4">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex flex-wrap items-center gap-2">
                <div className="relative">
                  <Search className="pointer-events-none absolute left-2.5 top-2 h-3.5 w-3.5 text-[var(--app-secondary)]" />
                  <input
                    value={searchQuery}
                    onChange={(e) => setSearchQuery(e.target.value)}
                    placeholder={t('hubPages.workspaceBoard.searchPlaceholder')}
                    className={`pl-8 ${inputCls}`}
                  />
                </div>
                {selectedIds.length > 0 && (
                  <div className="flex items-center gap-1.5 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2 py-1 text-xs">
                    <span className="text-[var(--app-secondary)]">{selectedIds.length}</span>
                    <button type="button" onClick={() => void bulkAction('complete')} className="rounded bg-emerald-600 px-2 py-0.5 text-[11px] text-white">
                      {t('hubPages.workspaceBoard.bulkComplete')}
                    </button>
                    <button type="button" onClick={() => void bulkAction('archive')} className="rounded border border-[var(--app-stroke)] px-2 py-0.5 text-[11px] text-[var(--app-text)]">
                      {t('hubPages.workspaceBoard.bulkArchive')}
                    </button>
                    <button type="button" onClick={() => void bulkAction('delete')} className="rounded bg-red-600 px-2 py-0.5 text-[11px] text-white">
                      {t('hubPages.workspaceBoard.bulkDelete')}
                    </button>
                  </div>
                )}
              </div>
              <div className="flex items-center gap-2">
                <div className="flex overflow-hidden rounded-md border border-[var(--app-control-stroke)]">
                  <button
                    type="button"
                    onClick={() => setView('board')}
                    aria-pressed={view === 'board'}
                    className={`px-2.5 py-1.5 text-xs ${view === 'board' ? 'bg-blue-600 text-white' : 'bg-[var(--app-surface)] text-[var(--app-secondary)]'}`}
                  >
                    <KanbanSquare className="h-3.5 w-3.5" />
                  </button>
                  <button
                    type="button"
                    onClick={() => setView('table')}
                    aria-pressed={view === 'table'}
                    className={`px-2.5 py-1.5 text-xs ${view === 'table' ? 'bg-blue-600 text-white' : 'bg-[var(--app-surface)] text-[var(--app-secondary)]'}`}
                  >
                    <List className="h-3.5 w-3.5" />
                  </button>
                </div>
                <button
                  type="button"
                  onClick={() => setShowNewIssue((v) => !v)}
                  className="inline-flex items-center gap-1 rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700"
                >
                  <Plus className="h-3.5 w-3.5" />
                  {t('hubPages.workspaceBoard.newIssue')}
                </button>
              </div>
            </div>

            {showNewIssue && (
              <div className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
                <div className="grid gap-2 sm:grid-cols-5">
                  <input
                    value={title}
                    onChange={(e) => setTitle(e.target.value)}
                    placeholder={t('hubPages.workspaceBoard.issueTitle')}
                    className={`sm:col-span-2 ${inputCls}`}
                  />
                  <select value={issueType} onChange={(e) => setIssueType(e.target.value)} className={inputCls}>
                    <option value="task">task</option>
                    <option value="feature">feature</option>
                    <option value="bug">bug</option>
                  </select>
                  <select value={priority} onChange={(e) => setPriority(e.target.value)} className={inputCls}>
                    <option value="urgent">urgent</option>
                    <option value="high">high</option>
                    <option value="medium">medium</option>
                    <option value="low">low</option>
                  </select>
                  <input
                    value={assignee}
                    onChange={(e) => setAssignee(e.target.value)}
                    placeholder="@claude"
                    className={inputCls}
                  />
                  <textarea
                    rows={2}
                    value={description}
                    onChange={(e) => setDescription(e.target.value)}
                    placeholder={t('hubPages.workspaceBoard.descriptionPlaceholder')}
                    className={`sm:col-span-3 ${inputCls}`}
                  />
                  <input
                    type="number"
                    value={estimate}
                    onChange={(e) => setEstimate(e.target.value)}
                    placeholder="Points"
                    className={inputCls}
                  />
                  <button
                    type="button"
                    disabled={busy || !title.trim()}
                    onClick={() => void createIssue()}
                    className="rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700 disabled:opacity-50"
                  >
                    {t('hubPages.workspaceBoard.create')}
                  </button>
                </div>
              </div>
            )}

            {view === 'board' ? (
              <div className="grid min-w-[920px] grid-cols-5 gap-3">
                {COLUMNS.map((col) => {
                  const items = visibleIssues.filter((i) => i.status === col)
                  return (
                    <div key={col} className="flex flex-col rounded-xl border border-[var(--app-stroke)] bg-[var(--app-layer)] p-2.5">
                      <div className="mb-2 flex items-center justify-between px-1">
                        <span className="text-[11px] font-semibold uppercase tracking-wide text-[var(--app-secondary)]">
                          {statusLabel(col, t)}
                        </span>
                        <span className="rounded-full bg-[var(--app-selected)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--app-secondary)]">
                          {items.length}
                        </span>
                      </div>
                      <div className="space-y-2">
                        {items.map((iss) => (
                          <div key={iss.id} className="rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] p-2.5">
                            <div className="flex items-center justify-between gap-1">
                              <label className="inline-flex items-center gap-1.5">
                                <input
                                  type="checkbox"
                                  checked={selectedIds.includes(iss.id)}
                                  onChange={(e) =>
                                    setSelectedIds((prev) =>
                                      e.target.checked ? [...prev, iss.id] : prev.filter((x) => x !== iss.id),
                                    )
                                  }
                                />
                                <span className="font-mono text-[10px] text-[var(--app-secondary)]">{iss.key}</span>
                              </label>
                              <span className={`rounded px-1.5 py-0.5 text-[9px] font-medium uppercase ${priorityClass(iss.priority)}`}>
                                {iss.priority}
                              </span>
                            </div>
                            <button
                              type="button"
                              onClick={() => setDetailIssue(iss)}
                              className="mt-1 block text-left text-xs font-medium text-[var(--app-text)] hover:text-[var(--app-accent)]"
                            >
                              {iss.title}
                            </button>
                            <div className="mt-2 flex items-center justify-between gap-1">
                              <span className="text-[10px] text-[var(--app-secondary)]">
                                {iss.assignee || t('hubPages.workspaceBoard.unassigned')}
                              </span>
                              <select
                                value={iss.status}
                                onChange={(e) => void moveIssue(iss.id, e.target.value)}
                                className="rounded border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-1 py-0.5 text-[10px] text-[var(--app-text)]"
                              >
                                {COLUMNS.map((c) => (
                                  <option key={c} value={c}>{statusLabel(c, t)}</option>
                                ))}
                              </select>
                            </div>
                          </div>
                        ))}
                      </div>
                    </div>
                  )
                })}
              </div>
            ) : (
              <div className="overflow-hidden rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)]">
                <table className="w-full text-left text-xs">
                  <thead className="border-b border-[var(--app-stroke)] bg-[var(--app-layer)] text-[11px] uppercase text-[var(--app-secondary)]">
                    <tr>
                      <th className="px-3 py-2.5"></th>
                      <th className="px-4 py-2.5">{t('hubPages.workspaceBoard.colKey')}</th>
                      <th className="px-4 py-2.5">{t('hubPages.workspaceBoard.colTitle')}</th>
                      <th className="px-4 py-2.5">{t('hubPages.workspaceBoard.colStatus')}</th>
                      <th className="px-4 py-2.5">{t('hubPages.workspaceBoard.colPriority')}</th>
                      <th className="px-4 py-2.5">{t('hubPages.workspaceBoard.colAssignee')}</th>
                      <th className="px-4 py-2.5">TSK</th>
                    </tr>
                  </thead>
                  <tbody className="divide-y divide-[var(--app-stroke)]">
                    {visibleIssues.map((iss) => (
                      <tr key={iss.id}>
                        <td className="px-3 py-2.5">
                          <input
                            type="checkbox"
                            checked={selectedIds.includes(iss.id)}
                            onChange={(e) =>
                              setSelectedIds((prev) =>
                                e.target.checked ? [...prev, iss.id] : prev.filter((x) => x !== iss.id),
                              )
                            }
                          />
                        </td>
                        <td className="px-4 py-2.5 font-mono text-[var(--app-secondary)]">{iss.key}</td>
                        <td className="px-4 py-2.5">
                          <button type="button" onClick={() => setDetailIssue(iss)} className="font-medium text-[var(--app-text)] hover:text-[var(--app-accent)]">
                            {iss.title}
                          </button>
                        </td>
                        <td className="px-4 py-2.5">
                          <select
                            value={iss.status}
                            onChange={(e) => void moveIssue(iss.id, e.target.value)}
                            className="rounded border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-1.5 py-0.5 text-xs text-[var(--app-text)]"
                          >
                            {COLUMNS.map((c) => <option key={c} value={c}>{statusLabel(c, t)}</option>)}
                          </select>
                        </td>
                        <td className="px-4 py-2.5">
                          <span className={`rounded px-1.5 py-0.5 text-[10px] ${priorityClass(iss.priority)}`}>{iss.priority}</span>
                        </td>
                        <td className="px-4 py-2.5 text-[var(--app-secondary)]">{iss.assignee || '—'}</td>
                        <td className="px-4 py-2.5">
                          <button
                            type="button"
                            onClick={() => void delegateIssueToTsk(iss)}
                            className="inline-flex items-center gap-1 rounded bg-[var(--app-accent-soft)] px-2 py-0.5 text-[11px] font-medium text-[var(--app-accent)] hover:opacity-80"
                          >
                            <Rocket className="h-3 w-3" /> TSK
                          </button>
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}

            {detailIssue && (
              <section className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
                <div className="flex flex-wrap items-start justify-between gap-2 border-b border-[var(--app-stroke)] pb-3">
                  <div>
                    <span className="font-mono text-xs text-[var(--app-secondary)]">{detailIssue.key}</span>
                    <h3 className="text-sm font-semibold text-[var(--app-text)]">{detailIssue.title}</h3>
                    <p className="mt-1 whitespace-pre-wrap text-xs text-[var(--app-secondary)]">{detailIssue.description}</p>
                  </div>
                  <div className="flex items-center gap-2">
                    <input
                      value={tskRepoPath}
                      onChange={(e) => setTskRepoPath(e.target.value)}
                      className={`w-56 font-mono ${inputCls}`}
                      placeholder="/srv/workspace/home/hivedock"
                    />
                    <button
                      type="button"
                      onClick={() => void delegateIssueToTsk(detailIssue)}
                      className="inline-flex items-center gap-1 rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700"
                    >
                      <Rocket className="h-3.5 w-3.5" />
                      {t('hubPages.workspaceBoard.delegateTskBtn')}
                    </button>
                    <button type="button" onClick={() => setDetailIssue(null)} className="text-[var(--app-secondary)]">
                      <X className="h-4 w-4" />
                    </button>
                  </div>
                </div>
                <div className="mt-3 grid gap-3 sm:grid-cols-3">
                  <div className="flex gap-1.5">
                    <input
                      value={commentDraft}
                      onChange={(e) => setCommentDraft(e.target.value)}
                      placeholder={t('hubPages.workspaceBoard.commentPlaceholder')}
                      className={`flex-1 ${inputCls}`}
                    />
                    <button
                      type="button"
                      onClick={() =>
                        void mutate(async () => {
                          if (!commentDraft.trim()) return
                          await k2p('add_comment', { issue_id: detailIssue.id, body: commentDraft.trim() })
                          setCommentDraft('')
                        }, t('hubPages.workspaceBoard.savedNotice'))
                      }
                      className="rounded-lg border border-[var(--app-stroke)] px-2.5 py-1 text-xs text-[var(--app-text)] hover:bg-[var(--app-hover)]"
                    >
                      {t('hubPages.workspaceBoard.addBtn')}
                    </button>
                  </div>
                  <div className="flex gap-1.5">
                    <input
                      value={checklistItemDraft}
                      onChange={(e) => setChecklistItemDraft(e.target.value)}
                      placeholder={t('hubPages.workspaceBoard.checklistPlaceholder')}
                      className={`flex-1 ${inputCls}`}
                    />
                    <button
                      type="button"
                      onClick={() =>
                        void mutate(async () => {
                          if (!checklistItemDraft.trim()) return
                          const chk = await k2p<{ id: string }>('create_checklist', { issue_id: detailIssue.id, title: 'Checklist' })
                          await k2p('create_checklist_item', { checklist_id: chk.id, title: checklistItemDraft.trim() })
                          setChecklistItemDraft('')
                        }, t('hubPages.workspaceBoard.savedNotice'))
                      }
                      className="inline-flex items-center gap-1 rounded-lg border border-[var(--app-stroke)] px-2.5 py-1 text-xs text-[var(--app-text)] hover:bg-[var(--app-hover)]"
                    >
                      <CheckSquare className="h-3 w-3" /> {t('hubPages.workspaceBoard.addBtn')}
                    </button>
                  </div>
                  <div className="flex gap-1.5">
                    <input
                      type="number"
                      value={worklogMinutes}
                      onChange={(e) => setWorklogMinutes(e.target.value)}
                      className={`w-24 ${inputCls}`}
                    />
                    <button
                      type="button"
                      onClick={() =>
                        void mutate(async () => {
                          await k2p('create_worklog', { issue_id: detailIssue.id, minutes: Number(worklogMinutes) || 30 })
                        }, t('hubPages.workspaceBoard.savedNotice'))
                      }
                      className="rounded-lg border border-[var(--app-stroke)] px-2.5 py-1 text-xs text-[var(--app-text)] hover:bg-[var(--app-hover)]"
                    >
                      {t('hubPages.workspaceBoard.logWorkBtn')}
                    </button>
                  </div>
                </div>
              </section>
            )}
          </div>
        )}

        {tab === 'cycles' && (
          <div className="grid gap-5 lg:grid-cols-2">
            <section className="space-y-3 rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
              <h2 className="text-sm font-semibold text-[var(--app-text)]">{t('hubPages.workspaceBoard.cyclesHeading')}</h2>
              <div className="flex gap-2">
                <input
                  value={cycleName}
                  onChange={(e) => setCycleName(e.target.value)}
                  placeholder={t('hubPages.workspaceBoard.cycleNamePlaceholder')}
                  className={`flex-1 ${inputCls}`}
                />
                <input
                  value={cycleGoal}
                  onChange={(e) => setCycleGoal(e.target.value)}
                  placeholder={t('hubPages.workspaceBoard.cycleGoalPlaceholder')}
                  className={`flex-1 ${inputCls}`}
                />
                <button
                  type="button"
                  disabled={!cycleName.trim()}
                  onClick={() =>
                    void mutate(async () => {
                      await k2p('create_cycle', { project_id: projectId, name: cycleName.trim(), goal: cycleGoal.trim() })
                      setCycleName('')
                      setCycleGoal('')
                    })
                  }
                  className="rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700 disabled:opacity-50"
                >
                  {t('hubPages.workspaceBoard.create')}
                </button>
              </div>
              <div className="space-y-2">
                {cycles.map((c) => (
                  <div key={c.id} className="flex items-center justify-between rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] p-3 text-xs">
                    <div>
                      <span className="font-semibold text-[var(--app-text)]">{c.name}</span>
                      <span className="ml-2 rounded bg-[var(--app-selected)] px-1.5 py-0.5 text-[10px] uppercase text-[var(--app-secondary)]">{c.status}</span>
                      {c.goal && <p className="mt-0.5 text-[var(--app-secondary)]">{c.goal}</p>}
                    </div>
                    <div className="flex gap-1.5">
                      {c.status !== 'completed' && (
                        <button
                          type="button"
                          onClick={() => void mutate(async () => { await k2p('finish_cycle', { cycle_id: c.id }) })}
                          className="rounded border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2 py-1 text-[11px] text-[var(--app-text)]"
                        >
                          {t('hubPages.workspaceBoard.finishCycleBtn')}
                        </button>
                      )}
                      <button
                        type="button"
                        onClick={() => void mutate(async () => { await k2p('delete_cycle', { cycle_id: c.id }) })}
                        className="text-[var(--app-secondary)] hover:text-red-600"
                      >
                        <Trash2 className="h-3.5 w-3.5" />
                      </button>
                    </div>
                  </div>
                ))}
              </div>
            </section>

            <section className="space-y-3 rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
              <h2 className="text-sm font-semibold text-[var(--app-text)]">{t('hubPages.workspaceBoard.initiativesHeading')}</h2>
              <div className="flex gap-2">
                <input
                  value={initTitle}
                  onChange={(e) => setInitTitle(e.target.value)}
                  placeholder={t('hubPages.workspaceBoard.initiativeTitlePlaceholder')}
                  className={`flex-1 ${inputCls}`}
                />
                <input
                  value={initSummary}
                  onChange={(e) => setInitSummary(e.target.value)}
                  placeholder={t('hubPages.workspaceBoard.descriptionPlaceholder')}
                  className={`flex-1 ${inputCls}`}
                />
                <button
                  type="button"
                  disabled={!initTitle.trim()}
                  onClick={() =>
                    void mutate(async () => {
                      await k2p('create_initiative', { project_id: projectId, title: initTitle.trim(), summary: initSummary.trim() })
                      setInitTitle('')
                      setInitSummary('')
                    })
                  }
                  className="rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700 disabled:opacity-50"
                >
                  {t('hubPages.workspaceBoard.create')}
                </button>
              </div>
              <div className="space-y-2">
                {initiatives.map((ini) => (
                  <div key={ini.id} className="flex items-center justify-between rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] p-3 text-xs">
                    <div>
                      <span className="font-semibold text-[var(--app-text)]">{ini.title}</span>
                      <span className="ml-2 rounded bg-emerald-500/15 px-1.5 py-0.5 text-[10px] text-emerald-700 dark:text-emerald-300">{ini.status}</span>
                      {ini.summary && <p className="mt-0.5 text-[var(--app-secondary)]">{ini.summary}</p>}
                    </div>
                    <button
                      type="button"
                      onClick={() => void mutate(async () => { await k2p('delete_initiative', { initiative_id: ini.id }) })}
                      className="text-[var(--app-secondary)] hover:text-red-600"
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </button>
                  </div>
                ))}
              </div>
            </section>
          </div>
        )}

        {tab === 'docs' && (
          <div className="grid gap-5 lg:grid-cols-2">
            <section className="space-y-3 rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
              <h2 className="flex items-center gap-1.5 text-sm font-semibold text-[var(--app-text)]">
                <Inbox className="h-4 w-4 text-[var(--app-accent)]" />
                {t('hubPages.workspaceBoard.intakeHeading')}
              </h2>
              <div className="grid gap-2">
                <input
                  value={intakeTitle}
                  onChange={(e) => setIntakeTitle(e.target.value)}
                  placeholder={t('hubPages.workspaceBoard.intakeTitlePlaceholder')}
                  className={inputCls}
                />
                <div className="flex gap-2">
                  <input
                    value={intakeBody}
                    onChange={(e) => setIntakeBody(e.target.value)}
                    placeholder={t('hubPages.workspaceBoard.descriptionPlaceholder')}
                    className={`flex-1 ${inputCls}`}
                  />
                  <button
                    type="button"
                    disabled={!intakeTitle.trim()}
                    onClick={() =>
                      void mutate(async () => {
                        await k2p('file_intake_request', { project_id: projectId, title: intakeTitle.trim(), description: intakeBody.trim() })
                        setIntakeTitle('')
                        setIntakeBody('')
                      })
                    }
                    className="rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700 disabled:opacity-50"
                  >
                    {t('hubPages.workspaceBoard.fileIntakeBtn')}
                  </button>
                </div>
              </div>
              <div className="space-y-2">
                {intakeList.map((req) => (
                  <div key={req.id} className="rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] p-3 text-xs">
                    <div className="flex items-center justify-between gap-2">
                      <span className="font-semibold text-[var(--app-text)]">{req.title}</span>
                      <span className="rounded bg-[var(--app-selected)] px-1.5 py-0.5 text-[10px] uppercase text-[var(--app-secondary)]">
                        {req.status}{req.accepted_issue_key ? ` → ${req.accepted_issue_key}` : ''}
                      </span>
                    </div>
                    {req.description && <p className="mt-1 text-[var(--app-secondary)]">{req.description}</p>}
                    {req.status === 'pending' && (
                      <div className="mt-2 flex gap-1.5">
                        <button
                          type="button"
                          onClick={() => void mutate(async () => { await k2p('accept_intake_request', { request_id: req.id }) })}
                          className="rounded bg-emerald-600 px-2.5 py-1 text-[11px] font-medium text-white"
                        >
                          {t('hubPages.workspaceBoard.acceptIntakeBtn')}
                        </button>
                        <button
                          type="button"
                          onClick={() => void mutate(async () => { await k2p('snooze_intake_request', { request_id: req.id }) })}
                          className="rounded border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2.5 py-1 text-[11px] text-[var(--app-text)]"
                        >
                          {t('hubPages.workspaceBoard.snoozeBtn')}
                        </button>
                        <button
                          type="button"
                          onClick={() => void mutate(async () => { await k2p('decline_intake_request', { request_id: req.id }) })}
                          className="rounded border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2.5 py-1 text-[11px] text-red-600"
                        >
                          {t('hubPages.workspaceBoard.declineBtn')}
                        </button>
                      </div>
                    )}
                  </div>
                ))}
              </div>
            </section>

            <section className="space-y-3 rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
              <h2 className="flex items-center gap-1.5 text-sm font-semibold text-[var(--app-text)]">
                <FileText className="h-4 w-4 text-[var(--app-accent)]" />
                {t('hubPages.workspaceBoard.documentsHeading')}
              </h2>
              <div className="grid gap-2">
                <input
                  value={docTitle}
                  onChange={(e) => setDocTitle(e.target.value)}
                  placeholder={t('hubPages.workspaceBoard.docTitlePlaceholder')}
                  className={inputCls}
                />
                <textarea
                  rows={3}
                  value={docContent}
                  onChange={(e) => setDocContent(e.target.value)}
                  placeholder={t('hubPages.workspaceBoard.docBodyPlaceholder')}
                  className={inputCls}
                />
                <div className="flex justify-end">
                  <button
                    type="button"
                    disabled={!docTitle.trim()}
                    onClick={() =>
                      void mutate(async () => {
                        await k2p('create_document', { project_id: projectId, title: docTitle.trim(), content: docContent })
                        setDocTitle('')
                        setDocContent('')
                      })
                    }
                    className="rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700 disabled:opacity-50"
                  >
                    {t('hubPages.workspaceBoard.create')}
                  </button>
                </div>
              </div>
              <div className="space-y-2">
                {documents.map((doc) => (
                  <div key={doc.id} className="rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] p-3 text-xs">
                    <div className="flex items-center justify-between gap-2">
                      <div>
                        <span className="font-semibold text-[var(--app-text)]">{doc.title}</span>
                        <span className="ml-2 font-mono text-[10px] text-[var(--app-secondary)]">rev {doc.revision}</span>
                        {doc.locked && <span className="ml-1.5 rounded bg-amber-500/15 px-1.5 py-0.5 text-[10px] text-amber-800 dark:text-amber-300">locked</span>}
                      </div>
                      <div className="flex items-center gap-1.5">
                        <button
                          type="button"
                          onClick={() => void mutate(async () => { await k2p(doc.locked ? 'unlock_document' : 'lock_document', { document_id: doc.id }) })}
                          className="rounded border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2 py-0.5 text-[10px] text-[var(--app-text)]"
                        >
                          {doc.locked ? 'Unlock' : 'Lock'}
                        </button>
                        <button
                          type="button"
                          onClick={() => void mutate(async () => { await k2p('delete_document', { document_id: doc.id }) })}
                          className="text-[var(--app-secondary)] hover:text-red-600"
                        >
                          <Trash2 className="h-3.5 w-3.5" />
                        </button>
                      </div>
                    </div>
                    {doc.content && <p className="mt-1 line-clamp-2 whitespace-pre-wrap text-[var(--app-secondary)]">{doc.content}</p>}
                  </div>
                ))}
              </div>
            </section>
          </div>
        )}

        {tab === 'agents' && (
          <div className="space-y-5">
            <section className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
              <h2 className="mb-3 flex items-center gap-1.5 text-sm font-semibold text-[var(--app-text)]">
                <Sparkles className="h-4 w-4 text-[var(--app-accent)]" />
                {t('hubPages.workspaceBoard.agentsHeading')}
              </h2>
              <div className="grid gap-2 sm:grid-cols-4">
                <input
                  value={agentName}
                  onChange={(e) => setAgentName(e.target.value)}
                  placeholder={t('hubPages.workspaceBoard.agentNamePlaceholder')}
                  className={inputCls}
                />
                <select value={agentModel} onChange={(e) => setAgentModel(e.target.value)} className={inputCls}>
                  {models.map((m) => <option key={m} value={m}>{m}</option>)}
                </select>
                <select value={agentRunner} onChange={(e) => setAgentRunner(e.target.value)} className={inputCls}>
                  <option value="claude">Claude Code</option>
                  <option value="codex">Codex CLI</option>
                  <option value="gemini">Gemini CLI</option>
                  <option value="opencode">OpenCode</option>
                </select>
                <button
                  type="button"
                  disabled={!agentName.trim()}
                  onClick={() =>
                    void mutate(async () => {
                      await k2p('create_ai_agent', {
                        name: agentName.trim(),
                        model: agentModel,
                        runner: agentRunner,
                        instructions: agentInstr.trim() || 'Execute tasks cleanly and verify.',
                      })
                      setAgentName('')
                      setAgentInstr('')
                    })
                  }
                  className="rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700 disabled:opacity-50"
                >
                  {t('hubPages.workspaceBoard.createAgentBtn')}
                </button>
                <input
                  value={agentInstr}
                  onChange={(e) => setAgentInstr(e.target.value)}
                  placeholder={t('hubPages.workspaceBoard.agentInstrPlaceholder')}
                  className={`sm:col-span-2 ${inputCls}`}
                />
                <input
                  value={agentPrompt}
                  onChange={(e) => setAgentPrompt(e.target.value)}
                  placeholder={t('hubPages.workspaceBoard.agentPromptPlaceholder')}
                  className={`sm:col-span-2 ${inputCls}`}
                />
              </div>

              <div className="mt-4 grid gap-3 sm:grid-cols-2">
                {agents.map((ag) => (
                  <div key={ag.id} className="rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] p-3 text-xs">
                    <div className="flex items-center justify-between gap-2">
                      <div>
                        <span className="font-semibold text-[var(--app-text)]">{ag.name}</span>
                        <span className="ml-2 rounded bg-[var(--app-accent-soft)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--app-accent)]">
                          {ag.model} · {ag.runner}
                        </span>
                      </div>
                      <div className="flex items-center gap-1.5">
                        <button
                          type="button"
                          disabled={runningAgentId === ag.id}
                          onClick={() => void runAgentNow(ag)}
                          className="inline-flex items-center gap-1 rounded-lg bg-blue-600 px-2.5 py-1 text-[11px] font-medium text-white hover:bg-blue-700 disabled:opacity-50"
                        >
                          {runningAgentId === ag.id ? <Loader2 className="h-3 w-3 animate-spin" /> : <Play className="h-3 w-3" />}
                          {t('hubPages.workspaceBoard.runAgentBtn')}
                        </button>
                      </div>
                    </div>
                    <p className="mt-1 text-[var(--app-secondary)]">{ag.instructions || ag.description}</p>
                  </div>
                ))}
              </div>
            </section>

            <div className="grid gap-5 lg:grid-cols-2">
              <section className="space-y-3 rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
                <h3 className="text-sm font-semibold text-[var(--app-text)]">{t('hubPages.workspaceBoard.workflowsHeading')}</h3>
                <div className="flex gap-2">
                  <input
                    value={wfName}
                    onChange={(e) => setWfName(e.target.value)}
                    placeholder={t('hubPages.workspaceBoard.workflowNamePlaceholder')}
                    className={`flex-1 ${inputCls}`}
                  />
                  <button
                    type="button"
                    disabled={!wfName.trim()}
                    onClick={() =>
                      void mutate(async () => {
                        await k2p('create_agent_workflow', { name: wfName.trim() })
                        setWfName('')
                      })
                    }
                    className="rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white"
                  >
                    {t('hubPages.workspaceBoard.create')}
                  </button>
                </div>
                {workflows.map((wf) => (
                  <div key={wf.id} className="flex items-center justify-between rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] p-2.5 text-xs">
                    <span className="font-medium text-[var(--app-text)]">{wf.name}</span>
                    <button
                      type="button"
                      onClick={() => void mutate(async () => { await k2p('run_agent_workflow', { workflow_id: wf.id }) }, t('hubPages.workspaceBoard.savedNotice'))}
                      className="inline-flex items-center gap-1 rounded bg-blue-600 px-2.5 py-1 text-[11px] text-white"
                    >
                      <Play className="h-3 w-3" /> Start
                    </button>
                  </div>
                ))}
              </section>

              <section className="space-y-3 rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
                <h3 className="text-sm font-semibold text-[var(--app-text)]">{t('hubPages.workspaceBoard.schedulesHeading')}</h3>
                <div className="flex gap-2">
                  <input
                    value={schedName}
                    onChange={(e) => setSchedName(e.target.value)}
                    placeholder={t('hubPages.workspaceBoard.scheduleNamePlaceholder')}
                    className={`flex-1 ${inputCls}`}
                  />
                  <input
                    value={schedCron}
                    onChange={(e) => setSchedCron(e.target.value)}
                    className={`w-28 font-mono ${inputCls}`}
                  />
                  <button
                    type="button"
                    disabled={!schedName.trim()}
                    onClick={() =>
                      void mutate(async () => {
                        await k2p('create_agent_schedule', { name: schedName.trim(), cron: schedCron.trim() })
                        setSchedName('')
                      })
                    }
                    className="rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white"
                  >
                    {t('hubPages.workspaceBoard.create')}
                  </button>
                </div>
                {schedules.map((sc) => (
                  <div key={sc.id} className="flex items-center justify-between rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] p-2.5 text-xs">
                    <div>
                      <span className="font-medium text-[var(--app-text)]">{sc.name}</span>
                      <span className="ml-2 font-mono text-[10px] text-[var(--app-secondary)]">{sc.cron}</span>
                    </div>
                    <button
                      type="button"
                      onClick={() => void mutate(async () => { await k2p('run_agent_schedule', { schedule_id: sc.id }) }, t('hubPages.workspaceBoard.savedNotice'))}
                      className="rounded border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2 py-0.5 text-[11px] text-[var(--app-text)]"
                    >
                      Trigger
                    </button>
                  </div>
                ))}
              </section>
            </div>

            {agentRuns.length > 0 && (
              <section className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
                <h3 className="mb-2.5 text-sm font-semibold text-[var(--app-text)]">{t('hubPages.workspaceBoard.recentAgentRuns')}</h3>
                <div className="space-y-2">
                  {agentRuns.slice(0, 8).map((r) => (
                    <details key={r.id} className="rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] p-2.5 text-xs">
                      <summary className="cursor-pointer font-medium text-[var(--app-text)]">
                        {r.agent_name} · <span className="font-mono text-[10px] text-[var(--app-accent)]">{r.model}</span> · {r.status}
                      </summary>
                      <pre className="mt-2 max-h-48 overflow-auto whitespace-pre-wrap rounded border border-[var(--app-stroke)] bg-[var(--app-surface)] p-2 font-mono text-[11px] text-[var(--app-text)]">
                        {r.output}
                      </pre>
                    </details>
                  ))}
                </div>
              </section>
            )}
          </div>
        )}

        {tab === 'catalog' && (
          <div className="grid gap-4 lg:grid-cols-3">
            <section className="space-y-3 rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4 lg:col-span-2">
              <div className="flex items-center justify-between gap-2">
                <h2 className="text-sm font-semibold text-[var(--app-text)]">
                  {t('hubPages.workspaceBoard.catalogHeading', { count: catalogTotal })}
                </h2>
                <div className="flex gap-1.5">
                  <input
                    value={catalogQuery}
                    onChange={(e) => {
                      setCatalogQuery(e.target.value)
                      void loadCatalog(e.target.value)
                    }}
                    placeholder={t('hubPages.workspaceBoard.catalogSearchPlaceholder')}
                    className={`w-64 ${inputCls}`}
                  />
                </div>
              </div>
              <div className="max-h-[540px] space-y-1.5 overflow-y-auto pr-1">
                {catalogTools.map((tool) => (
                  <button
                    key={tool.name}
                    type="button"
                    onClick={() => {
                      setActiveTool(tool)
                      setToolArgsJson('{}')
                      setToolResultJson('')
                    }}
                    className={`flex w-full items-center justify-between rounded-lg border px-3 py-2 text-left text-xs transition ${
                      activeTool?.name === tool.name
                        ? 'border-[var(--app-accent)] bg-[var(--app-accent-soft)]'
                        : 'border-[var(--app-stroke)] bg-[var(--app-layer)] hover:bg-[var(--app-hover)]'
                    }`}
                  >
                    <div className="min-w-0">
                      <span className="font-mono font-semibold text-[var(--app-text)]">{tool.name}</span>
                      <p className="truncate text-[11px] text-[var(--app-secondary)]">{tool.description}</p>
                    </div>
                    <span
                      className={`ml-2 shrink-0 rounded px-1.5 py-0.5 font-mono text-[10px] uppercase ${
                        tool.tier === 'destructive'
                          ? 'bg-red-500/15 text-red-700 dark:text-red-300'
                          : tool.tier === 'write'
                            ? 'bg-amber-500/15 text-amber-800 dark:text-amber-300'
                            : 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
                      }`}
                    >
                      {tool.tier}
                    </span>
                  </button>
                ))}
              </div>
            </section>

            <section className="space-y-3 rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
              <h3 className="text-sm font-semibold text-[var(--app-text)]">
                {activeTool ? activeTool.name : t('hubPages.workspaceBoard.catalogSelectHint')}
              </h3>
              {activeTool && (
                <>
                  <p className="text-xs text-[var(--app-secondary)]">{activeTool.description}</p>
                  <label className="block text-[11px] font-medium text-[var(--app-secondary)]">
                    Arguments (JSON)
                    <textarea
                      rows={5}
                      value={toolArgsJson}
                      onChange={(e) => setToolArgsJson(e.target.value)}
                      className={`mt-1 w-full font-mono ${inputCls}`}
                    />
                  </label>
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => void invokeCatalogTool()}
                    className="inline-flex w-full items-center justify-center gap-1.5 rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700 disabled:opacity-50"
                  >
                    <Play className="h-3.5 w-3.5" />
                    {t('hubPages.workspaceBoard.invokeToolBtn')}
                  </button>
                  {toolResultJson && (
                    <pre className="max-h-72 overflow-auto whitespace-pre-wrap rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] p-2.5 font-mono text-[11px] text-[var(--app-text)]">
                      {toolResultJson}
                    </pre>
                  )}
                </>
              )}
            </section>
          </div>
        )}
      </div>
    </div>
  )
}
