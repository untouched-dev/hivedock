import { useCallback, useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import {
  Check,
  Hand,
  HelpCircle,
  MessageSquare,
  Plus,
  RefreshCw,
  Send,
  ShieldCheck,
  Undo2,
  X,
} from 'lucide-react'
import { invoke, listen } from '../lib/webBridge'

interface WsPod {
  id: string
  name: string
  topic: string
  members: string[]
}

interface WsMessage {
  id: string
  pod_id: string
  author: string
  body: string
  mentions: string[]
  claimed_by?: string | null
  card_kind?: string | null
  created_at: string
}

interface WsApproval {
  id: string
  action: string
  requested_by: string
  risk: string
  payload_summary: string
  target?: string
  status: string
}

interface BoardQuestion {
  id: string
  question: string
  asked_by: string
  status: string
  answer?: string | null
}

const MENTION_AGENTS = ['@claude', '@codex', '@gemini', '@opencode']

function formatTime(iso: string, locale: string) {
  const date = new Date(iso)
  if (!Number.isFinite(date.getTime())) return ''
  return date.toLocaleTimeString(locale, { hour: '2-digit', minute: '2-digit' })
}

export function AgentPods({ active = true }: { active?: boolean }) {
  const { t, i18n } = useTranslation()
  const [tab, setTab] = useState<'pods' | 'questions' | 'approvals'>('pods')
  const [pods, setPods] = useState<WsPod[]>([])
  const [podId, setPodId] = useState('pod-general')
  const [messages, setMessages] = useState<WsMessage[]>([])
  const [approvals, setApprovals] = useState<WsApproval[]>([])
  const [questions, setQuestions] = useState<BoardQuestion[]>([])
  const [error, setError] = useState<string | null>(null)
  const [busy, setBusy] = useState(false)

  // Composer / forms
  const [draft, setDraft] = useState('')
  const [claimActor, setClaimActor] = useState('admin')
  const [newPodOpen, setNewPodOpen] = useState(false)
  const [newPodName, setNewPodName] = useState('')
  const [newPodTopic, setNewPodTopic] = useState('')

  const [newQuestion, setNewQuestion] = useState('')
  const [answerDrafts, setAnswerDrafts] = useState<Record<string, string>>({})

  const [newApprovalAction, setNewApprovalAction] = useState('')
  const [newApprovalRisk, setNewApprovalRisk] = useState<'low' | 'medium' | 'high'>('medium')
  const [newApprovalTarget, setNewApprovalTarget] = useState('')

  const refresh = useCallback(async () => {
    try {
      const [p, m, a, q] = await Promise.all([
        invoke<WsPod[]>('ws_pods_list'),
        invoke<WsMessage[]>('ws_pod_messages', { pod_id: podId }),
        invoke<WsApproval[]>('ws_approvals_list', { status: 'all' }),
        invoke<BoardQuestion[]>('hippo_question_list', { status: 'all' }),
      ])
      setPods(p)
      setMessages(m)
      setApprovals(a)
      setQuestions(q)
      if (p.length > 0 && !p.some((item) => item.id === podId)) {
        setPodId(p[0].id)
      }
      setError(null)
    } catch (cause) {
      setError(String(cause))
    }
  }, [podId])

  useEffect(() => {
    if (!active) return
    void refresh()
  }, [active, refresh])

  useEffect(() => {
    let u1: (() => void) | undefined
    let u2: (() => void) | undefined
    void listen('workspace-updated', () => void refresh()).then((fn) => { u1 = fn })
    void listen('hippo-memory-updated', () => void refresh()).then((fn) => { u2 = fn })
    return () => { u1?.(); u2?.() }
  }, [refresh])

  async function runAction(action: () => Promise<void>) {
    setBusy(true)
    setError(null)
    try {
      await action()
      await refresh()
    } catch (cause) {
      setError(String(cause))
    } finally {
      setBusy(false)
    }
  }

  async function createPod() {
    if (!newPodName.trim()) return
    await runAction(async () => {
      const created = await invoke<WsPod>('ws_pod_create', {
        name: newPodName.trim(),
        topic: newPodTopic.trim() || null,
      })
      setPodId(created.id)
      setNewPodName('')
      setNewPodTopic('')
      setNewPodOpen(false)
    })
  }

  async function send() {
    if (!draft.trim()) return
    const text = draft.trim()
    await runAction(async () => {
      await invoke('ws_pod_post', { pod_id: podId, author: 'admin', body: text })
      setDraft('')
    })
  }

  async function toggleClaim(msg: WsMessage) {
    await runAction(async () => {
      if (msg.claimed_by) {
        await invoke('ws_pod_claim', { message_id: msg.id, agent: null })
      } else {
        await invoke('ws_pod_claim', { message_id: msg.id, agent: claimActor })
      }
    })
  }

  async function postQuestion() {
    if (!newQuestion.trim()) return
    const q = newQuestion.trim()
    await runAction(async () => {
      await invoke('hippo_question_post', { question: q, asked_by: 'admin' })
      setNewQuestion('')
    })
  }

  async function resolveQuestion(id: string, dismiss: boolean) {
    const answer = (answerDrafts[id] ?? '').trim()
    if (!dismiss && !answer) return
    await runAction(async () => {
      await invoke('hippo_question_resolve', {
        id,
        answer: dismiss ? (answer || '-') : answer,
        dismiss,
      })
      setAnswerDrafts((prev) => {
        const next = { ...prev }
        delete next[id]
        return next
      })
    })
  }

  async function createApproval() {
    if (!newApprovalAction.trim()) return
    await runAction(async () => {
      await invoke('ws_approval_create', {
        action: newApprovalAction.trim(),
        requested_by: 'admin',
        risk: newApprovalRisk,
        target: newApprovalTarget.trim() || 'workspace',
        params_json: JSON.stringify({ target: newApprovalTarget.trim() || 'workspace' }),
        ttl_minutes: 60,
      })
      setNewApprovalAction('')
      setNewApprovalTarget('')
    })
  }

  async function resolveApproval(id: string, approve: boolean) {
    await runAction(async () => {
      await invoke('ws_approval_resolve', { id, approve })
    })
  }

  const activePod = pods.find((p) => p.id === podId)
  const pendingApprovals = approvals.filter((a) => a.status === 'pending').length

  return (
    <div className="flex h-full flex-col bg-[var(--app-canvas)]">
      <header className="fluent-page-header border-b border-[var(--app-stroke)] bg-[var(--app-surface)] px-[var(--app-page-gutter)] py-4">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="min-w-0">
            <h1 className="font-semibold text-[var(--app-text)]">{t('hubPages.agentPods.title')}</h1>
            <p className="mt-0.5 text-xs text-[var(--app-secondary)]">{t('hubPages.agentPods.subtitle')}</p>
            {activePod && (
              <div className="mt-2 flex flex-wrap items-center gap-1.5 text-[11px] text-[var(--app-secondary)]">
                <span>{activePod.topic}</span>
                {activePod.members.map((member) => (
                  <span
                    key={member}
                    className="rounded bg-[var(--app-layer)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--app-text)]"
                  >
                    {member}
                  </span>
                ))}
              </div>
            )}
          </div>
          <div className="flex flex-wrap items-center gap-1.5">
            {pods.map((p) => (
              <button
                key={p.id}
                type="button"
                onClick={() => setPodId(p.id)}
                className={`rounded-lg px-2.5 py-1.5 text-xs font-medium ${podId === p.id ? 'bg-blue-600 text-white' : 'border border-[var(--app-stroke)] bg-[var(--app-surface)] text-[var(--app-secondary)] hover:bg-[var(--app-hover)]'}`}
              >
                #{p.name}
              </button>
            ))}
            <button
              type="button"
              onClick={() => setNewPodOpen((v) => !v)}
              className="inline-flex items-center gap-1 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2.5 py-1.5 text-xs font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)]"
            >
              <Plus className="h-3.5 w-3.5" aria-hidden="true" />
              {t('hubPages.agentPods.newPod')}
            </button>
            <button
              type="button"
              onClick={() => void refresh()}
              aria-label={t('common.reload')}
              title={t('common.reload')}
              className="inline-flex items-center justify-center rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] p-1.5 text-[var(--app-secondary)] hover:bg-[var(--app-hover)] hover:text-[var(--app-text)]"
            >
              <RefreshCw className="h-3.5 w-3.5" aria-hidden="true" />
            </button>
          </div>
        </div>

        {newPodOpen && (
          <div className="mt-3 flex flex-wrap items-center gap-2 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] p-3">
            <input
              value={newPodName}
              onChange={(e) => setNewPodName(e.target.value)}
              onKeyDown={(e) => { if (e.key === 'Enter') void createPod() }}
              placeholder={t('hubPages.agentPods.podNamePlaceholder')}
              className="min-w-40 rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2.5 py-1.5 text-xs text-[var(--app-text)]"
            />
            <input
              value={newPodTopic}
              onChange={(e) => setNewPodTopic(e.target.value)}
              onKeyDown={(e) => { if (e.key === 'Enter') void createPod() }}
              placeholder={t('hubPages.agentPods.podTopicPlaceholder')}
              className="min-w-60 flex-1 rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2.5 py-1.5 text-xs text-[var(--app-text)]"
            />
            <button
              type="button"
              disabled={busy || !newPodName.trim()}
              onClick={() => void createPod()}
              className="rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700 disabled:opacity-50"
            >
              {t('hubPages.agentPods.createPod')}
            </button>
            <button
              type="button"
              onClick={() => setNewPodOpen(false)}
              className="rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2.5 py-1.5 text-xs text-[var(--app-secondary)] hover:bg-[var(--app-hover)]"
            >
              {t('common.cancel')}
            </button>
          </div>
        )}
      </header>

      <div
        role="tablist"
        aria-label={t('hubPages.agentPods.title')}
        className="flex items-center gap-1 border-b border-[var(--app-stroke)] bg-[var(--app-surface)] px-[var(--app-page-gutter)]"
      >
        {([
          { id: 'pods', label: t('hubPages.agentPods.tabPods', { count: messages.length }), icon: MessageSquare },
          { id: 'questions', label: t('hubPages.agentPods.tabQuestions', { count: questions.length }), icon: HelpCircle },
          { id: 'approvals', label: t('hubPages.agentPods.tabApprovals', { count: pendingApprovals }), icon: ShieldCheck },
        ] as const).map((item) => (
          <button
            key={item.id}
            type="button"
            role="tab"
            aria-selected={tab === item.id}
            onClick={() => setTab(item.id)}
            className={`inline-flex items-center gap-1.5 border-b-2 px-3 py-2.5 text-xs font-medium transition-colors ${tab === item.id ? 'border-[var(--app-accent)] text-[var(--app-accent)]' : 'border-transparent text-[var(--app-secondary)] hover:text-[var(--app-text)]'}`}
          >
            <item.icon className="h-3.5 w-3.5" aria-hidden="true" />
            {item.label}
          </button>
        ))}
      </div>

      {error && (
        <div
          role="alert"
          className="mx-[var(--app-page-gutter)] mt-4 flex items-center justify-between gap-2 rounded-lg border border-red-300 bg-red-50 px-3 py-2 text-xs text-red-700 dark:border-red-500/30 dark:bg-red-500/10 dark:text-red-300"
        >
          <span className="min-w-0 break-all">{error}</span>
          <button type="button" onClick={() => setError(null)} aria-label={t('common.close')}>
            <X className="h-3.5 w-3.5" />
          </button>
        </div>
      )}

      <div role="tabpanel" className="flex flex-1 flex-col overflow-hidden px-[var(--app-page-gutter)] py-5">
        {tab === 'pods' && (
          <div className="flex flex-1 flex-col overflow-hidden rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)]">
            <div className="flex-1 space-y-2.5 overflow-y-auto p-4">
              {messages.length === 0 ? (
                <div className="rounded-xl border border-dashed border-[var(--app-control-stroke)] p-8 text-center text-xs text-[var(--app-secondary)]">
                  {t('hubPages.agentPods.emptyMessages')}
                </div>
              ) : messages.map((m) => (
                <div key={m.id} className="rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] p-3 text-xs">
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="flex items-center gap-2">
                      <span className="font-semibold text-[var(--app-text)]">{m.author}</span>
                      <span className="text-[10px] text-[var(--app-secondary)]">{formatTime(m.created_at, i18n.language)}</span>
                    </div>
                    <div className="flex items-center gap-1.5">
                      {m.claimed_by && (
                        <span className="rounded bg-amber-500/15 px-1.5 py-0.5 text-[10px] text-amber-800 dark:text-amber-300">
                          {t('hubPages.agentPods.claimed', { agent: m.claimed_by })}
                        </span>
                      )}
                      <button
                        type="button"
                        disabled={busy}
                        onClick={() => void toggleClaim(m)}
                        className="inline-flex items-center gap-1 rounded border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2 py-0.5 text-[10px] font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)] disabled:opacity-50"
                      >
                        {m.claimed_by ? <Undo2 className="h-3 w-3" /> : <Hand className="h-3 w-3" />}
                        {t(m.claimed_by ? 'hubPages.agentPods.releaseClaim' : 'hubPages.agentPods.claim')}
                      </button>
                    </div>
                  </div>
                  <p className="mt-1.5 whitespace-pre-wrap text-[var(--app-text)]">{m.body}</p>
                  {m.mentions.length > 0 && (
                    <div className="mt-1.5 flex flex-wrap gap-1">
                      {m.mentions.map((mt) => (
                        <span key={mt} className="rounded bg-[var(--app-accent-soft)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--app-accent)]">{mt}</span>
                      ))}
                    </div>
                  )}
                </div>
              ))}
            </div>
            <div className="space-y-2 border-t border-[var(--app-stroke)] p-3">
              <div className="flex flex-wrap items-center justify-between gap-2 text-[11px]">
                <div className="flex flex-wrap items-center gap-1">
                  {MENTION_AGENTS.map((mention) => (
                    <button
                      key={mention}
                      type="button"
                      onClick={() => setDraft((prev) => `${prev}${prev && !prev.endsWith(' ') ? ' ' : ''}${mention} `)}
                      className="rounded border border-[var(--app-stroke)] bg-[var(--app-layer)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--app-accent)] hover:bg-[var(--app-hover)]"
                    >
                      {mention}
                    </button>
                  ))}
                </div>
                <label className="flex items-center gap-1.5 text-[10px] text-[var(--app-secondary)]">
                  <span>{t('hubPages.agentPods.claimAs')}</span>
                  <select
                    value={claimActor}
                    onChange={(e) => setClaimActor(e.target.value)}
                    className="rounded border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-1.5 py-0.5 text-[10px] text-[var(--app-text)]"
                  >
                    <option value="admin">admin</option>
                    <option value="claude">claude</option>
                    <option value="codex">codex</option>
                    <option value="gemini">gemini</option>
                    <option value="opencode">opencode</option>
                  </select>
                </label>
              </div>
              <div className="flex gap-2">
                <input
                  value={draft}
                  onChange={(e) => setDraft(e.target.value)}
                  onKeyDown={(e) => { if (e.key === 'Enter') void send() }}
                  placeholder={t('hubPages.agentPods.msgPlaceholder')}
                  className="flex-1 rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-3 py-1.5 text-xs text-[var(--app-text)]"
                />
                <button
                  type="button"
                  disabled={busy || !draft.trim()}
                  onClick={() => void send()}
                  className="inline-flex items-center gap-1 rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700 disabled:opacity-50"
                >
                  <Send className="h-3.5 w-3.5" /> {t('hubPages.agentPods.send')}
                </button>
              </div>
            </div>
          </div>
        )}

        {tab === 'questions' && (
          <div className="space-y-3 overflow-y-auto">
            <div className="flex gap-2">
              <input
                value={newQuestion}
                onChange={(e) => setNewQuestion(e.target.value)}
                onKeyDown={(e) => { if (e.key === 'Enter') void postQuestion() }}
                placeholder={t('hubPages.agentPods.questionPlaceholder')}
                className="flex-1 rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-3 py-1.5 text-xs text-[var(--app-text)]"
              />
              <button
                type="button"
                disabled={busy || !newQuestion.trim()}
                onClick={() => void postQuestion()}
                className="rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700 disabled:opacity-50"
              >
                {t('hubPages.agentPods.post')}
              </button>
            </div>
            {questions.length === 0 ? (
              <div className="rounded-xl border border-dashed border-[var(--app-control-stroke)] bg-[var(--app-surface)] p-8 text-center text-xs text-[var(--app-secondary)]">
                {t('hubPages.agentPods.noQuestions')}
              </div>
            ) : questions.map((q) => (
              <div key={q.id} className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-3.5 text-xs">
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <span className="font-semibold text-[var(--app-text)]">{q.question}</span>
                  <span className="rounded bg-[var(--app-selected)] px-1.5 py-0.5 text-[10px] uppercase text-[var(--app-secondary)]">{q.status}</span>
                </div>
                <p className="mt-1 text-[10px] text-[var(--app-secondary)]">{q.asked_by}</p>
                {q.answer && q.status === 'answered' && (
                  <p className="mt-1.5 text-emerald-700 dark:text-emerald-300">{t('hubPages.agentPods.answerPrefix', { answer: q.answer })}</p>
                )}
                {q.status === 'open' && (
                  <div className="mt-2.5 flex flex-wrap gap-2">
                    <input
                      value={answerDrafts[q.id] ?? ''}
                      onChange={(e) => setAnswerDrafts((prev) => ({ ...prev, [q.id]: e.target.value }))}
                      onKeyDown={(e) => { if (e.key === 'Enter') void resolveQuestion(q.id, false) }}
                      placeholder={t('hubPages.agentPods.answerPlaceholder')}
                      className="min-w-48 flex-1 rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-layer)] px-2.5 py-1 text-xs text-[var(--app-text)]"
                    />
                    <button
                      type="button"
                      disabled={busy || !(answerDrafts[q.id] ?? '').trim()}
                      onClick={() => void resolveQuestion(q.id, false)}
                      className="inline-flex items-center gap-1 rounded-lg bg-emerald-600 px-2.5 py-1 text-white hover:bg-emerald-700 disabled:opacity-50"
                    >
                      <Check className="h-3 w-3" /> {t('hubPages.agentPods.answerSubmit')}
                    </button>
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() => void resolveQuestion(q.id, true)}
                      className="inline-flex items-center gap-1 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2.5 py-1 text-[var(--app-text)] hover:bg-[var(--app-hover)] disabled:opacity-50"
                    >
                      <X className="h-3 w-3" /> {t('hubPages.agentPods.dismissQuestion')}
                    </button>
                  </div>
                )}
              </div>
            ))}
          </div>
        )}

        {tab === 'approvals' && (
          <div className="space-y-3 overflow-y-auto">
            <div className="flex flex-wrap items-center gap-2 rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-3">
              <input
                value={newApprovalAction}
                onChange={(e) => setNewApprovalAction(e.target.value)}
                placeholder={t('hubPages.agentPods.approvalActionPlaceholder')}
                className="min-w-48 flex-1 rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-layer)] px-2.5 py-1.5 text-xs text-[var(--app-text)]"
              />
              <input
                value={newApprovalTarget}
                onChange={(e) => setNewApprovalTarget(e.target.value)}
                placeholder={t('hubPages.agentPods.approvalTargetPlaceholder')}
                className="min-w-40 rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-layer)] px-2.5 py-1.5 text-xs text-[var(--app-text)]"
              />
              <select
                value={newApprovalRisk}
                onChange={(e) => setNewApprovalRisk(e.target.value as 'low' | 'medium' | 'high')}
                className="rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-layer)] px-2.5 py-1.5 text-xs text-[var(--app-text)]"
              >
                <option value="low">{t('hubPages.agentPods.riskLow')}</option>
                <option value="medium">{t('hubPages.agentPods.riskMedium')}</option>
                <option value="high">{t('hubPages.agentPods.riskHigh')}</option>
              </select>
              <button
                type="button"
                disabled={busy || !newApprovalAction.trim()}
                onClick={() => void createApproval()}
                className="rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700 disabled:opacity-50"
              >
                {t('hubPages.agentPods.requestApproval')}
              </button>
            </div>

            {approvals.length === 0 ? (
              <div className="rounded-xl border border-dashed border-[var(--app-control-stroke)] bg-[var(--app-surface)] p-8 text-center text-xs text-[var(--app-secondary)]">
                {t('hubPages.agentPods.noApprovals')}
              </div>
            ) : approvals.map((a) => (
              <div key={a.id} className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-3.5 text-xs">
                <div className="min-w-0">
                  <div className="flex items-center gap-2">
                    <span className="font-semibold text-[var(--app-text)]">{a.action}</span>
                    <span className={`rounded px-1.5 py-0.5 text-[10px] uppercase ${a.status === 'approved' ? 'bg-emerald-500/15 text-emerald-700 dark:text-emerald-300' : a.status === 'rejected' ? 'bg-red-500/15 text-red-700 dark:text-red-300' : 'bg-amber-500/15 text-amber-800 dark:text-amber-300'}`}>
                      {a.status}
                    </span>
                  </div>
                  <p className="mt-0.5 text-[var(--app-secondary)]">
                    {a.requested_by} · {t('hubPages.agentPods.riskLabel', { risk: a.risk })} · {a.target || a.payload_summary}
                  </p>
                </div>
                {a.status === 'pending' && (
                  <div className="flex gap-1.5">
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() => void resolveApproval(a.id, true)}
                      className="inline-flex items-center gap-1 rounded-lg bg-emerald-600 px-2.5 py-1 text-white hover:bg-emerald-700 disabled:opacity-50"
                    >
                      <Check className="h-3 w-3" /> {t('hubPages.agentPods.approve')}
                    </button>
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() => void resolveApproval(a.id, false)}
                      className="inline-flex items-center gap-1 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2.5 py-1 text-[var(--app-text)] hover:bg-[var(--app-hover)] disabled:opacity-50"
                    >
                      <X className="h-3 w-3" /> {t('hubPages.agentPods.reject')}
                    </button>
                  </div>
                )}
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  )
}
