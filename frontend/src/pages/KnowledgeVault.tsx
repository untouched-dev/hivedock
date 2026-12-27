import { useCallback, useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import {
  AlertTriangle,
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
  if (p === 'shared') return 'bg-sky-500/15 text-sky-700 dark:text-sky-300'
  if (p === 'project') return 'bg-[var(--app-accent-soft)] text-[var(--app-accent)]'
  return 'bg-[var(--app-layer)] text-[var(--app-secondary)]'
}

export function KnowledgeVault({ active = true }: { active?: boolean }) {
  const { t } = useTranslation()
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
    const picked = await open({ directory: true, title: t('hubPages.knowledgeVault.selectNotebookTitle') })
    if (typeof picked !== 'string' || !picked) return
    const name = picked.split(/[\\/]/).filter(Boolean).pop() || 'notebook'
    try {
      const nb = await invoke<Notebook>('knowledge_add_notebook', { name, root_path: picked })
      setActiveNotebook(nb.id)
      flash('ok', t('hubPages.knowledgeVault.notebookAdded', { name: nb.name }))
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
      flash('err', t('hubPages.knowledgeVault.missingFields'))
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
          tags: editing.tags.split(',').map((tItem) => tItem.trim()).filter(Boolean),
          read_if: editing.read_if.trim() || null,
          body: editing.body,
        },
      })
      flash('ok', t('hubPages.knowledgeVault.savedMsg', { partition: editing.partition, path: editing.rel_path }))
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
      flash('ok', t('hubPages.knowledgeVault.deletedMsg', { path: summary.rel_path }))
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    }
  }

  const inputClass =
    'rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2.5 py-1.5 text-xs text-[var(--app-text)] placeholder:text-[var(--app-tertiary)] focus:border-[var(--app-accent)] focus:outline-none'

  return (
    <div className="flex h-full flex-col overflow-hidden bg-[var(--app-canvas)]">
      <header className="fluent-page-header flex flex-wrap items-center justify-between gap-3 border-b border-[var(--app-stroke)] bg-[var(--app-surface)] px-[var(--app-page-gutter)] py-4">
        <div>
          <h1 className="text-[var(--app-text)]">{t('hubPages.knowledgeVault.title')}</h1>
          <p className="mt-0.5 text-xs text-[var(--app-secondary)]">
            {t('hubPages.knowledgeVault.subtitle')}
          </p>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <select
            value={activeNotebook}
            onChange={(e) => setActiveNotebook(e.target.value)}
            className={inputClass}
          >
            <option value="">{t('hubPages.knowledgeVault.personalOnly')}</option>
            {notebooks.map((nb) => (
              <option key={nb.id} value={nb.id}>
                {nb.name} ({nb.doc_count})
              </option>
            ))}
          </select>
          <button
            type="button"
            onClick={() => void addNotebook()}
            className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] px-3 py-1.5 text-xs font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)]"
          >
            <FolderOpen className="h-3.5 w-3.5" />
            {t('hubPages.knowledgeVault.attachNotebook')}
          </button>
          <button
            type="button"
            onClick={() => void openDaily()}
            className="inline-flex items-center gap-1.5 rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700"
          >
            <CalendarDays className="h-3.5 w-3.5" />
            {t('hubPages.knowledgeVault.dailyLog')}
          </button>
        </div>
      </header>

      {notice && (
        <div
          className={`mx-[var(--app-page-gutter)] mt-3 rounded-lg border px-3 py-2 text-xs ${
            notice.kind === 'ok'
              ? 'border-emerald-500/30 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300'
              : 'border-red-500/30 bg-red-500/10 text-red-700 dark:text-red-300'
          }`}
        >
          {notice.text}
        </div>
      )}

      {/* Tabs */}
      <div className="flex items-center gap-1 border-b border-[var(--app-stroke)] px-[var(--app-page-gutter)] pt-2">
        {([
          { id: 'docs', label: t('hubPages.knowledgeVault.tabDocs', { count: docs.length }), icon: FileText },
          { id: 'preamble', label: t('hubPages.knowledgeVault.tabPreamble'), icon: Sparkles },
          { id: 'health', label: t('hubPages.knowledgeVault.tabHealth'), icon: HeartPulse },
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
        {loading && <Loader2 className="ml-auto h-3.5 w-3.5 animate-spin text-[var(--app-secondary)]" />}
      </div>

      <div className="flex-1 overflow-hidden px-[var(--app-page-gutter)] py-4">
        {tab === 'docs' && (
          <div className="grid h-full gap-4 lg:grid-cols-[320px_1fr]">
            {/* Doc List */}
            <div className="flex min-h-0 flex-col rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)]">
              <div className="flex items-center gap-1 border-b border-[var(--app-stroke)] p-2">
                {(['all', 'user', 'project', 'shared'] as const).map((p) => (
                  <button
                    key={p}
                    type="button"
                    onClick={() => setPartFilter(p)}
                    className={`rounded-md px-2 py-1 text-[11px] font-medium capitalize transition ${
                      partFilter === p
                        ? 'bg-[var(--app-accent-soft)] text-[var(--app-accent)]'
                        : 'text-[var(--app-secondary)] hover:bg-[var(--app-hover)]'
                    }`}
                  >
                    {p === 'all' ? t('hubPages.knowledgeVault.filterAll') : p}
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
                  className="ml-auto rounded-md p-1 text-[var(--app-secondary)] hover:bg-[var(--app-hover)]"
                  title={t('hubPages.knowledgeVault.newDoc')}
                >
                  <Plus className="h-3.5 w-3.5" />
                </button>
              </div>
              <div className="flex-1 space-y-1 overflow-y-auto p-2">
                {docs.map((doc) => (
                  <div
                    key={doc.id}
                    className="group flex items-start justify-between gap-2 rounded-lg border border-transparent px-2.5 py-2 hover:border-[var(--app-stroke)] hover:bg-[var(--app-layer)]"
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
                        <span className="truncate text-xs font-medium text-[var(--app-text)]">
                          {doc.title}
                        </span>
                      </div>
                      <p className="mt-0.5 truncate font-mono text-[10px] text-[var(--app-secondary)]">
                        {doc.rel_path} · {doc.kind} · {doc.words}w
                      </p>
                    </button>
                    <button
                      type="button"
                      onClick={() => void deleteDoc(doc)}
                      className="hidden rounded p-1 text-[var(--app-secondary)] hover:text-red-500 group-hover:block"
                      title={t('common.delete')}
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </button>
                  </div>
                ))}
              </div>
            </div>

            {/* Markdown Editor */}
            <div className="flex min-h-0 flex-col rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)]">
              <div className="grid gap-2 border-b border-[var(--app-stroke)] p-3 sm:grid-cols-4">
                <input
                  value={editing.title}
                  onChange={(e) => setEditing((v) => ({ ...v, title: e.target.value }))}
                  placeholder={t('hubPages.knowledgeVault.titlePlaceholder')}
                  className={`sm:col-span-2 ${inputClass}`}
                />
                <select
                  value={editing.partition}
                  onChange={(e) =>
                    setEditing((v) => ({ ...v, partition: e.target.value as 'user' | 'project' | 'shared' }))
                  }
                  className={inputClass}
                >
                  <option value="user">{t('hubPages.knowledgeVault.partUser')}</option>
                  <option value="project" disabled={!activeNotebook}>{t('hubPages.knowledgeVault.partProject')}</option>
                  <option value="shared" disabled={!activeNotebook}>{t('hubPages.knowledgeVault.partShared')}</option>
                </select>
                <select
                  value={editing.kind}
                  onChange={(e) => setEditing((v) => ({ ...v, kind: e.target.value }))}
                  className={inputClass}
                >
                  {KINDS.map((k) => (
                    <option key={k} value={k}>{k}</option>
                  ))}
                </select>
                <input
                  value={editing.rel_path}
                  onChange={(e) => setEditing((v) => ({ ...v, rel_path: e.target.value }))}
                  placeholder={t('hubPages.knowledgeVault.pathPlaceholder')}
                  className={`font-mono sm:col-span-2 ${inputClass}`}
                />
                <input
                  value={editing.read_if}
                  onChange={(e) => setEditing((v) => ({ ...v, read_if: e.target.value }))}
                  placeholder={t('hubPages.knowledgeVault.readIfPlaceholder')}
                  className={`sm:col-span-2 ${inputClass}`}
                />
              </div>
              <textarea
                value={editing.body}
                onChange={(e) => setEditing((v) => ({ ...v, body: e.target.value }))}
                placeholder={t('hubPages.knowledgeVault.bodyPlaceholder')}
                className="flex-1 resize-none bg-transparent p-3.5 font-mono text-xs leading-relaxed text-[var(--app-text)] placeholder:text-[var(--app-tertiary)] focus:outline-none"
              />
              <div className="flex items-center justify-between border-t border-[var(--app-stroke)] px-3.5 py-2.5">
                <input
                  value={editing.tags}
                  onChange={(e) => setEditing((v) => ({ ...v, tags: e.target.value }))}
                  placeholder={t('hubPages.knowledgeVault.tagsPlaceholder')}
                  className={`w-64 py-1 ${inputClass}`}
                />
                <button
                  type="button"
                  onClick={() => void saveDoc()}
                  disabled={saving}
                  className="inline-flex items-center gap-1.5 rounded-lg bg-blue-600 px-3.5 py-1.5 text-xs font-medium text-white hover:bg-blue-700 disabled:opacity-50"
                >
                  {saving ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Save className="h-3.5 w-3.5" />}
                  {t('hubPages.knowledgeVault.saveMarkdown')}
                </button>
              </div>
            </div>
          </div>
        )}

        {tab === 'preamble' && (
          <div className="mx-auto flex h-full max-w-4xl flex-col rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)]">
            <div className="flex items-center justify-between border-b border-[var(--app-stroke)] px-4 py-3">
              <div>
                <h2 className="text-sm font-semibold text-[var(--app-text)]">
                  {t('hubPages.knowledgeVault.preambleTitle')}
                </h2>
                <p className="text-[11px] text-[var(--app-secondary)]">
                  {preamble
                    ? t('hubPages.knowledgeVault.preambleMeta', {
                        docs: preamble.included_docs,
                        entries: preamble.conditional_entries,
                        tokens: preamble.estimated_tokens,
                      })
                    : t('hubPages.knowledgeVault.generating')}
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
                className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] px-3 py-1.5 text-xs font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)]"
              >
                {copied ? <Check className="h-3.5 w-3.5 text-emerald-500" /> : <Copy className="h-3.5 w-3.5" />}
                {copied ? t('common.copied') : t('common.copy')}
              </button>
            </div>
            <pre className="flex-1 overflow-auto whitespace-pre-wrap p-4 font-mono text-xs leading-relaxed text-[var(--app-text)]">
              {preamble?.markdown || ''}
            </pre>
          </div>
        )}

        {tab === 'health' && health && (
          <div className="mx-auto max-w-4xl space-y-4 overflow-y-auto">
            <div className="grid grid-cols-2 gap-3 sm:grid-cols-4">
              {[
                { label: t('hubPages.knowledgeVault.kpiTotalDocs'), value: health.total_docs },
                { label: t('hubPages.knowledgeVault.kpiTotalTokens'), value: health.estimated_tokens },
                { label: t('hubPages.knowledgeVault.kpiBrokenLinks'), value: health.broken_links },
                { label: t('hubPages.knowledgeVault.kpiOrphans'), value: health.orphan_docs },
              ].map((k) => (
                <div key={k.label} className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] px-3.5 py-3">
                  <p className="text-[11px] text-[var(--app-secondary)]">{k.label}</p>
                  <p className="text-lg font-semibold text-[var(--app-text)]">{k.value}</p>
                </div>
              ))}
            </div>
            <div className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
              <h3 className="mb-2 text-sm font-semibold text-[var(--app-text)]">
                {t('hubPages.knowledgeVault.auditIssues', { count: health.issues.length })}
              </h3>
              {health.issues.length === 0 ? (
                <p className="text-xs text-emerald-600 dark:text-emerald-400">
                  {t('hubPages.knowledgeVault.vaultClean')}
                </p>
              ) : (
                <div className="space-y-1.5">
                  {health.issues.map((issue, idx) => (
                    <div key={idx} className="flex items-start gap-2 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] px-3 py-2 text-xs">
                      <AlertTriangle
                        className={`mt-0.5 h-3.5 w-3.5 shrink-0 ${
                          issue.severity === 'error' ? 'text-red-500' : issue.severity === 'warn' ? 'text-amber-500' : 'text-sky-500'
                        }`}
                      />
                      <div className="min-w-0">
                        <span className="font-mono text-[10px] text-[var(--app-secondary)]">{issue.doc_id}</span>
                        <p className="text-[var(--app-text)]">{issue.message}</p>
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
