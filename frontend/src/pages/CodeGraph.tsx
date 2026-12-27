import { useCallback, useEffect, useState } from 'react'
import {
  AlertTriangle,
  Check,
  Code2,
  FolderOpen,
  GitBranch,
  Loader2,
  Plus,
  RefreshCw,
  Search,
  X,
} from 'lucide-react'
import { invoke, listen } from '../lib/webBridge'
import { open } from '../lib/webDialog'

interface CodeNode {
  id: string
  repo_path: string
  file_path: string
  symbol: string
  kind: string
  line: number
  file_hash: string
}

interface CodeEdge {
  from_id: string
  to_name: string
  edge_kind: string
}

interface CodeGraphSummary {
  repo_path: string
  files: number
  symbols: number
  edges: number
  memories_approved: number
  memories_draft: number
  memories_stale: number
  last_indexed_at?: string | null
  nodes: CodeNode[]
  edges_sample: CodeEdge[]
}

interface CodeMemory {
  id: string
  repo_path: string
  file_path: string
  symbol?: string | null
  line: number
  title: string
  content: string
  anchor_hash: string
  status: 'draft' | 'approved' | 'rejected' | 'stale'
  stale_reason?: string | null
  created_at: string
  updated_at: string
}

function statusPill(status: string): string {
  switch (status) {
    case 'approved':
      return 'bg-emerald-100 text-emerald-800 dark:bg-emerald-900/40 dark:text-emerald-300'
    case 'stale':
      return 'bg-amber-100 text-amber-800 dark:bg-amber-900/40 dark:text-amber-300'
    case 'rejected':
      return 'bg-red-100 text-red-800 dark:bg-red-900/40 dark:text-red-300'
    default:
      return 'bg-sky-100 text-sky-800 dark:bg-sky-900/40 dark:text-sky-300'
  }
}

