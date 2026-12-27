import { useCallback, useEffect, useState } from 'react'
import {
  AlertTriangle,
  BookOpen,
  CalendarDays,
  Check,
  Copy,
  FileText,
  FolderOpen,
  HeartPulse,
  Loader2,
  Plus,
  Save,
  Sparkles,
  Trash2,
} from 'lucide-react'
import { invoke, listen } from '../lib/webBridge'
import { open } from '../lib/webDialog'

interface Notebook {
  id: string
  name: string
  root_path: string
  created_at: string
  doc_count: number
}

interface VaultDocSummary {
  id: string
  partition: 'user' | 'project' | 'shared'
  rel_path: string
  title: string
  kind: string
  status: string
  tags: string[]
  read_if?: string | null
  confidence?: number | null
  links: string[]
  words: number
  updated_at: string
}

interface VaultDoc {
  summary: VaultDocSummary
  body: string
  raw: string
  abs_path: string
}

interface VaultHealthIssue {
  severity: 'error' | 'warn' | 'info'
  code: string
  doc_id: string
  message: string
}

interface VaultHealthReport {
  total_docs: number
  total_words: number
  estimated_tokens: number
  by_partition: Record<string, number>
  by_kind: Record<string, number>
  broken_links: number
  orphan_docs: number
  missing_frontmatter: number
  issues: VaultHealthIssue[]
}

interface PreambleResponse {
  markdown: string
  estimated_tokens: number
  included_docs: number
  conditional_entries: number
}

type Tab = 'docs' | 'preamble' | 'health'

const KINDS = ['rule', 'spec', 'decision', 'standard', 'research', 'lesson', 'journal', 'overview', 'note']

function partitionBadge(p: string): string {
  if (p === 'shared') return 'bg-sky-100 text-sky-800 dark:bg-sky-900/40 dark:text-sky-300'
  if (p === 'project') return 'bg-violet-100 text-violet-800 dark:bg-violet-900/40 dark:text-violet-300'
  return 'bg-gray-100 text-gray-700 dark:bg-gray-800 dark:text-gray-300'
}

