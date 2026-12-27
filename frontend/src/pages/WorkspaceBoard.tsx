import { useCallback, useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import {
  KanbanSquare,
  List,
  Plus,
  RefreshCw,
} from 'lucide-react'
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

function priorityClass(p: string): string {
  if (p === 'urgent') return 'bg-red-100 text-red-800 dark:bg-red-900/40 dark:text-red-300'
  if (p === 'high') return 'bg-amber-100 text-amber-800 dark:bg-amber-900/40 dark:text-amber-300'
  if (p === 'low') return 'bg-gray-100 text-gray-600 dark:bg-gray-800 dark:text-gray-400'
  return 'bg-sky-100 text-sky-800 dark:bg-sky-900/40 dark:text-sky-300'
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
    <div className="flex flex-1 flex-col overflow-hidden">
      <header
        className="flex flex-wrap items-center justify-between gap-3 border-b border-gray-200 bg-white py-3.5 dark:border-gray-800 dark:bg-gray-900"
        style={{ paddingInline: 'var(--app-page-gutter)' }}
      >
        <div className="flex items-center gap-3">
          <div className="flex h-9 w-9 items-center justify-center rounded-xl bg-violet-100 text-violet-700 dark:bg-violet-900/40 dark:text-violet-300">
            <KanbanSquare className="h-5 w-5" />
          </div>
          <div>
            <h1 className="text-base font-semibold text-gray-900 dark:text-gray-100">
              {t('nav.workspaceBoard')}
            </h1>
            <p className="text-xs text-gray-500 dark:text-gray-400">
              Projects · Issues · Worktree Sandboxes · Templates
            </p>
          </div>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <select
            value={projectId}
            onChange={(e) => setProjectId(e.target.value)}
            className="rounded-lg border border-gray-300 bg-white px-2.5 py-1.5 text-xs dark:border-gray-700 dark:bg-gray-800"
          >
            {projects.map((p) => (
              <option key={p.id} value={p.id}>{p.key} — {p.name}</option>
            ))}
          </select>
          <div className="flex overflow-hidden rounded-lg border border-gray-300 dark:border-gray-700">
            <button
              type="button"
              onClick={() => setView('board')}
              className={`px-2.5 py-1.5 text-xs ${view === 'board' ? 'bg-violet-600 text-white' : 'bg-white dark:bg-gray-800'}`}
            >
              <KanbanSquare className="h-3.5 w-3.5" />
            </button>
            <button
              type="button"
              onClick={() => setView('table')}
              className={`px-2.5 py-1.5 text-xs ${view === 'table' ? 'bg-violet-600 text-white' : 'bg-white dark:bg-gray-800'}`}
            >
              <List className="h-3.5 w-3.5" />
            </button>
          </div>
          <button
            type="button"
            onClick={() => void refresh()}
            className="rounded-lg border border-gray-300 p-1.5 hover:bg-gray-50 dark:border-gray-700 dark:hover:bg-gray-800"
          >
            <RefreshCw className="h-3.5 w-3.5" />
          </button>
          <button
            type="button"
            onClick={() => setShowNew((v) => !v)}
            className="inline-flex items-center gap-1 rounded-lg bg-violet-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-violet-500"
          >
            <Plus className="h-3.5 w-3.5" />
            New Issue
          </button>
        </div>
      </header>

      {showNew && (
        <div
          className="mt-3 rounded-xl border border-gray-200 bg-white p-4 dark:border-gray-800 dark:bg-gray-900"
          style={{ marginInline: 'var(--app-page-gutter)' }}
        >
          <div className="mb-2 flex flex-wrap gap-1.5">
            {templates.map((tpl) => (
              <button
                key={tpl.id}
                type="button"
                onClick={() => {
                  setDescription(tpl.prompt_template)
                  setAssignee(`@${tpl.default_agent}`)
                  setSandboxMode(tpl.sandbox_mode === 'worktree' ? 'worktree' : 'directory')
                }}
                className="rounded border border-gray-300 px-2 py-0.5 text-[11px] hover:bg-gray-50 dark:border-gray-700 dark:hover:bg-gray-800"
              >
                Template: {tpl.name}
              </button>
            ))}
          </div>
          <div className="grid gap-2 sm:grid-cols-4">
            <input
              value={title}
              onChange={(e) => setTitle(e.target.value)}
              placeholder="Issue title"
              className="rounded-lg border border-gray-300 bg-white px-2.5 py-1.5 text-xs dark:border-gray-700 dark:bg-gray-950 sm:col-span-2"
            />
            <select
              value={priority}
              onChange={(e) => setPriority(e.target.value)}
              className="rounded-lg border border-gray-300 bg-white px-2 py-1.5 text-xs dark:border-gray-700 dark:bg-gray-950"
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
              className="rounded-lg border border-gray-300 bg-white px-2.5 py-1.5 text-xs dark:border-gray-700 dark:bg-gray-950"
            />
            <textarea
              rows={2}
              value={description}
              onChange={(e) => setDescription(e.target.value)}
              placeholder="Description / prompt..."
              className="rounded-lg border border-gray-300 bg-white px-2.5 py-1.5 text-xs dark:border-gray-700 dark:bg-gray-950 sm:col-span-3"
            />
            <div className="flex flex-col justify-between gap-1.5">
              <select
                value={sandboxMode}
                onChange={(e) => setSandboxMode(e.target.value as 'directory' | 'worktree')}
                className="rounded-lg border border-gray-300 bg-white px-2 py-1.5 text-xs dark:border-gray-700 dark:bg-gray-950"
              >
                <option value="worktree">sandbox: worktree</option>
                <option value="directory">sandbox: directory</option>
              </select>
              <button
                type="button"
                onClick={() => void createIssue()}
                className="rounded-lg bg-violet-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-violet-500"
              >
                Create
              </button>
            </div>
          </div>
        </div>
      )}

      <div className="flex-1 overflow-auto py-4" style={{ paddingInline: 'var(--app-page-gutter)' }}>
        {view === 'board' ? (
          <div className="grid min-w-[900px] grid-cols-5 gap-3">
            {COLUMNS.map((col) => {
              const items = issues.filter((i) => i.status === col)
              return (
                <div key={col} className="flex flex-col rounded-xl border border-gray-200 bg-gray-50/70 p-2.5 dark:border-gray-800 dark:bg-gray-900/50">
                  <div className="mb-2 flex items-center justify-between px-1">
                    <span className="text-xs font-semibold uppercase tracking-wide text-gray-600 dark:text-gray-300">
                      {col.replace('_', ' ')}
                    </span>
                    <span className="rounded-full bg-gray-200 px-1.5 py-0.5 text-[10px] font-mono text-gray-700 dark:bg-gray-800 dark:text-gray-300">
                      {items.length}
                    </span>
                  </div>
                  <div className="space-y-2">
                    {items.map((iss) => (
                      <div key={iss.id} className="rounded-lg border border-gray-200 bg-white p-2.5 shadow-xs dark:border-gray-700 dark:bg-gray-900">
                        <div className="flex items-center justify-between gap-1">
                          <span className="font-mono text-[10px] text-gray-400">{iss.key}</span>
                          <span className={`rounded px-1.5 py-0.5 text-[9px] font-medium uppercase ${priorityClass(iss.priority)}`}>
                            {iss.priority}
                          </span>
                        </div>
                        <p className="mt-1 text-xs font-medium text-gray-900 dark:text-gray-100">{iss.title}</p>
                        <div className="mt-2 flex items-center justify-between gap-1">
                          <span className="text-[10px] text-gray-500">{iss.assignee || 'unassigned'}</span>
                          <select
                            value={iss.status}
                            onChange={(e) => void moveIssue(iss.id, e.target.value)}
                            className="rounded border border-gray-200 bg-transparent px-1 py-0.5 text-[10px] dark:border-gray-700"
                          >
                            {COLUMNS.map((c) => (
                              <option key={c} value={c}>{c}</option>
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
          <div className="overflow-hidden rounded-xl border border-gray-200 bg-white dark:border-gray-800 dark:bg-gray-900">
            <table className="w-full text-left text-xs">
              <thead className="border-b border-gray-200 bg-gray-50 text-[11px] uppercase text-gray-500 dark:border-gray-800 dark:bg-gray-800/50">
                <tr>
                  <th className="px-3 py-2">Key</th>
                  <th className="px-3 py-2">Title</th>
                  <th className="px-3 py-2">Status</th>
                  <th className="px-3 py-2">Priority</th>
                  <th className="px-3 py-2">Assignee</th>
                  <th className="px-3 py-2">Sandbox</th>
                </tr>
              </thead>
              <tbody>
                {issues.map((iss) => (
                  <tr key={iss.id} className="border-b border-gray-100 dark:border-gray-800">
                    <td className="px-3 py-2 font-mono text-gray-500">{iss.key}</td>
                    <td className="px-3 py-2 font-medium text-gray-900 dark:text-gray-100">{iss.title}</td>
                    <td className="px-3 py-2">
                      <select
                        value={iss.status}
                        onChange={(e) => void moveIssue(iss.id, e.target.value)}
                        className="rounded border border-gray-300 bg-transparent px-1.5 py-0.5 text-xs dark:border-gray-700"
                      >
                        {COLUMNS.map((c) => <option key={c} value={c}>{c}</option>)}
                      </select>
                    </td>
                    <td className="px-3 py-2"><span className={`rounded px-1.5 py-0.5 text-[10px] ${priorityClass(iss.priority)}`}>{iss.priority}</span></td>
                    <td className="px-3 py-2 text-gray-600 dark:text-gray-300">{iss.assignee || '—'}</td>
                    <td className="px-3 py-2 font-mono text-[10px] text-gray-500">{iss.sandbox_mode}</td>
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
