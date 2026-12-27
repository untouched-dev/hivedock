import { useCallback, useEffect, useState } from 'react'
import {
  AlertCircle,
  CheckCircle2,
  FolderOpen,
  GitBranch,
  Loader2,
  Play,
  Plus,
  Terminal,
  Trash2,
  Workflow,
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

function statusClass(status: string): string {
  switch (status) {
    case 'passed':
      return 'bg-emerald-100 text-emerald-800 dark:bg-emerald-900/40 dark:text-emerald-300'
    case 'failed':
      return 'bg-red-100 text-red-800 dark:bg-red-900/40 dark:text-red-300'
    case 'running':
    case 'verifying':
      return 'bg-sky-100 text-sky-800 dark:bg-sky-900/40 dark:text-sky-300'
    case 'blocked':
      return 'bg-amber-100 text-amber-800 dark:bg-amber-900/40 dark:text-amber-300'
    default:
      return 'bg-gray-100 text-gray-700 dark:bg-gray-800 dark:text-gray-300'
  }
}

export function FleetSpecs({ active = true }: { active?: boolean }) {
  const [specs, setSpecs] = useState<FleetSpec[]>([])
  const [runs, setRuns] = useState<VerificationRun[]>([])
  const [verifyingId, setVerifyingId] = useState<string | null>(null)
  const [notice, setNotice] = useState<{ kind: 'ok' | 'err'; text: string } | null>(null)

  const [title, setTitle] = useState('')
  const [scope, setScope] = useState('')
  const [workspacePath, setWorkspacePath] = useState('')
  const [verificationCmd, setVerificationCmd] = useState('')
  const [agentKind, setAgentKind] = useState('claude')
  const [branchHint, setBranchHint] = useState('')
  const [criteriaText, setCriteriaText] = useState('')

  const flash = useCallback((kind: 'ok' | 'err', text: string) => {
    setNotice({ kind, text })
    window.setTimeout(() => setNotice((c) => (c?.text === text ? null : c)), 5000)
  }, [])

  const refresh = useCallback(async () => {
    try {
      const [s, r] = await Promise.all([
        invoke<FleetSpec[]>('fleet_specs_list'),
        invoke<VerificationRun[]>('fleet_spec_runs', { spec_id: null }),
      ])
      setSpecs(s)
      setRuns(r)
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
      flash('err', 'Title and workspace path are required.')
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
      flash('ok', 'Spec created.')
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
        `Verification ${run.status} (exit ${run.exit_code}${run.git_branch ? ` · ${run.git_branch}` : ''})`,
      )
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    } finally {
      setVerifyingId(null)
    }
  }

  const passed = specs.filter((s) => s.status === 'passed').length
  const failed = specs.filter((s) => s.status === 'failed').length
  const blocked = specs.filter((s) => s.blocked_by.length > 0).length

  return (
    <div className="flex flex-1 flex-col overflow-hidden">
      <header
        className="flex flex-wrap items-center justify-between gap-3 border-b border-gray-200 bg-white py-3.5 dark:border-gray-800 dark:bg-gray-900"
        style={{ paddingInline: 'var(--app-page-gutter)' }}
      >
        <div className="flex items-center gap-3">
          <div className="flex h-9 w-9 items-center justify-center rounded-xl bg-violet-100 text-violet-700 dark:bg-violet-900/40 dark:text-violet-300">
            <Workflow className="h-5 w-5" />
          </div>
          <div>
            <h1 className="text-base font-semibold text-gray-900 dark:text-gray-100">
              Fleet &amp; Spec Engine
            </h1>
            <p className="text-xs text-gray-500 dark:text-gray-400">
              Acceptance criteria · Dependency gating · Independent verification runner · Git drift check
            </p>
          </div>
        </div>
      </header>

      {notice && (
        <div
          className={`mt-3 rounded-lg border px-3 py-2 text-xs ${
            notice.kind === 'ok'
              ? 'border-emerald-200 bg-emerald-50 text-emerald-800 dark:border-emerald-900/50 dark:bg-emerald-950/40 dark:text-emerald-200'
              : 'border-red-200 bg-red-50 text-red-800 dark:border-red-900/50 dark:bg-red-950/40 dark:text-red-200'
          }`}
          style={{ marginInline: 'var(--app-page-gutter)' }}
        >
          {notice.text}
        </div>
      )}

      <div
        className="flex-1 space-y-5 overflow-y-auto py-4"
        style={{ paddingInline: 'var(--app-page-gutter)' }}
      >
        {/* KPIs */}
        <div className="grid grid-cols-2 gap-3 sm:grid-cols-4">
          {[
            { label: 'Total Specs', value: specs.length },
            { label: 'Passed', value: passed },
            { label: 'Failed', value: failed },
            { label: 'Blocked by Deps', value: blocked },
          ].map((k) => (
            <div key={k.label} className="rounded-xl border border-gray-200 bg-white px-3.5 py-2.5 dark:border-gray-800 dark:bg-gray-900">
              <p className="text-[11px] text-gray-500">{k.label}</p>
              <p className="text-lg font-semibold text-gray-900 dark:text-gray-100">{k.value}</p>
            </div>
          ))}
        </div>

        {/* New Spec Form */}
        <section className="rounded-xl border border-gray-200 bg-white p-4 dark:border-gray-800 dark:bg-gray-900">
          <h2 className="mb-3 text-sm font-semibold text-gray-900 dark:text-gray-100">
            Create Spec
          </h2>
          <div className="grid gap-2 sm:grid-cols-4">
            <input
              value={title}
              onChange={(e) => setTitle(e.target.value)}
              placeholder="Spec title"
              className="rounded-lg border border-gray-300 bg-white px-2.5 py-1.5 text-xs dark:border-gray-700 dark:bg-gray-950 sm:col-span-2"
            />
            <select
              value={agentKind}
              onChange={(e) => setAgentKind(e.target.value)}
              className="rounded-lg border border-gray-300 bg-white px-2 py-1.5 text-xs dark:border-gray-700 dark:bg-gray-950"
            >
              <option value="claude">Claude Code</option>
              <option value="codex">Codex</option>
              <option value="opencode">OpenCode</option>
              <option value="hermes">Hermes</option>
              <option value="custom">Custom</option>
            </select>
            <input
              value={branchHint}
              onChange={(e) => setBranchHint(e.target.value)}
              placeholder="branch (optional)"
              className="rounded-lg border border-gray-300 bg-white px-2.5 py-1.5 font-mono text-xs dark:border-gray-700 dark:bg-gray-950"
            />
            <div className="flex gap-1 sm:col-span-2">
              <input
                value={workspacePath}
                onChange={(e) => setWorkspacePath(e.target.value)}
                placeholder="/path/to/workspace"
                className="min-w-0 flex-1 rounded-lg border border-gray-300 bg-white px-2.5 py-1.5 font-mono text-xs dark:border-gray-700 dark:bg-gray-950"
              />
              <button
                type="button"
                onClick={() => {
                  void open({ directory: true, title: 'Select Workspace Directory' }).then((p) => {
                    if (typeof p === 'string') setWorkspacePath(p)
                  })
                }}
                className="rounded-lg border border-gray-300 px-2 text-xs hover:bg-gray-50 dark:border-gray-700 dark:hover:bg-gray-800"
              >
                <FolderOpen className="h-3.5 w-3.5" />
              </button>
            </div>
            <input
              value={verificationCmd}
              onChange={(e) => setVerificationCmd(e.target.value)}
              placeholder="Verification command (e.g. npm test)"
              className="rounded-lg border border-gray-300 bg-white px-2.5 py-1.5 font-mono text-xs dark:border-gray-700 dark:bg-gray-950 sm:col-span-2"
            />
            <input
              value={scope}
              onChange={(e) => setScope(e.target.value)}
              placeholder="Scope / goal description"
              className="rounded-lg border border-gray-300 bg-white px-2.5 py-1.5 text-xs dark:border-gray-700 dark:bg-gray-950 sm:col-span-2"
            />
            <textarea
              rows={2}
              value={criteriaText}
              onChange={(e) => setCriteriaText(e.target.value)}
              placeholder="Acceptance criteria (one per line)"
              className="rounded-lg border border-gray-300 bg-white px-2.5 py-1.5 text-xs dark:border-gray-700 dark:bg-gray-950 sm:col-span-2"
            />
          </div>
          <div className="mt-2.5 flex justify-end">
            <button
              type="button"
              onClick={() => void createSpec()}
              className="inline-flex items-center gap-1.5 rounded-lg bg-violet-600 px-3.5 py-1.5 text-xs font-medium text-white hover:bg-violet-500"
            >
              <Plus className="h-3.5 w-3.5" />
              Add Spec
            </button>
          </div>
        </section>

        {/* Active Specs */}
        <section className="space-y-2.5">
          {specs.map((spec) => (
            <div key={spec.id} className="rounded-xl border border-gray-200 bg-white p-4 dark:border-gray-800 dark:bg-gray-900">
              <div className="flex flex-wrap items-start justify-between gap-2">
                <div className="min-w-0">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className={`rounded px-1.5 py-0.5 text-[10px] font-medium uppercase ${statusClass(spec.status)}`}>
                      {spec.status}
                    </span>
                    <h3 className="text-sm font-semibold text-gray-900 dark:text-gray-100">{spec.title}</h3>
                    <span className="rounded bg-gray-100 px-1.5 py-0.5 font-mono text-[10px] text-gray-600 dark:bg-gray-800 dark:text-gray-300">
                      {spec.agent_kind}
                    </span>
                  </div>
                  <p className="mt-1 text-xs text-gray-600 dark:text-gray-400">{spec.scope}</p>
                  <p className="mt-1 font-mono text-[10px] text-gray-400">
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
                      className="inline-flex items-center gap-1 rounded-lg bg-violet-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-violet-500 disabled:opacity-50"
                    >
                      {verifyingId === spec.id ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Play className="h-3.5 w-3.5" />}
                      Verify
                    </button>
                  )}
                  <button
                    type="button"
                    onClick={() => void invoke('fleet_spec_delete', { id: spec.id })}
                    className="rounded-lg p-1.5 text-gray-400 hover:bg-red-50 hover:text-red-600 dark:hover:bg-red-950/40"
                    title="Delete spec"
                  >
                    <Trash2 className="h-3.5 w-3.5" />
                  </button>
                </div>
              </div>
              {spec.blocked_by.length > 0 && (
                <p className="mt-2 rounded bg-amber-50 px-2 py-1 text-[11px] text-amber-800 dark:bg-amber-950/40 dark:text-amber-300">
                  Blocked by dependencies: {spec.blocked_by.join(', ')}
                </p>
              )}
              {spec.acceptance_criteria.length > 0 && (
                <ul className="mt-2.5 space-y-1 border-t border-gray-100 pt-2 text-xs text-gray-600 dark:border-gray-800 dark:text-gray-300">
                  {spec.acceptance_criteria.map((c, idx) => (
                    <li key={idx} className="flex items-center gap-1.5">
                      <CheckCircle2 className="h-3 w-3 shrink-0 text-gray-400" />
                      {c}
                    </li>
                  ))}
                </ul>
              )}
              {spec.verification_cmd && (
                <div className="mt-2 flex items-center gap-1.5 font-mono text-[11px] text-gray-500">
                  <Terminal className="h-3 w-3" />
                  {spec.verification_cmd}
                </div>
              )}
            </div>
          ))}
        </section>

        {/* Recent Verification Runs */}
        {runs.length > 0 && (
          <section className="rounded-xl border border-gray-200 bg-white p-4 dark:border-gray-800 dark:bg-gray-900">
            <h2 className="mb-3 text-sm font-semibold text-gray-900 dark:text-gray-100">
              Recent Verification Runs
            </h2>
            <div className="space-y-2.5">
              {runs.map((run) => (
                <details key={run.run_id} className="rounded-lg border border-gray-200 p-2.5 text-xs dark:border-gray-800">
                  <summary className="flex cursor-pointer flex-wrap items-center gap-2">
                    {run.status === 'passed' ? (
                      <CheckCircle2 className="h-3.5 w-3.5 text-emerald-500" />
                    ) : (
                      <AlertCircle className="h-3.5 w-3.5 text-red-500" />
                    )}
                    <span className="font-mono font-semibold">{run.command}</span>
                    <span className="text-gray-500">exit {run.exit_code}</span>
                    {run.git_branch && (
                      <span className="inline-flex items-center gap-1 rounded bg-gray-100 px-1.5 py-0.5 font-mono text-[10px] dark:bg-gray-800">
                        <GitBranch className="h-2.5 w-2.5" />
                        {run.git_branch}@{run.git_head ?? '?'}
                        {run.git_dirty ? ' (dirty)' : ''}
                      </span>
                    )}
                  </summary>
                  <pre className="mt-2 max-h-60 overflow-auto whitespace-pre-wrap rounded bg-gray-50 p-2 font-mono text-[11px] text-gray-700 dark:bg-gray-950 dark:text-gray-300">
                    {run.output_tail || '(no output)'}
                  </pre>
                </details>
              ))}
            </div>
          </section>
        )}
      </div>
    </div>
  )
}