export function KnowledgeVault({ active = true }: { active?: boolean }) {
  const [tab, setTab] = useState<Tab>('docs')
  const [notebooks, setNotebooks] = useState<Notebook[]>([])
  const [activeNotebook, setActiveNotebook] = useState<string>('')
  const [partFilter, setPartFilter] = useState<'all' | 'user' | 'project' | 'shared'>('all')
  const [docs, setDocs] = useState<VaultDocSummary[]>([])
  const [loading, setLoading] = useState(false)
  const [notice, setNotice] = useState<{ kind: 'ok' | 'err'; text: string } | null>(null)

  // Editor state
  const [editing, setEditing] = useState<{
    partition: 'user' | 'project' | 'shared'
    rel_path: string
    title: string
    kind: string
    status: string
    tags: string
    read_if: string
    body: string
  }>({
    partition: 'user',
    rel_path: 'rules/new-rule.md',
    title: '',
    kind: 'rule',
    status: 'active',
    tags: '',
    read_if: '',
    body: '',
  })
  const [saving, setSaving] = useState(false)

  // Preamble & health state
  const [preamble, setPreamble] = useState<PreambleResponse | null>(null)
  const [health, setHealth] = useState<VaultHealthReport | null>(null)
  const [copied, setCopied] = useState(false)

  const flash = useCallback((kind: 'ok' | 'err', text: string) => {
    setNotice({ kind, text })
    window.setTimeout(() => setNotice((c) => (c?.text === text ? null : c)), 4500)
  }, [])

  const refresh = useCallback(async () => {
    setLoading(true)
    try {
      const nbs = await invoke<Notebook[]>('knowledge_list_notebooks')
      setNotebooks(nbs)
      const nbId = activeNotebook || undefined
      const list = await invoke<VaultDocSummary[]>('knowledge_list_docs', {
        notebook_id: nbId ?? null,
        partition: partFilter === 'all' ? null : partFilter,
      })
      setDocs(list)
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    } finally {
      setLoading(false)
    }
  }, [activeNotebook, partFilter, flash])

  const loadPreamble = useCallback(async () => {
    try {
      const res = await invoke<PreambleResponse>('knowledge_build_preamble', {
        notebook_id: activeNotebook || null,
      })
      setPreamble(res)
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    }
  }, [activeNotebook, flash])

  const loadHealth = useCallback(async () => {
    try {
      const res = await invoke<VaultHealthReport>('knowledge_vault_health', {
        notebook_id: activeNotebook || null,
      })
      setHealth(res)
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    }
  }, [activeNotebook, flash])

  useEffect(() => {
    if (!active) return
    void refresh()
  }, [active, refresh])

  useEffect(() => {
    if (!active) return
    if (tab === 'preamble') void loadPreamble()
    if (tab === 'health') void loadHealth()
  }, [active, tab, loadPreamble, loadHealth])

  useEffect(() => {
    let unlisten: (() => void) | undefined
    void listen('knowledge-vault-updated', () => {
      void refresh()
      if (tab === 'preamble') void loadPreamble()
      if (tab === 'health') void loadHealth()
    }).then((fn) => {
      unlisten = fn
    })
    return () => unlisten?.()
  }, [refresh, loadPreamble, loadHealth, tab])

  async function addNotebook() {
    const picked = await open({ directory: true, title: 'Select Project Folder for Notebook' })
    if (typeof picked !== 'string' || !picked) return
    const name = picked.split(/[\\/]/).filter(Boolean).pop() || 'notebook'
    try {
      const nb = await invoke<Notebook>('knowledge_add_notebook', { name, root_path: picked })
      setActiveNotebook(nb.id)
      flash('ok', `Added notebook "${nb.name}"`)
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    }
  }

  async function openDoc(summary: VaultDocSummary) {
    try {
      const doc = await invoke<VaultDoc>('knowledge_read_doc', {
        notebook_id: summary.partition === 'user' ? null : activeNotebook || null,
        partition: summary.partition,
        rel_path: summary.rel_path,
      })
      setEditing({
        partition: doc.summary.partition,
        rel_path: doc.summary.rel_path,
        title: doc.summary.title,
        kind: doc.summary.kind,
        status: doc.summary.status,
        tags: doc.summary.tags.join(', '),
        read_if: doc.summary.read_if ?? '',
        body: doc.body,
      })
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    }
  }

  async function saveDoc() {
    if (!editing.rel_path.trim() || !editing.title.trim()) {
      flash('err', 'Path and title are required.')
      return
    }
    setSaving(true)
    try {
      await invoke('knowledge_save_doc', {
        input: {
          notebook_id: editing.partition === 'user' ? null : activeNotebook || null,
          partition: editing.partition,
          rel_path: editing.rel_path.trim(),
          title: editing.title.trim(),
          kind: editing.kind,
          status: editing.status,
          tags: editing.tags.split(',').map((t) => t.trim()).filter(Boolean),
          read_if: editing.read_if.trim() || null,
          body: editing.body,
        },
      })
      flash('ok', `Saved ${editing.partition}:${editing.rel_path}`)
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    } finally {
      setSaving(false)
    }
  }

  async function openDaily() {
    const partition: 'user' | 'project' | 'shared' = activeNotebook ? 'project' : 'user'
    try {
      const doc = await invoke<VaultDoc>('knowledge_open_daily', {
        notebook_id: partition === 'user' ? null : activeNotebook,
        partition,
      })
      setEditing({
        partition: doc.summary.partition,
        rel_path: doc.summary.rel_path,
        title: doc.summary.title,
        kind: doc.summary.kind,
        status: doc.summary.status,
        tags: doc.summary.tags.join(', '),
        read_if: doc.summary.read_if ?? '',
        body: doc.body,
      })
      setTab('docs')
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    }
  }

  async function deleteDoc(summary: VaultDocSummary) {
    try {
      await invoke('knowledge_delete_doc', {
        notebook_id: summary.partition === 'user' ? null : activeNotebook || null,
        partition: summary.partition,
        rel_path: summary.rel_path,
      })
      flash('ok', `Deleted ${summary.rel_path}`)
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    }
  }

  return (
    <div className="flex flex-1 flex-col overflow-hidden">
      {/* Header matching HiveDock surface + page gutter */}
      <header
        className="flex flex-wrap items-center justify-between gap-3 border-b border-gray-200 bg-white py-3.5 dark:border-gray-800 dark:bg-gray-900"
        style={{ paddingInline: 'var(--app-page-gutter)' }}
      >
        <div className="flex items-center gap-3">
          <div className="flex h-9 w-9 items-center justify-center rounded-xl bg-violet-100 text-violet-700 dark:bg-violet-900/40 dark:text-violet-300">
            <BookOpen className="h-5 w-5" />
          </div>
          <div>
            <h1 className="text-base font-semibold text-gray-900 dark:text-gray-100">
              Knowledge Vault
            </h1>
            <p className="text-xs text-gray-500 dark:text-gray-400">
              Partitioned Markdown docs (user / project / shared) · Project notebooks · Deterministic agent preamble
            </p>
          </div>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <select
            value={activeNotebook}
            onChange={(e) => setActiveNotebook(e.target.value)}
            className="rounded-lg border border-gray-300 bg-white px-2.5 py-1.5 text-xs text-gray-800 dark:border-gray-700 dark:bg-gray-800 dark:text-gray-100"
          >
            <option value="">Personal Vault Only (user)</option>
            {notebooks.map((nb) => (
              <option key={nb.id} value={nb.id}>
                {nb.name} ({nb.doc_count})
              </option>
            ))}
          </select>
          <button
            type="button"
            onClick={() => void addNotebook()}
            className="inline-flex items-center gap-1.5 rounded-lg border border-gray-300 bg-white px-3 py-1.5 text-xs font-medium text-gray-700 hover:bg-gray-50 dark:border-gray-700 dark:bg-gray-800 dark:text-gray-200 dark:hover:bg-gray-700"
          >
            <FolderOpen className="h-3.5 w-3.5" />
            Attach Notebook
          </button>
          <button
            type="button"
            onClick={() => void openDaily()}
            className="inline-flex items-center gap-1.5 rounded-lg bg-violet-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-violet-500"
          >
            <CalendarDays className="h-3.5 w-3.5" />
            Daily Log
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

      {/* Tabs */}
      <div
        className="flex items-center gap-1 border-b border-gray-200 pt-2 dark:border-gray-800"
        style={{ paddingInline: 'var(--app-page-gutter)' }}
      >
        {([
          { id: 'docs', label: `Documents (${docs.length})`, icon: FileText },
          { id: 'preamble', label: 'Agent Preamble', icon: Sparkles },
          { id: 'health', label: 'Vault Health', icon: HeartPulse },
        ] as const).map((t) => (
          <button
            key={t.id}
            type="button"
            onClick={() => setTab(t.id)}
            className={`inline-flex items-center gap-1.5 border-b-2 px-3 py-2 text-xs font-medium transition ${
              tab === t.id
                ? 'border-violet-600 text-violet-700 dark:border-violet-400 dark:text-violet-300'
                : 'border-transparent text-gray-500 hover:text-gray-800 dark:text-gray-400 dark:hover:text-gray-200'
            }`}
          >
            <t.icon className="h-3.5 w-3.5" />
            {t.label}
          </button>
        ))}
        {loading && <Loader2 className="ml-auto h-3.5 w-3.5 animate-spin text-gray-400" />}
      </div>

      <div className="flex-1 overflow-hidden py-4" style={{ paddingInline: 'var(--app-page-gutter)' }}>
        {tab === 'docs' && (
          <div className="grid h-full gap-4 lg:grid-cols-[320px_1fr]">
            {/* Doc List */}
            <div className="flex min-h-0 flex-col rounded-xl border border-gray-200 bg-white dark:border-gray-800 dark:bg-gray-900">
              <div className="flex items-center gap-1 border-b border-gray-200 p-2 dark:border-gray-800">
                {(['all', 'user', 'project', 'shared'] as const).map((p) => (
                  <button
                    key={p}
                    type="button"
                    onClick={() => setPartFilter(p)}
                    className={`rounded-md px-2 py-1 text-[11px] font-medium capitalize transition ${
                      partFilter === p
                        ? 'bg-violet-100 text-violet-800 dark:bg-violet-900/40 dark:text-violet-200'
                        : 'text-gray-500 hover:bg-gray-100 dark:text-gray-400 dark:hover:bg-gray-800'
                    }`}
                  >
                    {p}
                  </button>
                ))}
                <button
                  type="button"
                  onClick={() =>
                    setEditing({
                      partition: activeNotebook ? 'shared' : 'user',
                      rel_path: 'decisions/new-decision.md',
                      title: '',
                      kind: 'decision',
                      status: 'active',
                      tags: '',
                      read_if: '',
                      body: '## Context\n\n## Decision\n\n## Consequences\n',
                    })
                  }
                  className="ml-auto rounded-md p-1 text-gray-500 hover:bg-gray-100 dark:hover:bg-gray-800"
                  title="New doc"
                >
                  <Plus className="h-3.5 w-3.5" />
                </button>
              </div>
              <div className="flex-1 space-y-1 overflow-y-auto p-2">
                {docs.map((doc) => (
                  <div
                    key={doc.id}
                    className="group flex items-start justify-between gap-2 rounded-lg border border-transparent px-2.5 py-2 hover:border-gray-200 hover:bg-gray-50 dark:hover:border-gray-700 dark:hover:bg-gray-800/60"
                  >
                    <button
                      type="button"
                      onClick={() => void openDoc(doc)}
                      className="min-w-0 flex-1 text-left"
                    >
                      <div className="flex items-center gap-1.5">
                        <span className={`rounded px-1.5 py-0.5 text-[9px] font-medium uppercase ${partitionBadge(doc.partition)}`}>
                          {doc.partition}
                        </span>
                        <span className="truncate text-xs font-medium text-gray-900 dark:text-gray-100">
                          {doc.title}
                        </span>
                      </div>
                      <p className="mt-0.5 truncate font-mono text-[10px] text-gray-400">
                        {doc.rel_path} · {doc.kind} · {doc.words}w
                      </p>
                    </button>
                    <button
                      type="button"
                      onClick={() => void deleteDoc(doc)}
                      className="hidden rounded p-1 text-gray-400 hover:text-red-500 group-hover:block"
                      title="Delete"
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </button>
                  </div>
                ))}
              </div>
            </div>

            {/* Markdown Editor */}
            <div className="flex min-h-0 flex-col rounded-xl border border-gray-200 bg-white dark:border-gray-800 dark:bg-gray-900">
              <div className="grid gap-2 border-b border-gray-200 p-3 dark:border-gray-800 sm:grid-cols-4">
                <input
                  value={editing.title}
                  onChange={(e) => setEditing((v) => ({ ...v, title: e.target.value }))}
                  placeholder="Document title"
                  className="rounded-lg border border-gray-300 bg-white px-2.5 py-1.5 text-xs dark:border-gray-700 dark:bg-gray-950 sm:col-span-2"
                />
                <select
                  value={editing.partition}
                  onChange={(e) =>
                    setEditing((v) => ({ ...v, partition: e.target.value as 'user' | 'project' | 'shared' }))
                  }
                  className="rounded-lg border border-gray-300 bg-white px-2 py-1.5 text-xs dark:border-gray-700 dark:bg-gray-950"
                >
                  <option value="user">user (global)</option>
                  <option value="project" disabled={!activeNotebook}>project (private)</option>
                  <option value="shared" disabled={!activeNotebook}>shared (repo)</option>
                </select>
                <select
                  value={editing.kind}
                  onChange={(e) => setEditing((v) => ({ ...v, kind: e.target.value }))}
                  className="rounded-lg border border-gray-300 bg-white px-2 py-1.5 text-xs dark:border-gray-700 dark:bg-gray-950"
                >
                  {KINDS.map((k) => (
                    <option key={k} value={k}>{k}</option>
                  ))}
                </select>
                <input
                  value={editing.rel_path}
                  onChange={(e) => setEditing((v) => ({ ...v, rel_path: e.target.value }))}
                  placeholder="rules/example.md"
                  className="rounded-lg border border-gray-300 bg-white px-2.5 py-1.5 font-mono text-xs dark:border-gray-700 dark:bg-gray-950 sm:col-span-2"
                />
                <input
                  value={editing.read_if}
                  onChange={(e) => setEditing((v) => ({ ...v, read_if: e.target.value }))}
                  placeholder="read_if: e.g. editing auth middleware"
                  className="rounded-lg border border-gray-300 bg-white px-2.5 py-1.5 text-xs dark:border-gray-700 dark:bg-gray-950 sm:col-span-2"
                />
              </div>
              <textarea
                value={editing.body}
                onChange={(e) => setEditing((v) => ({ ...v, body: e.target.value }))}
                placeholder="Write Markdown documentation. Link other notes with [[Note Title]]..."
                className="flex-1 resize-none bg-transparent p-3.5 font-mono text-xs leading-relaxed text-gray-800 focus:outline-none dark:text-gray-200"
              />
              <div className="flex items-center justify-between border-t border-gray-200 px-3.5 py-2.5 dark:border-gray-800">
                <input
                  value={editing.tags}
                  onChange={(e) => setEditing((v) => ({ ...v, tags: e.target.value }))}
                  placeholder="tags, comma, separated"
                  className="w-64 rounded-md border border-gray-300 bg-white px-2 py-1 text-xs dark:border-gray-700 dark:bg-gray-950"
                />
                <button
                  type="button"
                  onClick={() => void saveDoc()}
                  disabled={saving}
                  className="inline-flex items-center gap-1.5 rounded-lg bg-violet-600 px-3.5 py-1.5 text-xs font-medium text-white hover:bg-violet-500 disabled:opacity-50"
                >
                  {saving ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Save className="h-3.5 w-3.5" />}
                  Save Markdown
                </button>
              </div>
            </div>
          </div>
        )}

        {tab === 'preamble' && (
          <div className="mx-auto flex h-full max-w-4xl flex-col rounded-xl border border-gray-200 bg-white dark:border-gray-800 dark:bg-gray-900">
            <div className="flex items-center justify-between border-b border-gray-200 px-4 py-3 dark:border-gray-800">
              <div>
                <h2 className="text-sm font-semibold text-gray-900 dark:text-gray-100">
                  Deterministic Session Preamble
                </h2>
                <p className="text-[11px] text-gray-500">
                  {preamble
                    ? `${preamble.included_docs} inlined · ${preamble.conditional_entries} read_if entries · ~${preamble.estimated_tokens} tokens · GET /knowledge/preamble`
                    : 'Generating...'}
                </p>
              </div>
              <button
                type="button"
                onClick={() => {
                  if (!preamble?.markdown) return
                  void navigator.clipboard.writeText(preamble.markdown)
                  setCopied(true)
                  window.setTimeout(() => setCopied(false), 1800)
                }}
                className="inline-flex items-center gap-1.5 rounded-lg border border-gray-300 px-3 py-1.5 text-xs font-medium hover:bg-gray-50 dark:border-gray-700 dark:hover:bg-gray-800"
              >
                {copied ? <Check className="h-3.5 w-3.5 text-emerald-500" /> : <Copy className="h-3.5 w-3.5" />}
                {copied ? 'Copied' : 'Copy'}
              </button>
            </div>
            <pre className="flex-1 overflow-auto whitespace-pre-wrap p-4 font-mono text-xs leading-relaxed text-gray-800 dark:text-gray-200">
              {preamble?.markdown || ''}
            </pre>
          </div>
        )}

        {tab === 'health' && health && (
          <div className="mx-auto max-w-4xl space-y-4 overflow-y-auto">
            <div className="grid grid-cols-2 gap-3 sm:grid-cols-4">
              {[
                { label: 'Total Docs', value: health.total_docs },
                { label: 'Total Tokens', value: health.estimated_tokens },
                { label: 'Broken [[Links]]', value: health.broken_links },
                { label: 'Orphan Notes', value: health.orphan_docs },
              ].map((k) => (
                <div key={k.label} className="rounded-xl border border-gray-200 bg-white px-3.5 py-3 dark:border-gray-800 dark:bg-gray-900">
                  <p className="text-[11px] text-gray-500">{k.label}</p>
                  <p className="text-lg font-semibold text-gray-900 dark:text-gray-100">{k.value}</p>
                </div>
              ))}
            </div>
            <div className="rounded-xl border border-gray-200 bg-white p-4 dark:border-gray-800 dark:bg-gray-900">
              <h3 className="mb-2 text-sm font-semibold text-gray-900 dark:text-gray-100">
                Audit Issues ({health.issues.length})
              </h3>
              {health.issues.length === 0 ? (
                <p className="text-xs text-emerald-600 dark:text-emerald-400">
                  Vault is clean — zero broken wikilinks or orphan documents.
                </p>
              ) : (
                <div className="space-y-1.5">
                  {health.issues.map((issue, idx) => (
                    <div key={idx} className="flex items-start gap-2 rounded-lg border border-gray-200 px-3 py-2 text-xs dark:border-gray-800">
                      <AlertTriangle
                        className={`mt-0.5 h-3.5 w-3.5 shrink-0 ${
                          issue.severity === 'error' ? 'text-red-500' : issue.severity === 'warn' ? 'text-amber-500' : 'text-sky-500'
                        }`}
                      />
                      <div className="min-w-0">
                        <span className="font-mono text-[10px] text-gray-500">{issue.doc_id}</span>
                        <p className="text-gray-800 dark:text-gray-200">{issue.message}</p>
                      </div>
                    </div>
                  ))}
                </div>
              )}
            </div>
          </div>
        )}
      </div>
    </div>
  )
}