export function CodeGraph({ active = true }: { active?: boolean }) {
  const [repoInput, setRepoInput] = useState('')
  const [query, setQuery] = useState('')
  const [summary, setSummary] = useState<CodeGraphSummary | null>(null)
  const [memories, setMemories] = useState<CodeMemory[]>([])
  const [memFilter, setMemFilter] = useState('all')
  const [tab, setTab] = useState<'symbols' | 'memories'>('symbols')
  const [indexing, setIndexing] = useState(false)
  const [notice, setNotice] = useState<{ kind: 'ok' | 'err'; text: string } | null>(null)

  // Draft memory form
  const [draftFile, setDraftFile] = useState('')
  const [draftSymbol, setDraftSymbol] = useState('')
  const [draftLine, setDraftLine] = useState(1)
  const [draftTitle, setDraftTitle] = useState('')
  const [draftContent, setDraftContent] = useState('')

  const flash = useCallback((kind: 'ok' | 'err', text: string) => {
    setNotice({ kind, text })
    window.setTimeout(() => setNotice((c) => (c?.text === text ? null : c)), 4500)
  }, [])

  const refresh = useCallback(async () => {
    try {
      const sum = await invoke<CodeGraphSummary>('code_graph_summary', {
        repo_path: repoInput.trim() || null,
        q: query.trim() || null,
      })
      setSummary(sum)
      if (!repoInput && sum.repo_path) setRepoInput(sum.repo_path)
      const mems = await invoke<CodeMemory[]>('code_graph_list_memories', {
        repo_path: (repoInput.trim() || sum.repo_path) || null,
        status: memFilter === 'all' ? null : memFilter,
      })
      setMemories(mems)
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    }
  }, [repoInput, query, memFilter, flash])

  useEffect(() => {
    if (!active) return
    void refresh()
  }, [active, refresh])

  useEffect(() => {
    let unlisten: (() => void) | undefined
    void listen('code-graph-updated', () => {
      void refresh()
    }).then((fn) => {
      unlisten = fn
    })
    return () => unlisten?.()
  }, [refresh])

  async function indexRepo(target?: string) {
    const repo = (target ?? repoInput).trim()
    if (!repo) {
      flash('err', 'Choose a repository directory first.')
      return
    }
    setIndexing(true)
    try {
      const rep = await invoke<{ files_scanned: number; symbols_indexed: number; edges_indexed: number; newly_stale: number }>('code_graph_index', {
        repo_path: repo,
      })
      flash(
        rep.newly_stale > 0 ? 'err' : 'ok',
        `Indexed ${rep.files_scanned} files, ${rep.symbols_indexed} symbols, ${rep.edges_indexed} edges${rep.newly_stale ? ` · ${rep.newly_stale} memories marked stale` : ''}`,
      )
      await refresh()
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    } finally {
      setIndexing(false)
    }
  }

  async function draftMemory() {
    const repo = (repoInput || summary?.repo_path || '').trim()
    if (!repo || !draftFile.trim() || !draftTitle.trim()) {
      flash('err', 'Repository, file path, and title are required.')
      return
    }
    try {
      await invoke('code_graph_draft_memory', {
        input: {
          repo_path: repo,
          file_path: draftFile.trim(),
          symbol: draftSymbol.trim() || null,
          line: draftLine || 1,
          title: draftTitle.trim(),
          content: draftContent.trim(),
          auto_approve: false,
        },
      })
      setDraftTitle('')
      setDraftContent('')
      flash('ok', 'Drafted memory anchor for review.')
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    }
  }

  async function review(id: string, action: 'approve' | 'reject' | 'revalidate') {
    try {
      await invoke('code_graph_review_memory', { id, action })
      flash('ok', `Memory ${action}d.`)
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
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
            <GitBranch className="h-5 w-5" />
          </div>
          <div>
            <h1 className="text-base font-semibold text-gray-900 dark:text-gray-100">
              Code Graph &amp; Citations
            </h1>
            <p className="text-xs text-gray-500 dark:text-gray-400">
              Local symbol map · Source-cited memory anchors · Human review · Automatic stale detection
            </p>
          </div>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <input
            value={repoInput}
            onChange={(e) => setRepoInput(e.target.value)}
            placeholder="/path/to/repo"
            className="w-60 rounded-lg border border-gray-300 bg-white px-2.5 py-1.5 font-mono text-xs dark:border-gray-700 dark:bg-gray-950"
          />
          <button
            type="button"
            onClick={() => {
              void open({ directory: true, title: 'Select Repository Folder' }).then((p) => {
                if (typeof p === 'string') {
                  setRepoInput(p)
                  void indexRepo(p)
                }
              })
            }}
            className="inline-flex items-center gap-1 rounded-lg border border-gray-300 bg-white px-2.5 py-1.5 text-xs font-medium hover:bg-gray-50 dark:border-gray-700 dark:bg-gray-800 dark:hover:bg-gray-700"
          >
            <FolderOpen className="h-3.5 w-3.5" />
            Browse
          </button>
          <button
            type="button"
            onClick={() => void indexRepo()}
            disabled={indexing}
            className="inline-flex items-center gap-1.5 rounded-lg bg-violet-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-violet-500 disabled:opacity-50"
          >
            {indexing ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <RefreshCw className="h-3.5 w-3.5" />}
            Index Repo
          </button>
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
        className="grid grid-cols-2 gap-3 pt-4 sm:grid-cols-6"
        style={{ paddingInline: 'var(--app-page-gutter)' }}
      >
        {[
          { label: 'Files', value: summary?.files ?? 0 },
          { label: 'Symbols', value: summary?.symbols ?? 0 },
          { label: 'Edges', value: summary?.edges ?? 0 },
          { label: 'Approved', value: summary?.memories_approved ?? 0 },
          { label: 'Draft Review', value: summary?.memories_draft ?? 0 },
          { label: 'Stale Alerts', value: summary?.memories_stale ?? 0 },
        ].map((k) => (
          <div key={k.label} className="rounded-xl border border-gray-200 bg-white px-3 py-2 dark:border-gray-800 dark:bg-gray-900">
            <p className="text-[11px] text-gray-500">{k.label}</p>
            <p className="text-lg font-semibold text-gray-900 dark:text-gray-100">{k.value}</p>
          </div>
        ))}
      </div>

      <div
        className="flex items-center gap-1 border-b border-gray-200 pt-3 dark:border-gray-800"
        style={{ paddingInline: 'var(--app-page-gutter)' }}
      >
        <button
          type="button"
          onClick={() => setTab('symbols')}
          className={`inline-flex items-center gap-1.5 border-b-2 px-3 py-2 text-xs font-medium ${
            tab === 'symbols'
              ? 'border-violet-600 text-violet-700 dark:border-violet-400 dark:text-violet-300'
              : 'border-transparent text-gray-500 dark:text-gray-400'
          }`}
        >
          <Code2 className="h-3.5 w-3.5" />
          Symbols ({summary?.nodes.length ?? 0})
        </button>
        <button
          type="button"
          onClick={() => setTab('memories')}
          className={`inline-flex items-center gap-1.5 border-b-2 px-3 py-2 text-xs font-medium ${
            tab === 'memories'
              ? 'border-violet-600 text-violet-700 dark:border-violet-400 dark:text-violet-300'
              : 'border-transparent text-gray-500 dark:text-gray-400'
          }`}
        >
          <AlertTriangle className="h-3.5 w-3.5" />
          Cited Memories &amp; Review ({memories.length})
        </button>
      </div>

      <div className="flex-1 overflow-y-auto py-4" style={{ paddingInline: 'var(--app-page-gutter)' }}>
        {tab === 'symbols' ? (
          <div className="space-y-3">
            <div className="flex items-center gap-2 rounded-xl border border-gray-200 bg-white px-3 py-2 dark:border-gray-800 dark:bg-gray-900">
              <Search className="h-4 w-4 text-gray-400" />
              <input
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder="Filter symbols or file paths..."
                className="flex-1 bg-transparent text-xs focus:outline-none"
              />
            </div>
            <div className="grid gap-2 md:grid-cols-2 xl:grid-cols-3">
              {summary?.nodes.map((node) => (
                <button
                  key={node.id}
                  type="button"
                  onClick={() => {
                    setDraftFile(node.file_path)
                    setDraftSymbol(node.symbol)
                    setDraftLine(node.line)
                    setTab('memories')
                  }}
                  className="flex items-start justify-between gap-2 rounded-xl border border-gray-200 bg-white p-3 text-left transition hover:border-violet-400 dark:border-gray-800 dark:bg-gray-900"
                >
                  <div className="min-w-0">
                    <div className="flex items-center gap-1.5">
                      <span className="rounded bg-violet-100 px-1.5 py-0.5 font-mono text-[10px] text-violet-800 dark:bg-violet-900/40 dark:text-violet-300">
                        {node.kind}
                      </span>
                      <span className="truncate font-mono text-xs font-semibold text-gray-900 dark:text-gray-100">
                        {node.symbol}
                      </span>
                    </div>
                    <p className="mt-1 truncate font-mono text-[10px] text-gray-500">
                      {node.file_path}:{node.line}
                    </p>
                  </div>
                  <Plus className="mt-0.5 h-3.5 w-3.5 shrink-0 text-gray-400" />
                </button>
              ))}
            </div>
          </div>
        ) : (
          <div className="mx-auto max-w-5xl space-y-4">
            {/* Draft memory form */}
            <div className="rounded-xl border border-gray-200 bg-white p-4 dark:border-gray-800 dark:bg-gray-900">
              <h2 className="mb-2.5 text-sm font-semibold text-gray-900 dark:text-gray-100">
                Draft Source-Cited Memory Anchor
              </h2>
              <div className="grid gap-2 sm:grid-cols-4">
                <input
                  value={draftFile}
                  onChange={(e) => setDraftFile(e.target.value)}
                  placeholder="relative/file.rs"
                  className="rounded-lg border border-gray-300 bg-white px-2.5 py-1.5 font-mono text-xs dark:border-gray-700 dark:bg-gray-950 sm:col-span-2"
                />
                <input
                  value={draftSymbol}
                  onChange={(e) => setDraftSymbol(e.target.value)}
                  placeholder="symbol"
                  className="rounded-lg border border-gray-300 bg-white px-2.5 py-1.5 font-mono text-xs dark:border-gray-700 dark:bg-gray-950"
                />
                <input
                  type="number"
                  min={1}
                  value={draftLine}
                  onChange={(e) => setDraftLine(Number(e.target.value))}
                  placeholder="line"
                  className="rounded-lg border border-gray-300 bg-white px-2.5 py-1.5 font-mono text-xs dark:border-gray-700 dark:bg-gray-950"
                />
                <input
                  value={draftTitle}
                  onChange={(e) => setDraftTitle(e.target.value)}
                  placeholder="Decision / constraint title"
                  className="rounded-lg border border-gray-300 bg-white px-2.5 py-1.5 text-xs dark:border-gray-700 dark:bg-gray-950 sm:col-span-4"
                />
                <textarea
                  rows={2}
                  value={draftContent}
                  onChange={(e) => setDraftContent(e.target.value)}
                  placeholder="Why this code works this way, invariants, gotchas..."
                  className="rounded-lg border border-gray-300 bg-white px-2.5 py-1.5 text-xs dark:border-gray-700 dark:bg-gray-950 sm:col-span-4"
                />
              </div>
              <div className="mt-2 flex justify-end">
                <button
                  type="button"
                  onClick={() => void draftMemory()}
                  className="inline-flex items-center gap-1 rounded-lg bg-violet-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-violet-500"
                >
                  <Plus className="h-3.5 w-3.5" />
                  Draft for Review
                </button>
              </div>
            </div>

            {/* Filter + Memory List */}
            <div className="flex gap-1.5">
              {['all', 'draft', 'stale', 'approved', 'rejected'].map((st) => (
                <button
                  key={st}
                  type="button"
                  onClick={() => setMemFilter(st)}
                  className={`rounded-md px-2.5 py-1 text-xs capitalize ${
                    memFilter === st
                      ? 'bg-violet-100 font-medium text-violet-800 dark:bg-violet-900/40 dark:text-violet-200'
                      : 'text-gray-500 hover:bg-gray-100 dark:hover:bg-gray-800'
                  }`}
                >
                  {st}
                </button>
              ))}
            </div>
            <div className="space-y-2.5">
              {memories.map((m) => (
                <div
                  key={m.id}
                  className="rounded-xl border border-gray-200 bg-white p-3.5 dark:border-gray-800 dark:bg-gray-900"
                >
                  <div className="flex flex-wrap items-start justify-between gap-2">
                    <div className="min-w-0">
                      <div className="flex items-center gap-2">
                        <span className={`rounded px-1.5 py-0.5 text-[10px] font-medium uppercase ${statusPill(m.status)}`}>
                          {m.status}
                        </span>
                        <h3 className="text-sm font-semibold text-gray-900 dark:text-gray-100">{m.title}</h3>
                      </div>
                      <p className="mt-0.5 font-mono text-[10px] text-gray-500">
                        {m.file_path}:{m.line}{m.symbol ? ` · ${m.symbol}` : ''} · hash {m.anchor_hash.slice(0, 8)}
                      </p>
                    </div>
                    <div className="flex items-center gap-1.5">
                      {m.status === 'draft' && (
                        <>
                          <button
                            type="button"
                            onClick={() => void review(m.id, 'approve')}
                            className="inline-flex items-center gap-1 rounded bg-emerald-600 px-2 py-1 text-[11px] text-white hover:bg-emerald-500"
                          >
                            <Check className="h-3 w-3" />
                            Approve
                          </button>
                          <button
                            type="button"
                            onClick={() => void review(m.id, 'reject')}
                            className="inline-flex items-center gap-1 rounded border border-gray-300 px-2 py-1 text-[11px] text-gray-700 hover:bg-gray-50 dark:border-gray-700 dark:text-gray-200"
                          >
                            <X className="h-3 w-3" />
                            Reject
                          </button>
                        </>
                      )}
                      {m.status === 'stale' && (
                        <button
                          type="button"
                          onClick={() => void review(m.id, 'revalidate')}
                          className="inline-flex items-center gap-1 rounded bg-amber-600 px-2 py-1 text-[11px] text-white hover:bg-amber-500"
                        >
                          <RefreshCw className="h-3 w-3" />
                          Revalidate Hash
                        </button>
                      )}
                    </div>
                  </div>
                  <p className="mt-2 text-xs text-gray-700 dark:text-gray-300">{m.content}</p>
                  {m.stale_reason && (
                    <p className="mt-1.5 rounded bg-amber-50 px-2 py-1 text-[11px] text-amber-800 dark:bg-amber-950/40 dark:text-amber-300">
                      {m.stale_reason}
                    </p>
                  )}
                </div>
              ))}
            </div>
          </div>
        )}
      </div>
    </div>
  )
}
