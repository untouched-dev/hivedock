import { useCallback, useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { KanbanSquare, List, Plus, RefreshCw } from 'lucide-react'
import { invoke, listen } from '../lib/webBridge'

interface WsProject {
  id: string
  key: string
  name: string
  description: string
  next_seq: number
}

interface WsIssue {
  id: string
  project_id: string
  key: string
  title: string
  description: string
  status: string
  priority: string
  issue_type: string
  assignee?: string | null
  labels: string[]
  sandbox_mode: string
  branch_name?: string | null
}

interface WsTaskTemplate {
  id: string
  name: string
  description: string
  prompt_template: string
  default_agent: string
  sandbox_mode: string
}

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

export function WorkspaceBoard({ active = true }: { active?: boolean }) {
  const { t } = useTranslation()
  const [projects, setProjects] = useState<WsProject[]>([])
  const [projectId, setProjectId] = useState('proj-hive')
  const [issues, setIssues] = useState<WsIssue[]>([])
  const [templates, setTemplates] = useState<WsTaskTemplate[]>([])
  const [view, setView] = useState<'board' | 'table'>('board')
  const [showNew, setShowNew] = useState(false)
  const [title, setTitle] = useState('')
  const [description, setDescription] = useState('')
  const [priority, setPriority] = useState('medium')
  const [assignee, setAssignee] = useState('@claude')
  const [sandboxMode, setSandboxMode] = useState<'directory' | 'worktree'>('worktree')

  const refresh = useCallback(async () => {
    const [p, iss, tpls] = await Promise.all([
      invoke<WsProject[]>('ws_projects_list'),
      invoke<WsIssue[]>('ws_issues_list', { project_id: projectId }),
      invoke<WsTaskTemplate[]>('ws_templates_list'),
    ])
    setProjects(p)
    setIssues(iss)
    setTemplates(tpls)
  }, [projectId])

  useEffect(() => {
    if (!active) return
    void refresh()
  }, [active, refresh])

  useEffect(() => {
    let unlisten: (() => void) | undefined
    void listen('workspace-updated', () => void refresh()).then((fn) => { unlisten = fn })
    return () => unlisten?.()
  }, [refresh])

  async function createIssue() {
    if (!title.trim()) return
    await invoke('ws_issue_create', {
      input: {
        project_id: projectId,
        title: title.trim(),
        description: description.trim(),
        status: 'todo',
        priority,
        issue_type: 'task',
        assignee: assignee.trim() || null,
        sandbox_mode: sandboxMode,
      },
    })
    setTitle('')
    setDescription('')
    setShowNew(false)
  }

  async function moveIssue(id: string, status: string) {
    await invoke('ws_issue_update_status', { id, status })
  }

  return (
    <div className="flex h-full flex-col bg-[var(--app-canvas)]">
      <header className="fluent-page-header flex flex-wrap items-center justify-between border-b border-[var(--app-stroke)] bg-[var(--app-surface)] px-[var(--app-page-gutter)] py-4">
        <div className="min-w-0">
          <h1 className="font-semibold text-[var(--app-text)]">{t('hubPages.workspaceBoard.title')}</h1>
          <p className="mt-0.5 text-xs text-[var(--app-secondary)]">{t('hubPages.workspaceBoard.subtitle')}</p>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <select
            value={projectId}
            onChange={(e) => setProjectId(e.target.value)}
            className="rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2.5 py-1.5 text-xs text-[var(--app-text)]"
          >
            {projects.map((p) => (
              <option key={p.id} value={p.id}>{p.key} — {p.name}</option>
            ))}
          </select>
          <div role="group" aria-label={t('hubPages.workspaceBoard.title')} className="flex overflow-hidden rounded-md border border-[var(--app-control-stroke)]">
            <button
              type="button"
              onClick={() => setView('board')}
              aria-label="Board"
              aria-pressed={view === 'board'}
              className={`px-2.5 py-1.5 text-xs ${view === 'board' ? 'bg-blue-600 text-white' : 'bg-[var(--app-surface)] text-[var(--app-secondary)] hover:bg-[var(--app-hover)]'}`}
            >
              <KanbanSquare className="h-3.5 w-3.5" aria-hidden="true" />
            </button>
            <button
              type="button"
              onClick={() => setView('table')}
              aria-label="Table"
              aria-pressed={view === 'table'}
              className={`px-2.5 py-1.5 text-xs ${view === 'table' ? 'bg-blue-600 text-white' : 'bg-[var(--app-surface)] text-[var(--app-secondary)] hover:bg-[var(--app-hover)]'}`}
            >
              <List className="h-3.5 w-3.5" aria-hidden="true" />
            </button>
          </div>
          <button
            type="button"
            onClick={() => void refresh()}
            aria-label={t('common.refresh')}
            className="rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] p-1.5 text-[var(--app-secondary)] hover:bg-[var(--app-hover)]"
          >
            <RefreshCw className="h-3.5 w-3.5" />
          </button>
          <button
            type="button"
            onClick={() => setShowNew((v) => !v)}
            className="inline-flex items-center gap-1 rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700"
          >
            <Plus className="h-3.5 w-3.5" />
            {t('hubPages.workspaceBoard.newIssue')}
          </button>
        </div>
      </header>

      {showNew && (
        <div className="mx-[var(--app-page-gutter)] mt-4 rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
          <div className="mb-2.5 flex flex-wrap gap-1.5">
            {templates.map((tpl) => (
              <button
                key={tpl.id}
                type="button"
                onClick={() => {
                  setDescription(tpl.prompt_template)
                  setAssignee(`@${tpl.default_agent}`)
                  setSandboxMode(tpl.sandbox_mode === 'worktree' ? 'worktree' : 'directory')
                }}
                className="rounded-md border border-[var(--app-stroke)] bg-[var(--app-layer)] px-2 py-1 text-[11px] text-[var(--app-secondary)] hover:bg-[var(--app-hover)] hover:text-[var(--app-text)]"
              >
                {t('hubPages.workspaceBoard.templatePrefix', { name: tpl.name })}
              </button>
            ))}
          </div>
          <div className="grid gap-2 sm:grid-cols-4">
            <input
              value={title}
              onChange={(e) => setTitle(e.target.value)}
              placeholder={t('hubPages.workspaceBoard.issueTitle')}
              className="rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2.5 py-1.5 text-xs text-[var(--app-text)] sm:col-span-2"
            />
            <select
              value={priority}
              onChange={(e) => setPriority(e.target.value)}
              className="rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2 py-1.5 text-xs text-[var(--app-text)]"
            >
              <option value="urgent">urgent</option>
              <option value="high">high</option>
              <option value="medium">medium</option>
              <option value="low">low</option>
            </select>
            <input
              value={assignee}
              onChange={(e) => setAssignee(e.target.value)}
              placeholder="@claude"
              className="rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2.5 py-1.5 text-xs text-[var(--app-text)]"
            />
            <textarea
              rows={2}
              value={description}
              onChange={(e) => setDescription(e.target.value)}
              placeholder={t('hubPages.workspaceBoard.descriptionPlaceholder')}
              className="rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2.5 py-1.5 text-xs text-[var(--app-text)] sm:col-span-3"
            />
            <div className="flex flex-col justify-between gap-1.5">
              <select
                value={sandboxMode}
                onChange={(e) => setSandboxMode(e.target.value as 'directory' | 'worktree')}
                className="rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2 py-1.5 text-xs text-[var(--app-text)]"
              >
                <option value="worktree">{t('hubPages.workspaceBoard.sandboxWorktree')}</option>
                <option value="directory">{t('hubPages.workspaceBoard.sandboxDirectory')}</option>
              </select>
              <button
                type="button"
                onClick={() => void createIssue()}
                className="rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700"
              >
                {t('hubPages.workspaceBoard.create')}
              </button>
            </div>
          </div>
        </div>
      )}

      <div className="flex-1 overflow-auto px-[var(--app-page-gutter)] py-5">
        {view === 'board' ? (
          <div className="grid min-w-[900px] grid-cols-5 gap-3">
            {COLUMNS.map((col) => {
              const items = issues.filter((i) => i.status === col)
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
                          <span className="font-mono text-[10px] text-[var(--app-secondary)]">{iss.key}</span>
                          <span className={`rounded px-1.5 py-0.5 text-[9px] font-medium uppercase ${priorityClass(iss.priority)}`}>
                            {iss.priority}
                          </span>
                        </div>
                        <p className="mt-1 text-xs font-medium text-[var(--app-text)]">{iss.title}</p>
                        <div className="mt-2 flex items-center justify-between gap-1">
                          <span className="text-[10px] text-[var(--app-secondary)]">{iss.assignee || t('hubPages.workspaceBoard.unassigned')}</span>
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
                  <th className="px-4 py-2.5">{t('hubPages.workspaceBoard.colKey')}</th>
                  <th className="px-4 py-2.5">{t('hubPages.workspaceBoard.colTitle')}</th>
                  <th className="px-4 py-2.5">{t('hubPages.workspaceBoard.colStatus')}</th>
                  <th className="px-4 py-2.5">{t('hubPages.workspaceBoard.colPriority')}</th>
                  <th className="px-4 py-2.5">{t('hubPages.workspaceBoard.colAssignee')}</th>
                  <th className="px-4 py-2.5">{t('hubPages.workspaceBoard.colSandbox')}</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-[var(--app-stroke)]">
                {issues.map((iss) => (
                  <tr key={iss.id}>
                    <td className="px-4 py-2.5 font-mono text-[var(--app-secondary)]">{iss.key}</td>
                    <td className="px-4 py-2.5 font-medium text-[var(--app-text)]">{iss.title}</td>
                    <td className="px-4 py-2.5">
                      <select
                        value={iss.status}
                        onChange={(e) => void moveIssue(iss.id, e.target.value)}
                        className="rounded border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-1.5 py-0.5 text-xs text-[var(--app-text)]"
                      >
                        {COLUMNS.map((c) => <option key={c} value={c}>{statusLabel(c, t)}</option>)}
                      </select>
                    </td>
                    <td className="px-4 py-2.5"><span className={`rounded px-1.5 py-0.5 text-[10px] ${priorityClass(iss.priority)}`}>{iss.priority}</span></td>
                    <td className="px-4 py-2.5 text-[var(--app-secondary)]">{iss.assignee || '—'}</td>
                    <td className="px-4 py-2.5 font-mono text-[10px] text-[var(--app-secondary)]">{iss.sandbox_mode}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </div>
    </div>
  )
}
