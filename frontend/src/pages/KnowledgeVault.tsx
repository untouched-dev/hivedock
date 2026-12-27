import { useCallback, useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import {
  AlertTriangle,
  Brain,
  CalendarDays,
  Check,
  Copy,
  FileText,
  FolderOpen,
  GitBranch,
  GitCommitHorizontal,
  GitMerge,
  HeartPulse,
  Import,
  Loader2,
  Moon,
  Plus,
  Save,
  Search,
  Sparkles,
  ThumbsDown,
  ThumbsUp,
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

interface VaultBranch {
  name: string
  head_hash?: string | null
  is_current: boolean
}

interface VaultCommit {
  hash: string
  branch: string
  parent_hash?: string | null
  message: string
  author: string
  doc_count: number
  created_at: string
}

interface VaultMergeReport {
  merged_commit?: VaultCommit | null
  applied_changes: number
  conflicts: string[]
}

interface HippoMemory {
  id: string
  content: string
  kind: string
  scope: string
  project?: string | null
  agent_id?: string | null
  tags: string[]
  strength: number
  access_count: number
  good_outcomes: number
  bad_outcomes: number
  pinned: boolean
  status: string
  source: string
  updated_at: string
}

interface RecallHit {
  memory: HippoMemory
  score: number
  lexical_score: number
  decay_factor: number
  outcome_factor: number
  why: string
}

interface SleepReport {
  decayed: number
  archived: number
  promoted_rules: number
  merged_duplicates: number
}

type Tab = 'docs' | 'preamble' | 'health' | 'versioning' | 'hippo'

const KINDS = ['rule', 'spec', 'decision', 'standard', 'research', 'lesson', 'journal', 'overview', 'note']
const HIPPO_KINDS = ['explicit_rule', 'confirmed_practice', 'observation', 'derived_fact'] as const
const HIPPO_SCOPES = ['global', 'project', 'agent'] as const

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

  // Dolt versioning state
  const [branches, setBranches] = useState<VaultBranch[]>([])
  const [commits, setCommits] = useState<VaultCommit[]>([])
  const [newBranchName, setNewBranchName] = useState('')
  const [commitMsg, setCommitMsg] = useState('')
  const [versionBusy, setVersionBusy] = useState(false)

  // Hippo memory state
  const [hippoQuery, setHippoQuery] = useState('')
  const [hippoHits, setHippoHits] = useState<RecallHit[]>([])
  const [hippoContent, setHippoContent] = useState('')
  const [hippoKind, setHippoKind] = useState<string>('explicit_rule')
  const [hippoScope, setHippoScope] = useState<string>('global')
  const [hippoTags, setHippoTags] = useState('')
  const [hippoPinned, setHippoPinned] = useState(false)
  const [hippoBusy, setHippoBusy] = useState(false)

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

  const loadVersioning = useCallback(async () => {
    try {
      const [br, log] = await Promise.all([
        invoke<VaultBranch[]>('vault_branches'),
        invoke<VaultCommit[]>('vault_log', { branch: null, limit: 30 }),
      ])
      setBranches(br)
      setCommits(log)
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    }
  }, [flash])

  const runRecall = useCallback(async (q: string) => {
    setHippoBusy(true)
    try {
      const hits = await invoke<RecallHit[]>('hippo_recall', {
        query: q,
        agent_id: null,
        project: null,
        top_k: 20,
        include_archived: false,
      })
      setHippoHits(hits)
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    } finally {
      setHippoBusy(false)
    }
  }, [flash])

  useEffect(() => {
    if (!active) return
    void refresh()
  }, [active, refresh])

  useEffect(() => {
    if (!active) return
    if (tab === 'preamble') void loadPreamble()
    if (tab === 'health') void loadHealth()
    if (tab === 'versioning') void loadVersioning()
    if (tab === 'hippo') void runRecall(hippoQuery)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [active, tab, loadPreamble, loadHealth, loadVersioning])

  useEffect(() => {
    let unVault: (() => void) | undefined
    let unHist: (() => void) | undefined
    let unHippo: (() => void) | undefined
    void listen('knowledge-vault-updated', () => {
      void refresh()
      if (tab === 'preamble') void loadPreamble()
      if (tab === 'health') void loadHealth()
    }).then((fn) => { unVault = fn })
    void listen('vault-history-updated', () => {
      if (tab === 'versioning') void loadVersioning()
    }).then((fn) => { unHist = fn })
    void listen('hippo-memory-updated', () => {
      if (tab === 'hippo') void runRecall(hippoQuery)
    }).then((fn) => { unHippo = fn })
    return () => {
      unVault?.()
      unHist?.()
      unHippo?.()
    }
  }, [refresh, loadPreamble, loadHealth, loadVersioning, runRecall, hippoQuery, tab])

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

  async function importAgentFiles() {
    const picked = await open({ directory: true, title: t('hubPages.knowledgeVault.importRepoTitle') })
    if (typeof picked !== 'string' || !picked) return
    try {
      const imported = await invoke<string[]>('knowledge_import_agent_files', {
        notebook_id: activeNotebook || null,
        repo_path: picked,
      })
      await refresh()
      flash('ok', t('hubPages.knowledgeVault.importedMsg', { count: imported.length }))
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

  async function createBranch() {
    const name = newBranchName.trim()
    if (!name) return
    setVersionBusy(true)
    try {
      await invoke('vault_create_branch', { name, from_branch: null })
      setNewBranchName('')
      await loadVersioning()
      flash('ok', t('hubPages.knowledgeVault.branchCreated', { name }))
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    } finally {
      setVersionBusy(false)
    }
  }

  async function checkoutBranch(name: string) {
    setVersionBusy(true)
    try {
      await invoke('vault_checkout_branch', { name })
      await loadVersioning()
      await refresh()
      flash('ok', t('hubPages.knowledgeVault.branchCheckedOut', { name }))
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    } finally {
      setVersionBusy(false)
    }
  }

  async function mergeBranch(source: string) {
    setVersionBusy(true)
    try {
      const report = await invoke<VaultMergeReport>('vault_merge', {
        source_branch: source,
        strategy: 'abort',
      })
      await loadVersioning()
      await refresh()
      flash(
        report.conflicts.length > 0 ? 'err' : 'ok',
        t('hubPages.knowledgeVault.mergeResult', {
          branch: source,
          changes: report.applied_changes,
          conflicts: report.conflicts.length,
        }),
      )
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    } finally {
      setVersionBusy(false)
    }
  }

  async function commitVault() {
    const msg = commitMsg.trim()
    if (!msg) return
    setVersionBusy(true)
    try {
      const c = await invoke<VaultCommit>('vault_commit', { message: msg, author: null })
      setCommitMsg('')
      await loadVersioning()
      flash('ok', t('hubPages.knowledgeVault.commitCreated', { hash: c.hash.slice(0, 8) }))
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    } finally {
      setVersionBusy(false)
    }
  }

  async function rememberHippo() {
    const text = hippoContent.trim()
    if (!text) return
    setHippoBusy(true)
    try {
      await invoke('hippo_remember', {
        input: {
          content: text,
          kind: hippoKind,
          scope: hippoScope,
          tags: hippoTags.split(',').map((s) => s.trim()).filter(Boolean),
          pinned: hippoPinned,
          source: 'user_manual',
        },
      })
      setHippoContent('')
      setHippoTags('')
      await runRecall(hippoQuery)
      flash('ok', t('hubPages.knowledgeVault.hippoSaved'))
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    } finally {
      setHippoBusy(false)
    }
  }

  async function sendHippoOutcome(id: string, good: boolean) {
    try {
      await invoke('hippo_outcome', { id, good })
      await runRecall(hippoQuery)
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    }
  }

  async function runHippoSleep() {
    setHippoBusy(true)
    try {
      const rep = await invoke<SleepReport>('hippo_sleep')
      await runRecall(hippoQuery)
      flash(
        'ok',
        t('hubPages.knowledgeVault.hippoSleepDone', {
          decayed: rep.decayed,
          archived: rep.archived,
          promoted: rep.promoted_rules,
        }),
      )
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    } finally {
      setHippoBusy(false)
    }
  }

  async function learnFromGit() {
    const picked = await open({ directory: true, title: t('hubPages.knowledgeVault.hippoGitTitle') })
    if (typeof picked !== 'string' || !picked) return
    setHippoBusy(true)
    try {
      const learned = await invoke<number>('hippo_learn_git', { repo_path: picked, days: 30 })
      await runRecall(hippoQuery)
      flash('ok', t('hubPages.knowledgeVault.hippoGitLearned', { count: learned }))
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    } finally {
      setHippoBusy(false)
    }
  }

  const inputClass =
    'rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2.5 py-1.5 text-xs text-[var(--app-text)] placeholder:text-[var(--app-tertiary)] focus:border-[var(--app-accent)] focus:outline-none'
  const currentBranch = branches.find((b) => b.is_current)?.name ?? 'main'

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
            onClick={() => void importAgentFiles()}
            className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] px-3 py-1.5 text-xs font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)]"
          >
            <Import className="h-3.5 w-3.5" />
            {t('hubPages.knowledgeVault.importAgentFiles')}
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
      <div className="flex flex-wrap items-center gap-1 border-b border-[var(--app-stroke)] px-[var(--app-page-gutter)] pt-2">
        {([
          { id: 'docs', label: t('hubPages.knowledgeVault.tabDocs', { count: docs.length }), icon: FileText },
          { id: 'preamble', label: t('hubPages.knowledgeVault.tabPreamble'), icon: Sparkles },
          { id: 'health', label: t('hubPages.knowledgeVault.tabHealth'), icon: HeartPulse },
          { id: 'versioning', label: t('hubPages.knowledgeVault.tabVersioning'), icon: GitBranch },
          { id: 'hippo', label: t('hubPages.knowledgeVault.tabHippo'), icon: Brain },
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
        {(loading || versionBusy || hippoBusy) && (
          <Loader2 className="ml-auto h-3.5 w-3.5 animate-spin text-[var(--app-secondary)]" />
        )}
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

        {tab === 'versioning' && (
          <div className="mx-auto grid h-full max-w-5xl gap-4 overflow-y-auto lg:grid-cols-[320px_1fr]">
            <div className="space-y-3">
              <section className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
                <div className="mb-2.5 flex items-center justify-between gap-2">
                  <h2 className="text-sm font-semibold text-[var(--app-text)]">
                    {t('hubPages.knowledgeVault.branchesTitle')}
                  </h2>
                  <span className="rounded bg-[var(--app-accent-soft)] px-2 py-0.5 font-mono text-[10px] font-medium text-[var(--app-accent)]">
                    {currentBranch}
                  </span>
                </div>
                <div className="mb-3 flex gap-1.5">
                  <input
                    value={newBranchName}
                    onChange={(e) => setNewBranchName(e.target.value)}
                    placeholder={t('hubPages.knowledgeVault.newBranchPlaceholder')}
                    className={`min-w-0 flex-1 font-mono ${inputClass}`}
                  />
                  <button
                    type="button"
                    disabled={versionBusy || !newBranchName.trim()}
                    onClick={() => void createBranch()}
                    className="inline-flex items-center gap-1 rounded-lg bg-blue-600 px-2.5 py-1.5 text-xs font-medium text-white hover:bg-blue-700 disabled:opacity-50"
                  >
                    <Plus className="h-3.5 w-3.5" />
                  </button>
                </div>
                <div className="space-y-1.5">
                  {branches.map((br) => (
                    <div
                      key={br.name}
                      className={`flex items-center justify-between gap-2 rounded-lg border px-2.5 py-2 text-xs ${
                        br.is_current
                          ? 'border-[var(--app-accent)] bg-[var(--app-accent-soft)]/50'
                          : 'border-[var(--app-stroke)] bg-[var(--app-layer)]'
                      }`}
                    >
                      <div className="min-w-0">
                        <p className="truncate font-mono font-medium text-[var(--app-text)]">{br.name}</p>
                        <p className="font-mono text-[10px] text-[var(--app-secondary)]">
                          {br.head_hash ? br.head_hash.slice(0, 8) : t('hubPages.knowledgeVault.noCommitsYet')}
                        </p>
                      </div>
                      {!br.is_current && (
                        <div className="flex shrink-0 items-center gap-1">
                          <button
                            type="button"
                            disabled={versionBusy}
                            onClick={() => void checkoutBranch(br.name)}
                            className="rounded border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2 py-1 text-[10px] font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)]"
                          >
                            {t('hubPages.knowledgeVault.checkoutBtn')}
                          </button>
                          <button
                            type="button"
                            disabled={versionBusy || !br.head_hash}
                            onClick={() => void mergeBranch(br.name)}
                            className="inline-flex items-center gap-1 rounded bg-blue-600 px-2 py-1 text-[10px] font-medium text-white hover:bg-blue-700 disabled:opacity-40"
                          >
                            <GitMerge className="h-3 w-3" />
                            {t('hubPages.knowledgeVault.mergeBtn')}
                          </button>
                        </div>
                      )}
                    </div>
                  ))}
                </div>
              </section>
            </div>

            <div className="flex min-h-0 flex-col gap-3">
              <section className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
                <h2 className="mb-2 text-sm font-semibold text-[var(--app-text)]">
                  {t('hubPages.knowledgeVault.commitTitle')}
                </h2>
                <div className="flex flex-wrap gap-2">
                  <input
                    value={commitMsg}
                    onChange={(e) => setCommitMsg(e.target.value)}
                    placeholder={t('hubPages.knowledgeVault.commitPlaceholder')}
                    className={`min-w-0 flex-1 ${inputClass}`}
                  />
                  <button
                    type="button"
                    disabled={versionBusy || !commitMsg.trim()}
                    onClick={() => void commitVault()}
                    className="inline-flex items-center gap-1.5 rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700 disabled:opacity-50"
                  >
                    <GitCommitHorizontal className="h-3.5 w-3.5" />
                    {t('hubPages.knowledgeVault.commitBtn')}
                  </button>
                </div>
              </section>

              <section className="flex-1 overflow-y-auto rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
                <h2 className="mb-2.5 text-sm font-semibold text-[var(--app-text)]">
                  {t('hubPages.knowledgeVault.historyTitle', { count: commits.length })}
                </h2>
                {commits.length === 0 ? (
                  <p className="text-xs text-[var(--app-secondary)]">{t('hubPages.knowledgeVault.noCommitsYet')}</p>
                ) : (
                  <div className="space-y-2">
                    {commits.map((c) => (
                      <div key={c.hash} className="rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] px-3 py-2 text-xs">
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="font-mono text-[10px] font-semibold text-[var(--app-accent)]">
                            {c.hash.slice(0, 8)}
                          </span>
                          <span className="rounded bg-[var(--app-selected)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--app-secondary)]">
                            {c.branch}
                          </span>
                          <span className="font-medium text-[var(--app-text)]">{c.message}</span>
                        </div>
                        <p className="mt-1 font-mono text-[10px] text-[var(--app-secondary)]">
                          {c.author} · {c.doc_count} docs · {c.created_at}
                        </p>
                      </div>
                    ))}
                  </div>
                )}
              </section>
            </div>
          </div>
        )}

        {tab === 'hippo' && (
          <div className="mx-auto flex h-full max-w-5xl flex-col gap-4 overflow-y-auto">
            <section className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
              <h2 className="mb-2.5 text-sm font-semibold text-[var(--app-text)]">
                {t('hubPages.knowledgeVault.hippoRememberTitle')}
              </h2>
              <div className="space-y-2">
                <textarea
                  rows={2}
                  value={hippoContent}
                  onChange={(e) => setHippoContent(e.target.value)}
                  placeholder={t('hubPages.knowledgeVault.hippoContentPlaceholder')}
                  className={`w-full ${inputClass}`}
                />
                <div className="flex flex-wrap items-center gap-2">
                  <select value={hippoKind} onChange={(e) => setHippoKind(e.target.value)} className={inputClass}>
                    {HIPPO_KINDS.map((k) => (
                      <option key={k} value={k}>{k}</option>
                    ))}
                  </select>
                  <select value={hippoScope} onChange={(e) => setHippoScope(e.target.value)} className={inputClass}>
                    {HIPPO_SCOPES.map((s) => (
                      <option key={s} value={s}>{s}</option>
                    ))}
                  </select>
                  <input
                    value={hippoTags}
                    onChange={(e) => setHippoTags(e.target.value)}
                    placeholder={t('hubPages.knowledgeVault.tagsPlaceholder')}
                    className={`min-w-[160px] flex-1 ${inputClass}`}
                  />
                  <label className="inline-flex items-center gap-1.5 text-xs text-[var(--app-text)]">
                    <input
                      type="checkbox"
                      checked={hippoPinned}
                      onChange={(e) => setHippoPinned(e.target.checked)}
                      className="h-3.5 w-3.5 accent-[var(--app-accent)]"
                    />
                    {t('hubPages.knowledgeVault.hippoPinned')}
                  </label>
                  <button
                    type="button"
                    disabled={hippoBusy || !hippoContent.trim()}
                    onClick={() => void rememberHippo()}
                    className="inline-flex items-center gap-1.5 rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700 disabled:opacity-50"
                  >
                    <Save className="h-3.5 w-3.5" />
                    {t('hubPages.knowledgeVault.hippoSaveBtn')}
                  </button>
                </div>
              </div>
            </section>

            <section className="flex flex-wrap items-center gap-2">
              <form
                className="flex min-w-[240px] flex-1 items-center gap-2 rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] px-3 py-1.5"
                onSubmit={(e) => {
                  e.preventDefault()
                  void runRecall(hippoQuery)
                }}
              >
                <Search className="h-4 w-4 text-[var(--app-secondary)]" />
                <input
                  value={hippoQuery}
                  onChange={(e) => setHippoQuery(e.target.value)}
                  placeholder={t('hubPages.knowledgeVault.hippoSearchPlaceholder')}
                  className="flex-1 bg-transparent text-xs text-[var(--app-text)] placeholder:text-[var(--app-tertiary)] focus:outline-none"
                />
                <button
                  type="submit"
                  className="rounded-md bg-blue-600 px-2.5 py-1 text-xs font-medium text-white hover:bg-blue-700"
                >
                  {t('hubPages.knowledgeVault.hippoRecallBtn')}
                </button>
              </form>
              <button
                type="button"
                disabled={hippoBusy}
                onClick={() => void runHippoSleep()}
                className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] px-3 py-1.5 text-xs font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)] disabled:opacity-50"
              >
                <Moon className="h-3.5 w-3.5" />
                {t('hubPages.knowledgeVault.hippoSleepBtn')}
              </button>
              <button
                type="button"
                disabled={hippoBusy}
                onClick={() => void learnFromGit()}
                className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] px-3 py-1.5 text-xs font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)] disabled:opacity-50"
              >
                <FolderOpen className="h-3.5 w-3.5" />
                {t('hubPages.knowledgeVault.hippoGitBtn')}
              </button>
            </section>

            <div className="space-y-2.5">
              {hippoHits.length === 0 ? (
                <div className="rounded-xl border border-dashed border-[var(--app-control-stroke)] bg-[var(--app-surface)] p-6 text-center text-xs text-[var(--app-secondary)]">
                  {t('hubPages.knowledgeVault.hippoEmpty')}
                </div>
              ) : (
                hippoHits.map((hit) => (
                  <div key={hit.memory.id} className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-3.5 text-xs">
                    <div className="flex flex-wrap items-start justify-between gap-2">
                      <div className="flex flex-wrap items-center gap-1.5">
                        <span className="rounded bg-[var(--app-accent-soft)] px-1.5 py-0.5 font-mono text-[10px] font-medium text-[var(--app-accent)]">
                          {hit.memory.kind}
                        </span>
                        <span className="rounded bg-[var(--app-selected)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--app-secondary)]">
                          {hit.memory.status}
                        </span>
                        <span className="rounded bg-[var(--app-layer)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--app-secondary)]">
                          {hit.memory.source}
                        </span>
                        <span className="font-mono text-[10px] text-[var(--app-secondary)]">
                          score {hit.score.toFixed(2)}
                        </span>
                      </div>
                      <div className="flex items-center gap-1">
                        <button
                          type="button"
                          onClick={() => void sendHippoOutcome(hit.memory.id, true)}
                          className="inline-flex items-center gap-1 rounded border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2 py-1 text-[10px] font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)]"
                          title={t('hubPages.knowledgeVault.hippoHelpful')}
                        >
                          <ThumbsUp className="h-3 w-3 text-emerald-500" />
                          {hit.memory.good_outcomes}
                        </button>
                        <button
                          type="button"
                          onClick={() => void sendHippoOutcome(hit.memory.id, false)}
                          className="inline-flex items-center gap-1 rounded border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2 py-1 text-[10px] font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)]"
                          title={t('hubPages.knowledgeVault.hippoNotHelpful')}
                        >
                          <ThumbsDown className="h-3 w-3 text-red-500" />
                          {hit.memory.bad_outcomes}
                        </button>
                      </div>
                    </div>
                    <p className="mt-2 text-xs text-[var(--app-text)]">{hit.memory.content}</p>
                    <p className="mt-1.5 rounded bg-[var(--app-layer)] px-2 py-1 font-mono text-[10px] text-[var(--app-secondary)]">
                      --why: {hit.why}
                    </p>
                  </div>
                ))
              )}
            </div>
          </div>
        )}
      </div>
    </div>
  )
}
