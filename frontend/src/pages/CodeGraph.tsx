import { useCallback, useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import {
  AlertTriangle,
  Check,
  Code2,
  Copy,
  FileCode2,
  FolderOpen,
  Loader2,
  Plus,
  RefreshCw,
  Search,
  ShieldCheck,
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

interface AociGenerateReport {
  repo_path: string
  files_indexed: number
  tables_indexed: number
  written_files: string[]
  generated_at: string
}

interface AociValidationIssue {
  severity: string
  file: string
  code: string
  message: string
}

interface AociValidationReport {
  valid: boolean
  indexed_files: number
  live_files: number
  orphan_entries: number
  missing_entries: number
  issues: AociValidationIssue[]
}

function statusPill(status: string): string {
  switch (status) {
    case 'approved':
      return 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
    case 'stale':
      return 'bg-amber-500/15 text-amber-700 dark:text-amber-300'
    case 'rejected':
      return 'bg-red-500/15 text-red-700 dark:text-red-300'
    default:
      return 'bg-sky-500/15 text-sky-700 dark:text-sky-300'
  }
}

export function CodeGraph({ active = true }: { active?: boolean }) {
  const { t } = useTranslation()
  const [repoInput, setRepoInput] = useState('')
  const [query, setQuery] = useState('')
  const [summary, setSummary] = useState<CodeGraphSummary | null>(null)
  const [memories, setMemories] = useState<CodeMemory[]>([])
  const [memFilter, setMemFilter] = useState('all')
  const [tab, setTab] = useState<'symbols' | 'memories' | 'aoci'>('symbols')
  const [indexing, setIndexing] = useState(false)
  const [aociBusy, setAociBusy] = useState(false)
  const [aociGen, setAociGen] = useState<AociGenerateReport | null>(null)
  const [aociVal, setAociVal] = useState<AociValidationReport | null>(null)
  const [frasText, setFrasText] = useState('')
  const [frasCopied, setFrasCopied] = useState(false)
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
      flash('err', t('hubPages.codeGraph.repoRequired'))
      return
    }
    setIndexing(true)
    try {
      const rep = await invoke<{ files_scanned: number; symbols_indexed: number; edges_indexed: number; newly_stale: number }>('code_graph_index', {
        repo_path: repo,
      })
      flash(
        rep.newly_stale > 0 ? 'err' : 'ok',
        `${rep.files_scanned} files · ${rep.symbols_indexed} symbols · ${rep.edges_indexed} edges${rep.newly_stale ? ` · ${rep.newly_stale} stale` : ''}`,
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
      flash('err', t('hubPages.codeGraph.draftRequired'))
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
      flash('ok', t('hubPages.codeGraph.draftSuccess'))
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    }
  }

  async function review(id: string, action: 'approve' | 'reject' | 'revalidate') {
    try {
      await invoke('code_graph_review_memory', { id, action })
      flash('ok', t('hubPages.codeGraph.reviewSuccess', { action }))
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    }
  }

  async function runAociGenerate() {
    const repo = (repoInput || summary?.repo_path || '').trim()
    if (!repo) {
      flash('err', t('hubPages.codeGraph.repoRequired'))
      return
    }
    setAociBusy(true)
    try {
      const rep = await invoke<AociGenerateReport>('aoci_generate', { repo_path: repo })
      setAociGen(rep)
      flash('ok', t('hubPages.codeGraph.aociGeneratedMsg', { files: rep.files_indexed, tables: rep.tables_indexed }))
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    } finally {
      setAociBusy(false)
    }
  }

  async function runAociValidate() {
    const repo = (repoInput || summary?.repo_path || '').trim()
    if (!repo) {
      flash('err', t('hubPages.codeGraph.repoRequired'))
      return
    }
    setAociBusy(true)
    try {
      const rep = await invoke<AociValidationReport>('aoci_validate', { repo_path: repo })
      setAociVal(rep)
      flash(rep.valid ? 'ok' : 'err', rep.valid ? t('hubPages.codeGraph.aociValid') : t('hubPages.codeGraph.aociInvalid', { count: rep.issues.length }))
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    } finally {
      setAociBusy(false)
    }
  }

  async function exportFras() {
    const repo = (repoInput || summary?.repo_path || '').trim()
    if (!repo) {
      flash('err', t('hubPages.codeGraph.repoRequired'))
      return
    }
    setAociBusy(true)
    try {
      const text = await invoke<string>('code_graph_export_fras', { repo_path: repo })
      setFrasText(text)
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    } finally {
      setAociBusy(false)
    }
  }

  const filterLabel = (st: string) => {
    switch (st) {
      case 'all': return t('hubPages.codeGraph.filterAll')
      case 'draft': return t('hubPages.codeGraph.filterDraft')
      case 'stale': return t('hubPages.codeGraph.filterStale')
      case 'approved': return t('hubPages.codeGraph.filterApproved')
      case 'rejected': return t('hubPages.codeGraph.filterRejected')
      default: return st
    }
  }

  const inputClass =
    'rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2.5 py-1.5 text-xs text-[var(--app-text)] placeholder:text-[var(--app-tertiary)] focus:border-[var(--app-accent)] focus:outline-none'

  return (
    <div className="flex h-full flex-col overflow-hidden bg-[var(--app-canvas)]">
      <header className="fluent-page-header flex flex-wrap items-center justify-between gap-3 border-b border-[var(--app-stroke)] bg-[var(--app-surface)] px-[var(--app-page-gutter)] py-4">
        <div>
          <h1 className="text-[var(--app-text)]">{t('hubPages.codeGraph.title')}</h1>
          <p className="mt-0.5 text-xs text-[var(--app-secondary)]">
            {t('hubPages.codeGraph.subtitle')}
          </p>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <input
            value={repoInput}
            onChange={(e) => setRepoInput(e.target.value)}
            placeholder={t('hubPages.codeGraph.repoPlaceholder')}
            className={`w-60 font-mono ${inputClass}`}
          />
          <button
            type="button"
            onClick={() => {
              void open({ directory: true, title: t('hubPages.codeGraph.selectRepoTitle') }).then((p) => {
                if (typeof p === 'string') {
                  setRepoInput(p)
                  void indexRepo(p)
                }
              })
            }}
            className="inline-flex items-center gap-1 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2.5 py-1.5 text-xs font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)]"
          >
            <FolderOpen className="h-3.5 w-3.5" />
            {t('hubPages.codeGraph.browse')}
          </button>
          <button
            type="button"
            onClick={() => void indexRepo()}
            disabled={indexing}
            className="inline-flex items-center gap-1.5 rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700 disabled:opacity-50"
          >
            {indexing ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <RefreshCw className="h-3.5 w-3.5" />}
            {t('hubPages.codeGraph.indexRepo')}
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

      <div className="grid grid-cols-2 gap-3 px-[var(--app-page-gutter)] pt-4 sm:grid-cols-6">
        {[
          { label: t('hubPages.codeGraph.kpiFiles'), value: summary?.files ?? 0 },
          { label: t('hubPages.codeGraph.kpiSymbols'), value: summary?.symbols ?? 0 },
          { label: t('hubPages.codeGraph.kpiEdges'), value: summary?.edges ?? 0 },
          { label: t('hubPages.codeGraph.kpiApproved'), value: summary?.memories_approved ?? 0 },
          { label: t('hubPages.codeGraph.kpiDraft'), value: summary?.memories_draft ?? 0 },
          { label: t('hubPages.codeGraph.kpiStale'), value: summary?.memories_stale ?? 0 },
        ].map((k) => (
          <div key={k.label} className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] px-3 py-2">
            <p className="text-[11px] text-[var(--app-secondary)]">{k.label}</p>
            <p className="text-lg font-semibold text-[var(--app-text)]">{k.value}</p>
          </div>
        ))}
      </div>

      <div className="flex items-center gap-1 border-b border-[var(--app-stroke)] px-[var(--app-page-gutter)] pt-3">
        <button
          type="button"
          onClick={() => setTab('symbols')}
          className={`inline-flex items-center gap-1.5 border-b-2 px-3 py-2 text-xs font-medium ${
            tab === 'symbols'
              ? 'border-[var(--app-accent)] text-[var(--app-accent)]'
              : 'border-transparent text-[var(--app-secondary)] hover:text-[var(--app-text)]'
          }`}
        >
          <Code2 className="h-3.5 w-3.5" />
          {t('hubPages.codeGraph.tabSymbols', { count: summary?.nodes.length ?? 0 })}
        </button>
        <button
          type="button"
          onClick={() => setTab('memories')}
          className={`inline-flex items-center gap-1.5 border-b-2 px-3 py-2 text-xs font-medium ${
            tab === 'memories'
              ? 'border-[var(--app-accent)] text-[var(--app-accent)]'
              : 'border-transparent text-[var(--app-secondary)] hover:text-[var(--app-text)]'
          }`}
        >
          <AlertTriangle className="h-3.5 w-3.5" />
          {t('hubPages.codeGraph.tabMemories', { count: memories.length })}
        </button>
        <button
          type="button"
          onClick={() => setTab('aoci')}
          className={`inline-flex items-center gap-1.5 border-b-2 px-3 py-2 text-xs font-medium ${
            tab === 'aoci'
              ? 'border-[var(--app-accent)] text-[var(--app-accent)]'
              : 'border-transparent text-[var(--app-secondary)] hover:text-[var(--app-text)]'
          }`}
        >
          <FileCode2 className="h-3.5 w-3.5" />
          {t('hubPages.codeGraph.tabAoci')}
        </button>
      </div>

      <div className="flex-1 overflow-y-auto px-[var(--app-page-gutter)] py-4">
        {tab === 'symbols' ? (
          <div className="space-y-3">
            <div className="flex items-center gap-2 rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] px-3 py-2">
              <Search className="h-4 w-4 text-[var(--app-secondary)]" />
              <input
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                placeholder={t('hubPages.codeGraph.filterPlaceholder')}
                className="flex-1 bg-transparent text-xs text-[var(--app-text)] placeholder:text-[var(--app-tertiary)] focus:outline-none"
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
                  className="flex items-start justify-between gap-2 rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-3 text-left transition hover:border-[var(--app-accent)]"
                >
                  <div className="min-w-0">
                    <div className="flex items-center gap-1.5">
                      <span className="rounded bg-[var(--app-accent-soft)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--app-accent)]">
                        {node.kind}
                      </span>
                      <span className="truncate font-mono text-xs font-semibold text-[var(--app-text)]">
                        {node.symbol}
                      </span>
                    </div>
                    <p className="mt-1 truncate font-mono text-[10px] text-[var(--app-secondary)]">
                      {node.file_path}:{node.line}
                    </p>
                  </div>
                  <Plus className="mt-0.5 h-3.5 w-3.5 shrink-0 text-[var(--app-secondary)]" />
                </button>
              ))}
            </div>
          </div>
        ) : tab === 'memories' ? (
          <div className="mx-auto max-w-5xl space-y-4">
            {/* Draft memory form */}
            <div className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
              <h2 className="mb-2.5 text-sm font-semibold text-[var(--app-text)]">
                {t('hubPages.codeGraph.draftTitle')}
              </h2>
              <div className="grid gap-2 sm:grid-cols-4">
                <input
                  value={draftFile}
                  onChange={(e) => setDraftFile(e.target.value)}
                  placeholder={t('hubPages.codeGraph.filePlaceholder')}
                  className={`font-mono sm:col-span-2 ${inputClass}`}
                />
                <input
                  value={draftSymbol}
                  onChange={(e) => setDraftSymbol(e.target.value)}
                  placeholder={t('hubPages.codeGraph.symbolPlaceholder')}
                  className={`font-mono ${inputClass}`}
                />
                <input
                  type="number"
                  min={1}
                  value={draftLine}
                  onChange={(e) => setDraftLine(Number(e.target.value))}
                  placeholder={t('hubPages.codeGraph.linePlaceholder')}
                  className={`font-mono ${inputClass}`}
                />
                <input
                  value={draftTitle}
                  onChange={(e) => setDraftTitle(e.target.value)}
                  placeholder={t('hubPages.codeGraph.anchorTitlePlaceholder')}
                  className={`sm:col-span-4 ${inputClass}`}
                />
                <textarea
                  rows={2}
                  value={draftContent}
                  onChange={(e) => setDraftContent(e.target.value)}
                  placeholder={t('hubPages.codeGraph.anchorContentPlaceholder')}
                  className={`sm:col-span-4 ${inputClass}`}
                />
              </div>
              <div className="mt-2 flex justify-end">
                <button
                  type="button"
                  onClick={() => void draftMemory()}
                  className="inline-flex items-center gap-1 rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700"
                >
                  <Plus className="h-3.5 w-3.5" />
                  {t('hubPages.codeGraph.draftButton')}
                </button>
              </div>
            </div>

            {/* Filter + Memory List */}
            <div className="flex flex-wrap gap-1.5">
              {['all', 'draft', 'stale', 'approved', 'rejected'].map((st) => (
                <button
                  key={st}
                  type="button"
                  onClick={() => setMemFilter(st)}
                  className={`rounded-md px-2.5 py-1 text-xs ${
                    memFilter === st
                      ? 'bg-[var(--app-accent-soft)] font-medium text-[var(--app-accent)]'
                      : 'text-[var(--app-secondary)] hover:bg-[var(--app-hover)]'
                  }`}
                >
                  {filterLabel(st)}
                </button>
              ))}
            </div>
            <div className="space-y-2.5">
              {memories.map((m) => (
                <div
                  key={m.id}
                  className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-3.5"
                >
                  <div className="flex flex-wrap items-start justify-between gap-2">
                    <div className="min-w-0">
                      <div className="flex items-center gap-2">
                        <span className={`rounded px-1.5 py-0.5 text-[10px] font-medium uppercase ${statusPill(m.status)}`}>
                          {m.status}
                        </span>
                        <h3 className="text-sm font-semibold text-[var(--app-text)]">{m.title}</h3>
                      </div>
                      <p className="mt-0.5 font-mono text-[10px] text-[var(--app-secondary)]">
                        {m.file_path}:{m.line}{m.symbol ? ` · ${m.symbol}` : ''} · hash {m.anchor_hash.slice(0, 8)}
                      </p>
                    </div>
                    <div className="flex items-center gap-1.5">
                      {m.status === 'draft' && (
                        <>
                          <button
                            type="button"
                            onClick={() => void review(m.id, 'approve')}
                            className="inline-flex items-center gap-1 rounded bg-emerald-600 px-2 py-1 text-[11px] font-medium text-white hover:bg-emerald-500"
                          >
                            <Check className="h-3 w-3" />
                            {t('hubPages.codeGraph.approve')}
                          </button>
                          <button
                            type="button"
                            onClick={() => void review(m.id, 'reject')}
                            className="inline-flex items-center gap-1 rounded border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2 py-1 text-[11px] font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)]"
                          >
                            <X className="h-3 w-3" />
                            {t('hubPages.codeGraph.reject')}
                          </button>
                        </>
                      )}
                      {m.status === 'stale' && (
                        <button
                          type="button"
                          onClick={() => void review(m.id, 'revalidate')}
                          className="inline-flex items-center gap-1 rounded bg-amber-600 px-2 py-1 text-[11px] font-medium text-white hover:bg-amber-500"
                        >
                          <RefreshCw className="h-3 w-3" />
                          {t('hubPages.codeGraph.revalidate')}
                        </button>
                      )}
                    </div>
                  </div>
                  <p className="mt-2 text-xs text-[var(--app-text)]">{m.content}</p>
                  {m.stale_reason && (
                    <p className="mt-1.5 rounded bg-amber-500/10 px-2 py-1 text-[11px] text-amber-700 dark:text-amber-300">
                      {m.stale_reason}
                    </p>
                  )}
                </div>
              ))}
            </div>
          </div>
        ) : (
          <div className="mx-auto max-w-5xl space-y-4">
            <div className="flex flex-wrap items-center gap-2 rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
              <button
                type="button"
                disabled={aociBusy}
                onClick={() => void runAociGenerate()}
                className="inline-flex items-center gap-1.5 rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700 disabled:opacity-50"
              >
                {aociBusy ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <FileCode2 className="h-3.5 w-3.5" />}
                {t('hubPages.codeGraph.aociGenerateBtn')}
              </button>
              <button
                type="button"
                disabled={aociBusy}
                onClick={() => void runAociValidate()}
                className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] px-3 py-1.5 text-xs font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)] disabled:opacity-50"
              >
                <ShieldCheck className="h-3.5 w-3.5 text-emerald-500" />
                {t('hubPages.codeGraph.aociValidateBtn')}
              </button>
              <button
                type="button"
                disabled={aociBusy}
                onClick={() => void exportFras()}
                className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] px-3 py-1.5 text-xs font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)] disabled:opacity-50"
              >
                <Code2 className="h-3.5 w-3.5" />
                {t('hubPages.codeGraph.aociExportFrasBtn')}
              </button>
            </div>

            {aociGen && (
              <div className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4 text-xs">
                <h2 className="font-semibold text-[var(--app-text)]">{t('hubPages.codeGraph.aociGenSummary')}</h2>
                <p className="mt-1 font-mono text-[11px] text-[var(--app-secondary)]">
                  {t('hubPages.codeGraph.aociGeneratedMsg', { files: aociGen.files_indexed, tables: aociGen.tables_indexed })}
                </p>
                <div className="mt-2 flex flex-wrap gap-1.5">
                  {aociGen.written_files.map((wf) => (
                    <span key={wf} className="rounded bg-[var(--app-accent-soft)] px-2 py-0.5 font-mono text-[10px] text-[var(--app-accent)]">
                      {wf}
                    </span>
                  ))}
                </div>
              </div>
            )}

            {aociVal && (
              <div className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4 text-xs">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <h2 className="font-semibold text-[var(--app-text)]">
                    {aociVal.valid ? t('hubPages.codeGraph.aociValid') : t('hubPages.codeGraph.aociInvalid', { count: aociVal.issues.length })}
                  </h2>
                  <span className="font-mono text-[10px] text-[var(--app-secondary)]">
                    {aociVal.indexed_files}/{aociVal.live_files} · orphans: {aociVal.orphan_entries} · missing: {aociVal.missing_entries}
                  </span>
                </div>
                {aociVal.issues.length > 0 && (
                  <div className="mt-3 space-y-1.5">
                    {aociVal.issues.map((issue, idx) => (
                      <div key={idx} className="flex items-start gap-2 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] px-3 py-2">
                        <AlertTriangle className={`mt-0.5 h-3.5 w-3.5 shrink-0 ${issue.severity === 'error' ? 'text-red-500' : 'text-amber-500'}`} />
                        <div className="min-w-0">
                          <span className="font-mono text-[10px] text-[var(--app-secondary)]">{issue.file} · {issue.code}</span>
                          <p className="text-[var(--app-text)]">{issue.message}</p>
                        </div>
                      </div>
                    ))}
                  </div>
                )}
              </div>
            )}

            {frasText && (
              <div className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)]">
                <div className="flex items-center justify-between border-b border-[var(--app-stroke)] px-4 py-2.5">
                  <h2 className="text-xs font-semibold text-[var(--app-text)]">{t('hubPages.codeGraph.aociFrasTitle')}</h2>
                  <button
                    type="button"
                    onClick={() => {
                      void navigator.clipboard.writeText(frasText)
                      setFrasCopied(true)
                      window.setTimeout(() => setFrasCopied(false), 1800)
                    }}
                    className="inline-flex items-center gap-1 rounded border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2.5 py-1 text-[11px] font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)]"
                  >
                    {frasCopied ? <Check className="h-3 w-3 text-emerald-500" /> : <Copy className="h-3 w-3" />}
                    {frasCopied ? t('common.copied') : t('common.copy')}
                  </button>
                </div>
                <pre className="max-h-96 overflow-auto whitespace-pre-wrap p-4 font-mono text-[11px] leading-relaxed text-[var(--app-text)]">
                  {frasText}
                </pre>
              </div>
            )}
          </div>
        )}
      </div>
    </div>
  )
}
