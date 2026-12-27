import { useCallback, useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import {
  Check,
  Copy,
  Database,
  Download,
  ExternalLink,
  Filter,
  Globe,
  Loader2,
  Play,
  Plus,
  RefreshCw,
  Shield,
  ShieldAlert,
  ShieldCheck,
  Sparkles,
  Trash2,
  X,
} from 'lucide-react'
import { invoke, listen } from '../lib/webBridge'
import { open } from '../lib/webDialog'

interface QualitySubscores {
  utility: number
  robustness: number
  safety: number
  flags: string[]
}

interface CorpusSkill {
  skill_id: string
  name: string
  description: string
  body?: string
  frontmatter_raw: Record<string, unknown>
  source: string
  source_url?: string | null
  source_path?: string | null
  license: string
  license_tier: 'GREEN' | 'YELLOW' | 'RED' | 'UNKNOWN'
  category: string
  tags: string[]
  quality_score: number
  quality_subscores: QualitySubscores
  safety_flags: string[]
  content_hash: string
  body_tokens: number
  has_scripts: boolean
  has_references: boolean
  active: boolean
  deleted: boolean
  superseded_by?: string | null
  added_at: string
  updated_at: string
}

interface CorpusSource {
  id: string
  label: string
  kind: 'github' | 'local' | 'skillhub' | 'manual'
  location: string
  license_hint?: string | null
  source_prior: number
  trust_green: boolean
  enabled: boolean
  last_synced_at?: string | null
  last_error?: string | null
  skill_count: number
}

interface BlockedPattern {
  name: string
  pattern: string
}

interface PipelineRunReport {
  run_id: string
  started_at: string
  finished_at: string
  ingested: number
  updated: number
  safety_blocked: number
  license_gated: number
  dedup_merged: number
  active_total: number
  errors: string[]
}

interface CategoryInfo {
  id: string
  description: string
}

interface CorpusStats {
  total: number
  active: number
  blocked_safety: number
  dedup_merged: number
  green_licensed: number
  yellow_licensed: number
  red_licensed: number
  unknown_licensed: number
  avg_quality: number
  by_category: Record<string, number>
  by_source: Record<string, number>
  categories: CategoryInfo[]
  sources: CorpusSource[]
  blocked_patterns: BlockedPattern[]
  last_run?: PipelineRunReport | null
}

interface MatchedSkill {
  skill: CorpusSkill
  score: number
  lexical_score: number
  quality_weight: number
  matched_terms: string[]
  category_boost: number
}

interface MatchResponse {
  task: string
  matches: MatchedSkill[]
  context_markdown: string
  estimated_tokens: number
  candidate_pool: number
}

interface SkillHubRemoteItem {
  skill_id: string
  name: string
  description: string
  source?: string | null
  source_url?: string | null
  license?: string | null
  category?: string | null
  quality_score?: number | null
  body?: string | null
}

type Tab = 'match' | 'corpus' | 'pipeline' | 'gates'

function licenseBadgeClass(tier: string): string {
  switch (tier) {
    case 'GREEN':
      return 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300'
    case 'YELLOW':
      return 'bg-amber-500/15 text-amber-700 dark:text-amber-300'
    case 'RED':
      return 'bg-red-500/15 text-red-700 dark:text-red-300'
    default:
      return 'bg-[var(--app-layer)] text-[var(--app-secondary)]'
  }
}

function FacetBar({ label, value, color }: { label: string; value: number; color: string }) {
  const pct = Math.max(0, Math.min(100, value * 10))
  return (
    <div className="flex items-center gap-2 text-[11px]">
      <span className="w-16 shrink-0 text-[var(--app-secondary)]">{label}</span>
      <div className="h-1.5 flex-1 overflow-hidden rounded-full bg-[var(--app-layer)]">
        <div className={`h-full rounded-full ${color}`} style={{ width: `${pct}%` }} />
      </div>
      <span className="w-5 text-right font-mono text-[var(--app-text)]">{value}</span>
    </div>
  )
}

export function SkillCorpus({ active = true }: { active?: boolean }) {
  const { t } = useTranslation()
  const [tab, setTab] = useState<Tab>('match')
  const [stats, setStats] = useState<CorpusStats | null>(null)
  const [loadingStats, setLoadingStats] = useState(false)
  const [banner, setBanner] = useState<{ kind: 'ok' | 'err'; text: string } | null>(null)

  // Matcher state
  const [taskQuery, setTaskQuery] = useState('')
  const [matchTopK, setMatchTopK] = useState(5)
  const [matchGreenOnly, setMatchGreenOnly] = useState(true)
  const [matchCategory, setMatchCategory] = useState('ALL')
  const [matchResult, setMatchResult] = useState<MatchResponse | null>(null)
  const [matching, setMatching] = useState(false)
  const [copiedContext, setCopiedContext] = useState(false)

  // Explorer state
  const [searchQ, setSearchQ] = useState('')
  const [filterCat, setFilterCat] = useState('ALL')
  const [filterLic, setFilterLic] = useState('ALL')
  const [includeDeleted, setIncludeDeleted] = useState(false)
  const [skills, setSkills] = useState<CorpusSkill[]>([])
  const [totalSkills, setTotalSkills] = useState(0)
  const [loadingSkills, setLoadingSkills] = useState(false)
  const [detailSkill, setDetailSkill] = useState<CorpusSkill | null>(null)

  // Pipeline & sources state
  const [runningPipeline, setRunningPipeline] = useState(false)
  const [newSourceId, setNewSourceId] = useState('')
  const [newSourceLabel, setNewSourceLabel] = useState('')
  const [newSourceKind, setNewSourceKind] = useState<'github' | 'local' | 'skillhub'>('github')
  const [newSourceLoc, setNewSourceLoc] = useState('')
  const [newSourceLic, setNewSourceLic] = useState('MIT')
  const [rawContent, setRawContent] = useState('')
  const [rawSource, setRawSource] = useState('manual')
  const [rawLicense, setRawLicense] = useState('MIT')

  // SkillHub live search
  const [hubQuery, setHubQuery] = useState('')
  const [hubResults, setHubResults] = useState<SkillHubRemoteItem[]>([])
  const [hubLoading, setHubLoading] = useState(false)

  // Safety pattern form
  const [patName, setPatName] = useState('')
  const [patRegex, setPatRegex] = useState('')

  const flash = useCallback((kind: 'ok' | 'err', text: string) => {
    setBanner({ kind, text })
    window.setTimeout(() => {
      setBanner((cur) => (cur?.text === text ? null : cur))
    }, 5000)
  }, [])

  const loadStats = useCallback(async () => {
    setLoadingStats(true)
    try {
      const data = await invoke<CorpusStats>('skillcorpus_stats')
      setStats(data)
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    } finally {
      setLoadingStats(false)
    }
  }, [flash])

  const loadSkills = useCallback(async () => {
    setLoadingSkills(true)
    try {
      const data = await invoke<{ items: CorpusSkill[]; total: number }>('skillcorpus_search', {
        query: {
          q: searchQ,
          category: filterCat === 'ALL' ? null : filterCat,
          license_tier: filterLic === 'ALL' ? null : filterLic,
          active_only: !includeDeleted,
          include_deleted: includeDeleted,
          include_body: false,
          limit: 100,
          offset: 0,
        },
      })
      setSkills(data.items)
      setTotalSkills(data.total)
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    } finally {
      setLoadingSkills(false)
    }
  }, [searchQ, filterCat, filterLic, includeDeleted, flash])

  useEffect(() => {
    if (!active) return
    void loadStats()
    void loadSkills()
  }, [active, loadStats, loadSkills])

  useEffect(() => {
    let unlisten: (() => void) | undefined
    void listen('skillcorpus-updated', () => {
      void loadStats()
      void loadSkills()
    }).then((fn) => {
      unlisten = fn
    })
    return () => unlisten?.()
  }, [loadStats, loadSkills])

  async function runMatch() {
    if (!taskQuery.trim()) return
    setMatching(true)
    try {
      const res = await invoke<MatchResponse>('skillcorpus_match', {
        req: {
          task: taskQuery.trim(),
          top_k: matchTopK,
          min_quality: 0.25,
          category: matchCategory === 'ALL' ? null : matchCategory,
          green_only: matchGreenOnly,
          max_context_tokens: 4000,
        },
      })
      setMatchResult(res)
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    } finally {
      setMatching(false)
    }
  }

  async function runPipeline(localOnly = false) {
    setRunningPipeline(true)
    try {
      const report = await invoke<PipelineRunReport>('skillcorpus_run_pipeline', {
        options: {
          source_ids: [],
          sync_sources: true,
          run_dedup: true,
          run_safety_gate: true,
          run_license_audit: true,
          local_only: localOnly,
        },
      })
      flash(
        report.errors.length > 0 ? 'err' : 'ok',
        `Pipeline: +${report.ingested} · ${report.updated} upd · ${report.safety_blocked} blocked · ${report.dedup_merged} dedup (${report.active_total} active)${report.errors.length ? ` · ${report.errors.length} err` : ''}`,
      )
      await loadStats()
      await loadSkills()
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    } finally {
      setRunningPipeline(false)
    }
  }

  async function addSource() {
    if (!newSourceId.trim() || !newSourceLoc.trim()) {
      flash('err', t('hubPages.skillCorpus.sourceRequired'))
      return
    }
    try {
      await invoke('skillcorpus_upsert_source', {
        source: {
          id: newSourceId.trim(),
          label: newSourceLabel.trim() || newSourceId.trim(),
          kind: newSourceKind,
          location: newSourceLoc.trim(),
          license_hint: newSourceLic.trim() || null,
          source_prior: 0.8,
          trust_green: newSourceKind !== 'github',
          enabled: true,
        },
      })
      setNewSourceId('')
      setNewSourceLabel('')
      setNewSourceLoc('')
      flash('ok', t('hubPages.skillCorpus.sourceSaved'))
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    }
  }

  async function ingestRaw() {
    if (!rawContent.trim()) return
    try {
      const skill = await invoke<CorpusSkill>('skillcorpus_ingest_raw', {
        input: {
          content: rawContent,
          source: rawSource.trim() || 'manual',
          license: rawLicense.trim() || null,
          has_scripts: false,
          has_references: false,
        },
      })
      setRawContent('')
      flash(
        skill.deleted ? 'err' : 'ok',
        skill.deleted
          ? `${t('hubPages.skillCorpus.safetyBlocked')}: ${skill.name} (${[...skill.safety_flags, ...skill.quality_subscores.flags].join(', ')})`
          : `${skill.name} → ${skill.category} · q=${skill.quality_score.toFixed(2)} · ${skill.license_tier}`,
      )
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    }
  }

  async function searchSkillHub() {
    if (!hubQuery.trim()) return
    setHubLoading(true)
    try {
      const items = await invoke<SkillHubRemoteItem[]>('skillcorpus_search_remote_skillhub', {
        query: hubQuery.trim(),
        limit: 15,
      })
      setHubResults(items)
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    } finally {
      setHubLoading(false)
    }
  }

  async function installToLibrary(skillId: string) {
    try {
      const path = await invoke<string>('skillcorpus_install_to_library', { skill_id: skillId })
      flash('ok', t('hubPages.skillCorpus.installedMsg', { path }))
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    }
  }

  async function inspectSkill(skillId: string) {
    try {
      const full = await invoke<CorpusSkill>('skillcorpus_get', { skill_id: skillId })
      setDetailSkill(full)
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    }
  }

  async function deleteSkill(skillId: string) {
    try {
      await invoke('skillcorpus_delete', { skill_id: skillId })
      if (detailSkill?.skill_id === skillId) setDetailSkill(null)
      flash('ok', t('hubPages.skillCorpus.removedMsg'))
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    }
  }

  async function addBlockedPattern() {
    if (!patName.trim() || !patRegex.trim()) return
    try {
      await invoke('skillcorpus_add_blocked_pattern', {
        name: patName.trim(),
        pattern: patRegex.trim(),
      })
      setPatName('')
      setPatRegex('')
      flash('ok', t('hubPages.skillCorpus.ruleAdded'))
    } catch (e) {
      flash('err', e instanceof Error ? e.message : String(e))
    }
  }

  async function copyContext() {
    if (!matchResult?.context_markdown) return
    await navigator.clipboard.writeText(matchResult.context_markdown)
    setCopiedContext(true)
    window.setTimeout(() => setCopiedContext(false), 1800)
  }

  const inputClass =
    'rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2.5 py-1.5 text-xs text-[var(--app-text)] placeholder:text-[var(--app-tertiary)] focus:border-[var(--app-accent)] focus:outline-none'

  return (
    <div className="flex h-full flex-col overflow-hidden bg-[var(--app-canvas)]">
      {/* Header */}
      <header className="fluent-page-header flex flex-wrap items-center justify-between gap-3 border-b border-[var(--app-stroke)] bg-[var(--app-surface)] px-[var(--app-page-gutter)] py-4">
        <div>
          <h1 className="text-[var(--app-text)]">{t('hubPages.skillCorpus.title')}</h1>
          <p className="mt-0.5 text-xs text-[var(--app-secondary)]">
            {t('hubPages.skillCorpus.subtitle')}
          </p>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <a
            href="/api/skillcorpus/export?green_only=true"
            download="skillcorpus-export.jsonl"
            className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] px-3 py-1.5 text-xs font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)]"
          >
            <Download className="h-3.5 w-3.5" />
            {t('hubPages.skillCorpus.exportJsonl')}
          </a>
          <button
            type="button"
            onClick={() => void runPipeline(true)}
            disabled={runningPipeline}
            className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] px-3 py-1.5 text-xs font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)] disabled:opacity-50"
          >
            <RefreshCw className={`h-3.5 w-3.5 ${runningPipeline ? 'animate-spin' : ''}`} />
            {t('hubPages.skillCorpus.scanLocal')}
          </button>
          <button
            type="button"
            onClick={() => void runPipeline(false)}
            disabled={runningPipeline}
            className="inline-flex items-center gap-1.5 rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700 disabled:opacity-50"
          >
            {runningPipeline ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Play className="h-3.5 w-3.5" />}
            {t('hubPages.skillCorpus.runFull')}
          </button>
        </div>
      </header>

      {/* Banner */}
      {banner && (
        <div
          className={`mx-[var(--app-page-gutter)] mt-3 flex items-center justify-between rounded-lg border px-3 py-2 text-xs ${
            banner.kind === 'ok'
              ? 'border-emerald-500/30 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300'
              : 'border-red-500/30 bg-red-500/10 text-red-700 dark:text-red-300'
          }`}
        >
          <span>{banner.text}</span>
          <button type="button" onClick={() => setBanner(null)} className="p-0.5 opacity-70 hover:opacity-100">
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
      )}

      {/* KPI Strip */}
      <div className="grid grid-cols-2 gap-3 px-[var(--app-page-gutter)] pt-4 sm:grid-cols-5">
        {[
          { label: t('hubPages.skillCorpus.kpiActive'), value: stats?.active ?? 0, icon: ShieldCheck, tint: 'text-emerald-600 dark:text-emerald-400' },
          { label: t('hubPages.skillCorpus.kpiGreen'), value: stats?.green_licensed ?? 0, icon: Check, tint: 'text-teal-600 dark:text-teal-400' },
          { label: t('hubPages.skillCorpus.kpiBlocked'), value: stats?.blocked_safety ?? 0, icon: ShieldAlert, tint: 'text-red-600 dark:text-red-400' },
          { label: t('hubPages.skillCorpus.kpiDedup'), value: stats?.dedup_merged ?? 0, icon: Database, tint: 'text-amber-600 dark:text-amber-400' },
          { label: t('hubPages.skillCorpus.kpiQuality'), value: (stats?.avg_quality ?? 0).toFixed(2), icon: Sparkles, tint: 'text-[var(--app-accent)]' },
        ].map((kpi) => (
          <div
            key={kpi.label}
            className="flex items-center justify-between rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] px-3.5 py-2.5"
          >
            <div>
              <p className="text-[11px] text-[var(--app-secondary)]">{kpi.label}</p>
              <p className="text-lg font-semibold text-[var(--app-text)]">{kpi.value}</p>
            </div>
            <kpi.icon className={`h-5 w-5 ${kpi.tint}`} />
          </div>
        ))}
      </div>

      {/* Tabs */}
      <div className="flex items-center gap-1 border-b border-[var(--app-stroke)] px-[var(--app-page-gutter)] pt-3">
        {([
          { id: 'match', label: t('hubPages.skillCorpus.tabMatch'), icon: Sparkles },
          { id: 'corpus', label: t('hubPages.skillCorpus.tabCorpus', { count: totalSkills }), icon: Database },
          { id: 'pipeline', label: t('hubPages.skillCorpus.tabPipeline'), icon: Globe },
          { id: 'gates', label: t('hubPages.skillCorpus.tabGates'), icon: Shield },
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
        {loadingStats && <Loader2 className="ml-auto h-3.5 w-3.5 animate-spin text-[var(--app-secondary)]" />}
      </div>

      {/* Content */}
      <div className="flex-1 overflow-y-auto px-[var(--app-page-gutter)] py-5">
        {tab === 'match' && (
          <div className="mx-auto max-w-5xl space-y-4">
            <div className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
              <label className="mb-2 block text-xs font-medium text-[var(--app-text)]">
                {t('hubPages.skillCorpus.matchHint')}{' '}
                <code className="rounded bg-[var(--app-layer)] px-1 py-0.5 text-[11px] text-[var(--app-text)]">
                  POST /skillcorpus/match
                </code>
                )
              </label>
              <div className="flex flex-col gap-2 sm:flex-row">
                <input
                  type="text"
                  value={taskQuery}
                  onChange={(e) => setTaskQuery(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter') void runMatch()
                  }}
                  placeholder={t('hubPages.skillCorpus.matchPlaceholder')}
                  className={`flex-1 py-2 text-sm ${inputClass}`}
                />
                <button
                  type="button"
                  onClick={() => void runMatch()}
                  disabled={matching || !taskQuery.trim()}
                  className="inline-flex items-center justify-center gap-1.5 rounded-lg bg-blue-600 px-4 py-2 text-xs font-medium text-white hover:bg-blue-700 disabled:opacity-50"
                >
                  {matching ? <Loader2 className="h-4 w-4 animate-spin" /> : <Sparkles className="h-4 w-4" />}
                  {t('hubPages.skillCorpus.matchButton')}
                </button>
              </div>
              <div className="mt-3 flex flex-wrap items-center gap-4 text-xs text-[var(--app-secondary)]">
                <label className="flex items-center gap-1.5">
                  {t('hubPages.skillCorpus.topK')}
                  <select
                    value={matchTopK}
                    onChange={(e) => setMatchTopK(Number(e.target.value))}
                    className={inputClass}
                  >
                    {[3, 5, 8, 12].map((k) => (
                      <option key={k} value={k}>
                        {k}
                      </option>
                    ))}
                  </select>
                </label>
                <label className="flex items-center gap-1.5">
                  {t('hubPages.skillCorpus.category')}
                  <select
                    value={matchCategory}
                    onChange={(e) => setMatchCategory(e.target.value)}
                    className={inputClass}
                  >
                    <option value="ALL">{t('hubPages.skillCorpus.autoAll')}</option>
                    {stats?.categories.map((c) => (
                      <option key={c.id} value={c.id}>
                        {c.id}
                      </option>
                    ))}
                  </select>
                </label>
                <label className="flex items-center gap-1.5">
                  <input
                    type="checkbox"
                    checked={matchGreenOnly}
                    onChange={(e) => setMatchGreenOnly(e.target.checked)}
                    className="rounded border-[var(--app-control-stroke)]"
                  />
                  {t('hubPages.skillCorpus.greenOnly')}
                </label>
              </div>
            </div>

            {matchResult && (
              <div className="grid gap-4 lg:grid-cols-2">
                <div className="space-y-2.5">
                  <p className="text-xs font-medium text-[var(--app-secondary)]">
                    {t('hubPages.skillCorpus.matchedSummary', {
                      count: matchResult.matches.length,
                      pool: matchResult.candidate_pool,
                    })}
                  </p>
                  {matchResult.matches.length === 0 ? (
                    <div className="rounded-xl border border-dashed border-[var(--app-stroke)] p-6 text-center text-xs text-[var(--app-secondary)]">
                      {t('hubPages.skillCorpus.noMatches')}
                    </div>
                  ) : (
                    matchResult.matches.map((m) => (
                      <div
                        key={m.skill.skill_id}
                        className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-3.5"
                      >
                        <div className="flex items-start justify-between gap-2">
                          <div className="min-w-0">
                            <div className="flex flex-wrap items-center gap-1.5">
                              <button
                                type="button"
                                onClick={() => void inspectSkill(m.skill.skill_id)}
                                className="truncate text-sm font-semibold text-[var(--app-text)] hover:text-[var(--app-accent)]"
                              >
                                {m.skill.name}
                              </button>
                              <span className="rounded bg-[var(--app-accent-soft)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--app-accent)]">
                                {m.skill.category}
                              </span>
                              <span className={`rounded px-1.5 py-0.5 text-[10px] font-medium ${licenseBadgeClass(m.skill.license_tier)}`}>
                                {m.skill.license}
                              </span>
                            </div>
                            <p className="mt-1 line-clamp-2 text-xs text-[var(--app-secondary)]">
                              {m.skill.description}
                            </p>
                          </div>
                          <div className="shrink-0 text-right">
                            <p className="font-mono text-sm font-semibold text-[var(--app-accent)]">
                              {m.score.toFixed(2)}
                            </p>
                            <p className="text-[10px] text-[var(--app-secondary)]">q={m.skill.quality_score.toFixed(2)}</p>
                          </div>
                        </div>
                        <div className="mt-2.5 flex flex-wrap items-center justify-between gap-2">
                          <div className="flex flex-wrap gap-1">
                            {m.matched_terms.map((term) => (
                              <span
                                key={term}
                                className="rounded bg-[var(--app-layer)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--app-secondary)]"
                              >
                                {term}
                              </span>
                            ))}
                          </div>
                          <button
                            type="button"
                            onClick={() => void installToLibrary(m.skill.skill_id)}
                            className="inline-flex items-center gap-1 rounded-md border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2 py-1 text-[11px] font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)]"
                          >
                            <Plus className="h-3 w-3" />
                            {t('hubPages.skillCorpus.install')}
                          </button>
                        </div>
                      </div>
                    ))
                  )}
                </div>

                <div className="flex flex-col rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)]">
                  <div className="flex items-center justify-between border-b border-[var(--app-stroke)] px-3.5 py-2.5">
                    <div>
                      <p className="text-xs font-semibold text-[var(--app-text)]">
                        {t('hubPages.skillCorpus.contextPack')}
                      </p>
                      <p className="text-[10px] text-[var(--app-secondary)]">
                        {t('hubPages.skillCorpus.tokensApprox', { count: matchResult.estimated_tokens })}
                      </p>
                    </div>
                    <button
                      type="button"
                      onClick={() => void copyContext()}
                      disabled={!matchResult.context_markdown}
                      className="inline-flex items-center gap-1 rounded-md border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2.5 py-1 text-xs font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)] disabled:opacity-40"
                    >
                      {copiedContext ? <Check className="h-3.5 w-3.5 text-emerald-500" /> : <Copy className="h-3.5 w-3.5" />}
                      {copiedContext ? t('common.copied') : t('common.copy')}
                    </button>
                  </div>
                  <pre className="max-h-[460px] flex-1 overflow-auto whitespace-pre-wrap p-3.5 font-mono text-[11px] leading-relaxed text-[var(--app-text)]">
                    {matchResult.context_markdown || t('hubPages.skillCorpus.noContext')}
                  </pre>
                </div>
              </div>
            )}
          </div>
        )}

        {tab === 'corpus' && (
          <div className="space-y-3">
            <div className="flex flex-wrap items-center gap-2 rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-3">
              <Filter className="h-4 w-4 text-[var(--app-secondary)]" />
              <input
                type="text"
                value={searchQ}
                onChange={(e) => setSearchQ(e.target.value)}
                placeholder={t('hubPages.skillCorpus.searchPlaceholder')}
                className={`min-w-[200px] flex-1 ${inputClass}`}
              />
              <select
                value={filterCat}
                onChange={(e) => setFilterCat(e.target.value)}
                className={inputClass}
              >
                <option value="ALL">{t('hubPages.skillCorpus.allCategories')}</option>
                {stats?.categories.map((c) => (
                  <option key={c.id} value={c.id}>
                    {c.id} ({stats.by_category[c.id] ?? 0})
                  </option>
                ))}
              </select>
              <select
                value={filterLic}
                onChange={(e) => setFilterLic(e.target.value)}
                className={inputClass}
              >
                <option value="ALL">{t('hubPages.skillCorpus.allLicenses')}</option>
                <option value="GREEN">GREEN</option>
                <option value="YELLOW">YELLOW</option>
                <option value="RED">RED</option>
                <option value="UNKNOWN">UNKNOWN</option>
              </select>
              <label className="flex items-center gap-1.5 text-xs text-[var(--app-secondary)]">
                <input
                  type="checkbox"
                  checked={includeDeleted}
                  onChange={(e) => setIncludeDeleted(e.target.checked)}
                />
                {t('hubPages.skillCorpus.showDeleted')}
              </label>
            </div>

            {loadingSkills ? (
              <div className="flex h-40 items-center justify-center">
                <Loader2 className="h-5 w-5 animate-spin text-[var(--app-secondary)]" />
              </div>
            ) : skills.length === 0 ? (
              <div className="rounded-xl border border-dashed border-[var(--app-stroke)] p-10 text-center text-xs text-[var(--app-secondary)]">
                {t('hubPages.skillCorpus.corpusEmpty')}
              </div>
            ) : (
              <div className="grid gap-3 md:grid-cols-2 xl:grid-cols-3">
                {skills.map((skill) => (
                  <div
                    key={skill.skill_id}
                    className={`flex flex-col rounded-xl border p-3.5 transition ${
                      skill.deleted
                        ? 'border-red-500/30 bg-red-500/5'
                        : 'border-[var(--app-stroke)] bg-[var(--app-surface)] hover:border-[var(--app-accent)]'
                    }`}
                  >
                    <div className="flex items-start justify-between gap-2">
                      <button
                        type="button"
                        onClick={() => void inspectSkill(skill.skill_id)}
                        className="truncate text-left text-sm font-semibold text-[var(--app-text)] hover:text-[var(--app-accent)]"
                      >
                        {skill.name}
                      </button>
                      <span className="shrink-0 font-mono text-xs font-semibold text-[var(--app-accent)]">
                        {skill.quality_score.toFixed(2)}
                      </span>
                    </div>
                    <p className="mt-1 line-clamp-2 text-xs text-[var(--app-secondary)]">
                      {skill.description || t('hubPages.skillCorpus.noDescription')}
                    </p>
                    <div className="mt-2.5 flex flex-wrap gap-1">
                      <span className="rounded bg-[var(--app-accent-soft)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--app-accent)]">
                        {skill.category}
                      </span>
                      <span className={`rounded px-1.5 py-0.5 text-[10px] font-medium ${licenseBadgeClass(skill.license_tier)}`}>
                        {skill.license}
                      </span>
                      <span className="rounded bg-[var(--app-layer)] px-1.5 py-0.5 text-[10px] text-[var(--app-secondary)]">
                        {skill.source}
                      </span>
                      {skill.deleted && (
                        <span className="rounded bg-red-500/15 px-1.5 py-0.5 text-[10px] font-medium text-red-700 dark:text-red-300">
                          {skill.superseded_by
                            ? t('hubPages.skillCorpus.dedupMerged')
                            : t('hubPages.skillCorpus.safetyBlocked')}
                        </span>
                      )}
                    </div>
                    <div className="mt-3 space-y-1">
                      <FacetBar label={t('hubPages.skillCorpus.facetUtility')} value={skill.quality_subscores.utility} color="bg-sky-500" />
                      <FacetBar label={t('hubPages.skillCorpus.facetRobust')} value={skill.quality_subscores.robustness} color="bg-blue-600" />
                      <FacetBar label={t('hubPages.skillCorpus.facetSafety')} value={skill.quality_subscores.safety} color={skill.quality_subscores.safety < 5 ? 'bg-red-500' : 'bg-emerald-500'} />
                    </div>
                    <div className="mt-3 flex items-center justify-between border-t border-[var(--app-stroke)] pt-2.5">
                      <span className="text-[10px] text-[var(--app-secondary)]">
                        {t('hubPages.skillCorpus.tokensApprox', { count: skill.body_tokens })}
                      </span>
                      <div className="flex items-center gap-1.5">
                        {!skill.deleted && (
                          <button
                            type="button"
                            onClick={() => void installToLibrary(skill.skill_id)}
                            className="inline-flex items-center gap-1 rounded px-2 py-1 text-[11px] font-medium text-[var(--app-accent)] hover:bg-[var(--app-accent-soft)]"
                          >
                            <Plus className="h-3 w-3" />
                            {t('hubPages.skillCorpus.install')}
                          </button>
                        )}
                        <button
                          type="button"
                          onClick={() => void deleteSkill(skill.skill_id)}
                          className="rounded p-1 text-[var(--app-secondary)] hover:bg-red-500/10 hover:text-red-600"
                          title={t('hubPages.skillCorpus.delete')}
                        >
                          <Trash2 className="h-3.5 w-3.5" />
                        </button>
                      </div>
                    </div>
                  </div>
                ))}
              </div>
            )}
          </div>
        )}

        {tab === 'pipeline' && (
          <div className="mx-auto max-w-5xl space-y-5">
            {/* Sources Registry */}
            <section className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
              <h2 className="mb-3 text-sm font-semibold text-[var(--app-text)]">
                {t('hubPages.skillCorpus.sourcesTitle')}
              </h2>
              <div className="space-y-2">
                {stats?.sources.map((src) => (
                  <div
                    key={src.id}
                    className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] px-3 py-2 text-xs"
                  >
                    <div className="min-w-0">
                      <div className="flex items-center gap-2">
                        <span className="font-semibold text-[var(--app-text)]">{src.label}</span>
                        <span className="rounded bg-[var(--app-surface)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--app-secondary)]">
                          {src.kind}
                        </span>
                        <span className="text-[11px] text-[var(--app-secondary)]">
                          {t('hubPages.skillCorpus.skillsCount', { count: src.skill_count })}
                        </span>
                      </div>
                      <p className="truncate font-mono text-[11px] text-[var(--app-secondary)]">{src.location}</p>
                      {src.last_error && (
                        <p className="text-[11px] text-red-600 dark:text-red-400">{src.last_error}</p>
                      )}
                    </div>
                    <button
                      type="button"
                      onClick={() => void invoke('skillcorpus_delete_source', { id: src.id })}
                      className="rounded p-1.5 text-[var(--app-secondary)] hover:bg-red-500/10 hover:text-red-600"
                      title={t('hubPages.skillCorpus.removeSource')}
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </button>
                  </div>
                ))}
              </div>
              <div className="mt-4 grid gap-2 sm:grid-cols-5">
                <input
                  value={newSourceId}
                  onChange={(e) => setNewSourceId(e.target.value)}
                  placeholder={t('hubPages.skillCorpus.sourceIdPlaceholder')}
                  className={inputClass}
                />
                <input
                  value={newSourceLabel}
                  onChange={(e) => setNewSourceLabel(e.target.value)}
                  placeholder={t('hubPages.skillCorpus.displayLabel')}
                  className={inputClass}
                />
                <select
                  value={newSourceKind}
                  onChange={(e) => setNewSourceKind(e.target.value as 'github' | 'local' | 'skillhub')}
                  className={inputClass}
                >
                  <option value="github">{t('hubPages.skillCorpus.kindGithub')}</option>
                  <option value="local">{t('hubPages.skillCorpus.kindLocal')}</option>
                  <option value="skillhub">{t('hubPages.skillCorpus.kindSkillhub')}</option>
                </select>
                <div className="flex gap-1">
                  <input
                    value={newSourceLoc}
                    onChange={(e) => setNewSourceLoc(e.target.value)}
                    placeholder={newSourceKind === 'github' ? 'owner/repo' : '/path/to/skills'}
                    className={`min-w-0 flex-1 ${inputClass}`}
                  />
                  {newSourceKind === 'local' && (
                    <button
                      type="button"
                      onClick={() => {
                        void open({ directory: true }).then((picked) => {
                          if (typeof picked === 'string') setNewSourceLoc(picked)
                        })
                      }}
                      className="rounded-md border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2 text-xs text-[var(--app-text)] hover:bg-[var(--app-hover)]"
                    >
                      {t('hubPages.skillCorpus.browse')}
                    </button>
                  )}
                </div>
                <button
                  type="button"
                  onClick={() => void addSource()}
                  className="inline-flex items-center justify-center gap-1 rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700"
                >
                  <Plus className="h-3.5 w-3.5" />
                  {t('hubPages.skillCorpus.addSource')}
                </button>
              </div>
              <div className="mt-2 flex items-center gap-2 text-[11px] text-[var(--app-secondary)]">
                {t('hubPages.skillCorpus.licenseHint')}
                <input
                  value={newSourceLic}
                  onChange={(e) => setNewSourceLic(e.target.value)}
                  className={`w-28 py-0.5 ${inputClass}`}
                />
              </div>
            </section>

            {/* Live EverMind SkillHub Search */}
            <section className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
              <h2 className="mb-2 text-sm font-semibold text-[var(--app-text)]">
                {t('hubPages.skillCorpus.skillHubTitle')}
              </h2>
              <div className="flex gap-2">
                <input
                  value={hubQuery}
                  onChange={(e) => setHubQuery(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter') void searchSkillHub()
                  }}
                  placeholder={t('hubPages.skillCorpus.skillHubPlaceholder')}
                  className={`flex-1 ${inputClass}`}
                />
                <button
                  type="button"
                  onClick={() => void searchSkillHub()}
                  disabled={hubLoading}
                  className="inline-flex items-center gap-1 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] px-3 py-1.5 text-xs font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)]"
                >
                  {hubLoading ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Globe className="h-3.5 w-3.5" />}
                  {t('hubPages.skillCorpus.search')}
                </button>
              </div>
              {hubResults.length > 0 && (
                <div className="mt-3 space-y-2">
                  {hubResults.map((item) => (
                    <div
                      key={item.skill_id || item.name}
                      className="flex items-start justify-between gap-2 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] p-2.5 text-xs"
                    >
                      <div className="min-w-0">
                        <p className="font-semibold text-[var(--app-text)]">{item.name}</p>
                        <p className="line-clamp-2 text-[11px] text-[var(--app-secondary)]">{item.description}</p>
                      </div>
                      {item.body && (
                        <button
                          type="button"
                          onClick={() => {
                            void invoke('skillcorpus_ingest_raw', {
                              input: {
                                name: item.name,
                                description: item.description,
                                content: item.body,
                                source: 'evermind-skillhub',
                                source_url: item.source_url,
                                license: item.license || 'Apache-2.0',
                                has_scripts: false,
                                has_references: false,
                              },
                            }).then(() => flash('ok', `Imported ${item.name}`))
                          }}
                          className="shrink-0 rounded-md bg-blue-600 px-2 py-1 text-[11px] font-medium text-white hover:bg-blue-700"
                        >
                          {t('hubPages.skillCorpus.importBtn')}
                        </button>
                      )}
                    </div>
                  ))}
                </div>
              )}
            </section>

            {/* Raw SKILL.md ingest */}
            <section className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
              <h2 className="mb-2 text-sm font-semibold text-[var(--app-text)]">
                {t('hubPages.skillCorpus.rawTitle')}
              </h2>
              <textarea
                value={rawContent}
                onChange={(e) => setRawContent(e.target.value)}
                rows={7}
                placeholder={'---\nname: my-skill\ndescription: Does something useful\nlicense: MIT\n---\n\n# My Skill\n...'}
                className={`w-full font-mono ${inputClass}`}
              />
              <div className="mt-2 flex flex-wrap items-center gap-2">
                <input
                  value={rawSource}
                  onChange={(e) => setRawSource(e.target.value)}
                  placeholder={t('hubPages.skillCorpus.sourcePlaceholder')}
                  className={`w-32 ${inputClass}`}
                />
                <input
                  value={rawLicense}
                  onChange={(e) => setRawLicense(e.target.value)}
                  placeholder={t('hubPages.skillCorpus.licensePlaceholder')}
                  className={`w-28 ${inputClass}`}
                />
                <button
                  type="button"
                  onClick={() => void ingestRaw()}
                  disabled={!rawContent.trim()}
                  className="ml-auto rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700 disabled:opacity-50"
                >
                  {t('hubPages.skillCorpus.runGatesIngest')}
                </button>
              </div>
            </section>
          </div>
        )}

        {tab === 'gates' && (
          <div className="mx-auto max-w-5xl space-y-5">
            <section className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
              <h2 className="mb-3 text-sm font-semibold text-[var(--app-text)]">
                {t('hubPages.skillCorpus.safetyRulesTitle')} (<code>blocked.*</code>)
              </h2>
              <div className="space-y-1.5">
                {stats?.blocked_patterns.map((p) => (
                  <div
                    key={p.name}
                    className="flex items-center justify-between gap-2 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] px-3 py-2 text-xs"
                  >
                    <div className="min-w-0">
                      <span className="font-mono font-semibold text-red-700 dark:text-red-400">
                        {p.name}
                      </span>
                      <span className="ml-2 font-mono text-[var(--app-secondary)]">{p.pattern}</span>
                    </div>
                    <button
                      type="button"
                      onClick={() => void invoke('skillcorpus_delete_blocked_pattern', { name: p.name })}
                      className="rounded p-1 text-[var(--app-secondary)] hover:bg-red-500/10 hover:text-red-600"
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </button>
                  </div>
                ))}
              </div>
              <div className="mt-3 flex flex-wrap gap-2">
                <input
                  value={patName}
                  onChange={(e) => setPatName(e.target.value)}
                  placeholder={t('hubPages.skillCorpus.ruleNamePlaceholder')}
                  className={`w-56 ${inputClass}`}
                />
                <input
                  value={patRegex}
                  onChange={(e) => setPatRegex(e.target.value)}
                  placeholder={t('hubPages.skillCorpus.regexPlaceholder')}
                  className={`min-w-[200px] flex-1 font-mono ${inputClass}`}
                />
                <button
                  type="button"
                  onClick={() => void addBlockedPattern()}
                  className="rounded-lg bg-red-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-red-500"
                >
                  {t('hubPages.skillCorpus.addRule')}
                </button>
              </div>
            </section>

            <section className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-4">
              <h2 className="mb-3 text-sm font-semibold text-[var(--app-text)]">
                {t('hubPages.skillCorpus.taxonomyTitle')}
              </h2>
              <div className="grid gap-2 sm:grid-cols-2 lg:grid-cols-4">
                {stats?.categories.map((cat) => (
                  <div
                    key={cat.id}
                    className="rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] p-2.5"
                  >
                    <div className="flex items-center justify-between">
                      <span className="font-mono text-xs font-semibold text-[var(--app-accent)]">
                        {cat.id}
                      </span>
                      <span className="font-mono text-xs text-[var(--app-text)]">
                        {stats.by_category[cat.id] ?? 0}
                      </span>
                    </div>
                    <p className="mt-1 text-[10px] leading-snug text-[var(--app-secondary)]">
                      {cat.description}
                    </p>
                  </div>
                ))}
              </div>
            </section>
          </div>
        )}
      </div>

      {/* Detail modal */}
      {detailSkill && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-4 backdrop-blur-xs"
          role="dialog"
          aria-modal="true"
        >
          <div className="flex max-h-[85vh] w-full max-w-3xl flex-col overflow-hidden rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] shadow-2xl">
            <div className="flex items-start justify-between gap-2 border-b border-[var(--app-stroke)] px-4 py-3">
              <div className="min-w-0">
                <div className="flex flex-wrap items-center gap-2">
                  <h2 className="text-base font-semibold text-[var(--app-text)]">
                    {detailSkill.name}
                  </h2>
                  <span className="rounded bg-[var(--app-accent-soft)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--app-accent)]">
                    {detailSkill.category}
                  </span>
                  <span className={`rounded px-1.5 py-0.5 text-[10px] font-medium ${licenseBadgeClass(detailSkill.license_tier)}`}>
                    {detailSkill.license} ({detailSkill.license_tier})
                  </span>
                </div>
                <p className="mt-0.5 font-mono text-[10px] text-[var(--app-secondary)]">{detailSkill.skill_id}</p>
              </div>
              <button
                type="button"
                onClick={() => setDetailSkill(null)}
                className="rounded p-1 text-[var(--app-secondary)] hover:bg-[var(--app-hover)]"
                aria-label={t('common.close')}
              >
                <X className="h-4 w-4" />
              </button>
            </div>
            <div className="flex-1 overflow-y-auto p-4">
              <p className="mb-3 text-sm text-[var(--app-text)]">
                {detailSkill.description}
              </p>
              <div className="mb-4 grid gap-2 rounded-lg bg-[var(--app-layer)] p-3 sm:grid-cols-3">
                <FacetBar label={t('hubPages.skillCorpus.facetUtility')} value={detailSkill.quality_subscores.utility} color="bg-sky-500" />
                <FacetBar label={t('hubPages.skillCorpus.facetRobust')} value={detailSkill.quality_subscores.robustness} color="bg-blue-600" />
                <FacetBar label={t('hubPages.skillCorpus.facetSafety')} value={detailSkill.quality_subscores.safety} color="bg-emerald-500" />
              </div>
              {(detailSkill.safety_flags.length > 0 || detailSkill.quality_subscores.flags.length > 0) && (
                <div className="mb-3 flex flex-wrap gap-1.5">
                  {[...detailSkill.quality_subscores.flags, ...detailSkill.safety_flags].map((f) => (
                    <span
                      key={f}
                      className="rounded bg-red-500/15 px-2 py-0.5 font-mono text-[10px] text-red-700 dark:text-red-300"
                    >
                      {f}
                    </span>
                  ))}
                </div>
              )}
              <pre className="whitespace-pre-wrap rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] p-3 font-mono text-xs leading-relaxed text-[var(--app-text)]">
                {detailSkill.body || t('hubPages.skillCorpus.emptyBody')}
              </pre>
            </div>
            <div className="flex items-center justify-between border-t border-[var(--app-stroke)] px-4 py-3">
              {detailSkill.source_url ? (
                <a
                  href={detailSkill.source_url}
                  target="_blank"
                  rel="noreferrer"
                  className="inline-flex items-center gap-1 text-xs text-[var(--app-accent)] hover:underline"
                >
                  {t('hubPages.skillCorpus.source')} <ExternalLink className="h-3 w-3" />
                </a>
              ) : (
                <span className="text-[11px] text-[var(--app-secondary)]">sha256: {detailSkill.content_hash.slice(0, 12)}</span>
              )}
              <div className="flex gap-2">
                {!detailSkill.deleted && (
                  <button
                    type="button"
                    onClick={() => void installToLibrary(detailSkill.skill_id)}
                    className="inline-flex items-center gap-1 rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700"
                  >
                    <Plus className="h-3.5 w-3.5" />
                    {t('hubPages.skillCorpus.installFull')}
                  </button>
                )}
              </div>
            </div>
          </div>
        </div>
      )}
    </div>
  )
}
