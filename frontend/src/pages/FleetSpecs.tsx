import { useCallback, useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import {
  AlertCircle,
  CheckCircle2,
  FolderOpen,
  GitBranch,
  Layers,
  Loader2,
  Play,
  Plus,
  Terminal,
  Trash2,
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

interface FleetTask {
  id: string
  title: string
  description: string
  agent_kind: string
  workspace_path: string
  sandbox_mode: string
  branch_name?: string | null
  command: string
  status: string
  priority: string
  spec_id?: string | null
  exit_code?: number | null
  output_tail: string
  created_at: string
  updated_at: string
}

function statusClass(status: string): string {
  switch (status) {
    case 'passed':
    case 'succeeded':
    case 'done':
      return 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
    case 'failed':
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
  const [tab, setTab] = useState<'specs' | 'tasks'>('specs')
  const [specs, setSpecs] = useState<FleetSpec[]>([])
  const [runs, setRuns] = useState<VerificationRun[]>([])
  const [tasks, setTasks] = useState<FleetTask[]>([])
  const [verifyingId, setVerifyingId] = useState<string | null>(null)
  const [runningTaskId, setRunningTaskId] = useState<string | null>(null)
  const [notice, setNotice] = useState<{ kind: 'ok' | 'err'; text: string } | null>(null)

  const [title, setTitle] = useState('')
  const [scope, setScope] = useState('')
  const [workspacePath, setWorkspacePath] = useState('')
  const [verificationCmd, setVerificationCmd] = useState('')
  const [agentKind, setAgentKind] = useState('claude')
  const [branchHint, setBranchHint] = useState('')
  const [criteriaText, setCriteriaText] = useState('')

  // Task form state
  const [taskTitle, setTaskTitle] = useState('')
  const [taskWorkspace, setTaskWorkspace] = useState('')
  const [taskSandbox, setTaskSandbox] = useState<'worktree' | 'directory'>('worktree')
  const [taskAgent, setTaskAgent] = useState('claude')
  const [taskPriority, setTaskPriority] = useState('medium')
  const [taskBranch, setTaskBranch] = useState('')
  const [taskCommand, setTaskCommand] = useState('')
  const [taskDesc, setTaskDesc] = useState('')

  const flash = useCallback((kind: 'ok' | 'err', text: string) => {
    setNotice({ kind, text })
    window.setTimeout(() => setNotice((c) => (c?.text === text ? null : c)), 5000)
  }, [])

  const refresh = useCallback(async () => {
    try {
      const [s, r, tk] = await Promise.all([
        invoke<FleetSpec[]>('fleet_specs_list'),
        invoke<VerificationRun[]>('fleet_spec_runs', { spec_id: null }),
        invoke<FleetTask[]>('fleet_tasks_list'),
      ])
      setSpecs(s)
      setRuns(r)
      setTasks(tk)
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
      flash('ok', t('hubPages.fleetSpecs.specCreated'))
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    }
  }

  async function verifySpec(specId: string) {
    setVerifyingId(specId)
    try {
      const run = await invoke<VerificationRun>('fleet_spec_verify', { spec_id: specId })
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

  async function createTask() {
    if (!taskTitle.trim() || !taskWorkspace.trim() || !taskCommand.trim()) {
      flash('err', t('hubPages.fleetSpecs.taskRequiredFields'))
      return
    }
    try {
      await invoke('fleet_task_upsert', {
        input: {
          title: taskTitle.trim(),
          description: taskDesc.trim(),
          agent_kind: taskAgent,
          workspace_path: taskWorkspace.trim(),
          sandbox_mode: taskSandbox,
          branch_name: taskBranch.trim() || null,
          command: taskCommand.trim(),
          priority: taskPriority,
        },
      })
      setTaskTitle('')
      setTaskDesc('')
      setTaskCommand('')
      setTaskBranch('')
      await refresh()
      flash('ok', t('hubPages.fleetSpecs.taskCreated'))
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    }
  }

  async function runTask(taskId: string) {
    setRunningTaskId(taskId)
    try {
      const res = await invoke<FleetTask>('fleet_task_run', { task_id: taskId })
      await refresh()
      flash(
        res.status === 'passed' || res.status === 'succeeded' || res.status === 'done' ? 'ok' : 'err',
        `${res.status}${res.exit_code !== null && res.exit_code !== undefined ? ` (${t('hubPages.fleetSpecs.exitCode', { code: res.exit_code })})` : ''}`,
      )
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    } finally {
      setRunningTaskId(null)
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

      <div className="flex items-center gap-1 border-b border-[var(--app-stroke)] px-[var(--app-page-gutter)] pt-2">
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
          {t('hubPages.fleetSpecs.tabTasks', { count: tasks.length })}
        </button>
      </div>

      <div className="flex-1 space-y-5 overflow-y-auto px-[var(--app-page-gutter)] py-5">
        {tab === 'specs' ? (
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
                  <option value="codex">Codex</option>
                  <option value="opencode">OpenCode</option>
                  <option value="hermes">Hermes</option>
                  <option value="custom">Custom</option>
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
                        onClick={() => void invoke('fleet_spec_delete', { id: spec.id })}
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
        ) : (
          <>
            <section className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
              <h2 className="mb-3 text-sm font-semibold text-[var(--app-text)]">
                {t('hubPages.fleetSpecs.createTask')}
              </h2>
              <div className="grid gap-2 sm:grid-cols-4">
                <input
                  value={taskTitle}
                  onChange={(e) => setTaskTitle(e.target.value)}
                  placeholder={t('hubPages.fleetSpecs.taskTitlePlaceholder')}
                  className={`${inputClass} sm:col-span-2`}
                />
                <select value={taskSandbox} onChange={(e) => setTaskSandbox(e.target.value as 'worktree' | 'directory')} className={inputClass}>
                  <option value="worktree">sandbox: worktree</option>
                  <option value="directory">sandbox: directory</option>
                </select>
                <select value={taskPriority} onChange={(e) => setTaskPriority(e.target.value)} className={inputClass}>
                  <option value="urgent">urgent</option>
                  <option value="high">high</option>
                  <option value="medium">medium</option>
                  <option value="low">low</option>
                </select>
                <div className="flex gap-1 sm:col-span-2">
                  <input
                    value={taskWorkspace}
                    onChange={(e) => setTaskWorkspace(e.target.value)}
                    placeholder={t('hubPages.fleetSpecs.workspacePlaceholder')}
                    className={`min-w-0 flex-1 font-mono ${inputClass}`}
                  />
                  <button
                    type="button"
                    onClick={() => {
                      void open({ directory: true, title: t('hubPages.fleetSpecs.selectWorkspaceTitle') }).then((p) => {
                        if (typeof p === 'string') setTaskWorkspace(p)
                      })
                    }}
                    className="rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2 text-xs text-[var(--app-secondary)] hover:bg-[var(--app-hover)]"
                  >
                    <FolderOpen className="h-3.5 w-3.5" />
                  </button>
                </div>
                <select value={taskAgent} onChange={(e) => setTaskAgent(e.target.value)} className={inputClass}>
                  <option value="claude">Claude Code</option>
                  <option value="codex">Codex</option>
                  <option value="opencode">OpenCode</option>
                  <option value="hermes">Hermes</option>
                  <option value="custom">Custom</option>
                </select>
                <input
                  value={taskBranch}
                  onChange={(e) => setTaskBranch(e.target.value)}
                  placeholder={t('hubPages.fleetSpecs.branchPlaceholder')}
                  className={`font-mono ${inputClass}`}
                />
                <input
                  value={taskCommand}
                  onChange={(e) => setTaskCommand(e.target.value)}
                  placeholder={t('hubPages.fleetSpecs.taskCmdPlaceholder')}
                  className={`font-mono sm:col-span-2 ${inputClass}`}
                />
                <input
                  value={taskDesc}
                  onChange={(e) => setTaskDesc(e.target.value)}
                  placeholder={t('hubPages.fleetSpecs.taskDescPlaceholder')}
                  className={`${inputClass} sm:col-span-2`}
                />
              </div>
              <div className="mt-2.5 flex justify-end">
                <button
                  type="button"
                  onClick={() => void createTask()}
                  className="inline-flex items-center gap-1.5 rounded-lg bg-blue-600 px-3.5 py-1.5 text-xs font-medium text-white hover:bg-blue-700"
                >
                  <Plus className="h-3.5 w-3.5" />
                  {t('hubPages.fleetSpecs.addTask')}
                </button>
              </div>
            </section>

            <section className="space-y-2.5">
              {tasks.length === 0 ? (
                <div className="rounded-xl border border-dashed border-[var(--app-control-stroke)] bg-[var(--app-surface)] p-6 text-center text-xs text-[var(--app-secondary)]">
                  {t('hubPages.fleetSpecs.tasksEmpty')}
                </div>
              ) : (
                tasks.map((task) => (
                  <div key={task.id} className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
                    <div className="flex flex-wrap items-start justify-between gap-2">
                      <div className="min-w-0">
                        <div className="flex flex-wrap items-center gap-2">
                          <span className={`rounded px-1.5 py-0.5 text-[10px] font-medium uppercase ${statusClass(task.status)}`}>
                            {task.status}
                          </span>
                          <h3 className="text-sm font-semibold text-[var(--app-text)]">{task.title}</h3>
                          <span className="rounded bg-[var(--app-accent-soft)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--app-accent)]">
                            {task.sandbox_mode}
                          </span>
                          <span className="rounded bg-[var(--app-selected)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--app-secondary)]">
                            {task.priority}
                          </span>
                        </div>
                        {task.description && <p className="mt-1 text-xs text-[var(--app-secondary)]">{task.description}</p>}
                        <p className="mt-1 font-mono text-[10px] text-[var(--app-secondary)]">
                          {task.workspace_path}
                          {task.branch_name ? ` · branch: ${task.branch_name}` : ''}
                          {task.exit_code !== null && task.exit_code !== undefined ? ` · ${t('hubPages.fleetSpecs.exitCode', { code: task.exit_code })}` : ''}
                        </p>
                      </div>
                      <div className="flex items-center gap-1.5">
                        <button
                          type="button"
                          disabled={runningTaskId === task.id}
                          onClick={() => void runTask(task.id)}
                          className="inline-flex items-center gap-1 rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700 disabled:opacity-50"
                        >
                          {runningTaskId === task.id ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Play className="h-3.5 w-3.5" />}
                          {t('hubPages.fleetSpecs.runTask')}
                        </button>
                        <button
                          type="button"
                          onClick={() => void invoke('fleet_task_delete', { id: task.id }).then(() => refresh())}
                          className="rounded-lg p-1.5 text-[var(--app-secondary)] hover:bg-red-500/10 hover:text-red-600"
                          title={t('hubPages.fleetSpecs.deleteTask')}
                        >
                          <Trash2 className="h-3.5 w-3.5" />
                        </button>
                      </div>
                    </div>
                    <div className="mt-2 flex items-center gap-1.5 font-mono text-[11px] text-[var(--app-secondary)]">
                      <Terminal className="h-3 w-3" />
                      {task.command}
                    </div>
                    {task.output_tail && (
                      <details className="mt-2 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] p-2 text-xs">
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
      </div>
    </div>
  )
}
