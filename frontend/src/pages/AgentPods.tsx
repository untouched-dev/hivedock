import { useCallback, useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Check, HelpCircle, MessageSquare, Send, ShieldCheck, X } from 'lucide-react'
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
  status: string
}

interface BoardQuestion {
  id: string
  question: string
  asked_by: string
  status: string
  answer?: string | null
}

export function AgentPods({ active = true }: { active?: boolean }) {
  const { t } = useTranslation()
  const [tab, setTab] = useState<'pods' | 'questions' | 'approvals'>('pods')
  const [pods, setPods] = useState<WsPod[]>([])
  const [podId, setPodId] = useState('pod-general')
  const [messages, setMessages] = useState<WsMessage[]>([])
  const [approvals, setApprovals] = useState<WsApproval[]>([])
  const [questions, setQuestions] = useState<BoardQuestion[]>([])
  const [draft, setDraft] = useState('')
  const [newQuestion, setNewQuestion] = useState('')

  const refresh = useCallback(async () => {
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

  async function send() {
    if (!draft.trim()) return
    await invoke('ws_pod_post', { pod_id: podId, author: 'admin', body: draft.trim() })
    setDraft('')
  }

  async function postQuestion() {
    if (!newQuestion.trim()) return
    await invoke('hippo_question_post', { question: newQuestion.trim(), asked_by: 'admin' })
    setNewQuestion('')
  }

  return (
    <div className="flex h-full flex-col bg-[var(--app-canvas)]">
      <header className="fluent-page-header flex flex-wrap items-center justify-between border-b border-[var(--app-stroke)] bg-[var(--app-surface)] px-[var(--app-page-gutter)] py-4">
        <div className="min-w-0">
          <h1 className="font-semibold text-[var(--app-text)]">{t('hubPages.agentPods.title')}</h1>
          <p className="mt-0.5 text-xs text-[var(--app-secondary)]">{t('hubPages.agentPods.subtitle')}</p>
        </div>
        <div className="flex flex-wrap gap-1.5">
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
        </div>
      </header>

      <div className="flex items-center gap-1 border-b border-[var(--app-stroke)] bg-[var(--app-surface)] px-[var(--app-page-gutter)]">
        {([
          { id: 'pods', label: t('hubPages.agentPods.tabPods', { count: messages.length }), icon: MessageSquare },
          { id: 'questions', label: t('hubPages.agentPods.tabQuestions', { count: questions.length }), icon: HelpCircle },
          { id: 'approvals', label: t('hubPages.agentPods.tabApprovals', { count: approvals.filter((a) => a.status === 'pending').length }), icon: ShieldCheck },
        ] as const).map((item) => (
          <button
            key={item.id}
            type="button"
            onClick={() => setTab(item.id)}
            className={`inline-flex items-center gap-1.5 border-b-2 px-3 py-2.5 text-xs font-medium transition-colors ${tab === item.id ? 'border-[var(--app-accent)] text-[var(--app-accent)]' : 'border-transparent text-[var(--app-secondary)] hover:text-[var(--app-text)]'}`}
          >
            <item.icon className="h-3.5 w-3.5" />
            {item.label}
          </button>
        ))}
      </div>

      <div className="flex flex-1 flex-col overflow-hidden px-[var(--app-page-gutter)] py-5">
        {tab === 'pods' && (
          <div className="flex flex-1 flex-col overflow-hidden rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)]">
            <div className="flex-1 space-y-2.5 overflow-y-auto p-4">
              {messages.map((m) => (
                <div key={m.id} className="rounded-lg border border-[var(--app-stroke)] bg-[var(--app-layer)] p-3 text-xs">
                  <div className="flex items-center justify-between">
                    <span className="font-semibold text-[var(--app-text)]">{m.author}</span>
                    {m.claimed_by && <span className="rounded bg-amber-500/15 px-1.5 py-0.5 text-[10px] text-amber-800 dark:text-amber-300">{t('hubPages.agentPods.claimed', { agent: m.claimed_by })}</span>}
                  </div>
                  <p className="mt-1 whitespace-pre-wrap text-[var(--app-text)]">{m.body}</p>
                  {m.mentions.length > 0 && (
                    <div className="mt-1.5 flex gap-1">
                      {m.mentions.map((mt) => (
                        <span key={mt} className="rounded bg-[var(--app-accent-soft)] px-1.5 py-0.5 font-mono text-[10px] text-[var(--app-accent)]">{mt}</span>
                      ))}
                    </div>
                  )}
                </div>
              ))}
            </div>
            <div className="flex gap-2 border-t border-[var(--app-stroke)] p-3">
              <input
                value={draft}
                onChange={(e) => setDraft(e.target.value)}
                onKeyDown={(e) => { if (e.key === 'Enter') void send() }}
                placeholder={t('hubPages.agentPods.msgPlaceholder')}
                className="flex-1 rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-3 py-1.5 text-xs text-[var(--app-text)]"
              />
              <button type="button" onClick={() => void send()} className="inline-flex items-center gap-1 rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700">
                <Send className="h-3.5 w-3.5" /> {t('hubPages.agentPods.send')}
              </button>
            </div>
          </div>
        )}

        {tab === 'questions' && (
          <div className="space-y-3 overflow-y-auto">
            <div className="flex gap-2">
              <input
                value={newQuestion}
                onChange={(e) => setNewQuestion(e.target.value)}
                placeholder={t('hubPages.agentPods.questionPlaceholder')}
                className="flex-1 rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-3 py-1.5 text-xs text-[var(--app-text)]"
              />
              <button type="button" onClick={() => void postQuestion()} className="rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700">{t('hubPages.agentPods.post')}</button>
            </div>
            {questions.map((q) => (
              <div key={q.id} className="rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-3.5 text-xs">
                <div className="flex items-center justify-between gap-2">
                  <span className="font-semibold text-[var(--app-text)]">{q.question}</span>
                  <span className="rounded bg-[var(--app-selected)] px-1.5 py-0.5 text-[10px] uppercase text-[var(--app-secondary)]">{q.status}</span>
                </div>
                {q.answer && <p className="mt-1.5 text-emerald-700 dark:text-emerald-300">{t('hubPages.agentPods.answerPrefix', { answer: q.answer })}</p>}
              </div>
            ))}
          </div>
        )}

        {tab === 'approvals' && (
          <div className="space-y-2.5 overflow-y-auto">
            {approvals.length === 0 ? (
              <div className="rounded-xl border border-dashed border-[var(--app-control-stroke)] bg-[var(--app-surface)] p-8 text-center text-xs text-[var(--app-secondary)]">
                {t('hubPages.agentPods.noApprovals')}
              </div>
            ) : approvals.map((a) => (
              <div key={a.id} className="flex items-center justify-between rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] p-3.5 text-xs">
                <div>
                  <span className="font-semibold text-[var(--app-text)]">{a.action}</span>
                  <p className="text-[var(--app-secondary)]">{a.requested_by} · {t('hubPages.agentPods.riskLabel', { risk: a.risk })} · {a.payload_summary}</p>
                </div>
                {a.status === 'pending' && (
                  <div className="flex gap-1.5">
                    <button type="button" onClick={() => void invoke('ws_approval_resolve', { id: a.id, approve: true })} className="inline-flex items-center gap-1 rounded-lg bg-emerald-600 px-2.5 py-1 text-white hover:bg-emerald-700"><Check className="h-3 w-3" /> {t('hubPages.agentPods.approve')}</button>
                    <button type="button" onClick={() => void invoke('ws_approval_resolve', { id: a.id, approve: false })} className="inline-flex items-center gap-1 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2.5 py-1 text-[var(--app-text)] hover:bg-[var(--app-hover)]"><X className="h-3 w-3" /> {t('hubPages.agentPods.reject')}</button>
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
