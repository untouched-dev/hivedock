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
    <div className="flex flex-1 flex-col overflow-hidden">
      <header
        className="flex flex-wrap items-center justify-between gap-3 border-b border-gray-200 bg-white py-3.5 dark:border-gray-800 dark:bg-gray-900"
        style={{ paddingInline: 'var(--app-page-gutter)' }}
      >
        <div className="flex items-center gap-3">
          <div className="flex h-9 w-9 items-center justify-center rounded-xl bg-violet-100 text-violet-700 dark:bg-violet-900/40 dark:text-violet-300">
            <MessageSquare className="h-5 w-5" />
          </div>
          <div>
            <h1 className="text-base font-semibold text-gray-900 dark:text-gray-100">
              {t('nav.agentPods')}
            </h1>
            <p className="text-xs text-gray-500 dark:text-gray-400">
              Multiplayer Pods (@mentions &amp; Claims) · Live Question Board · Action Approvals
            </p>
          </div>
        </div>
        <div className="flex gap-1.5">
          {pods.map((p) => (
            <button
              key={p.id}
              type="button"
              onClick={() => setPodId(p.id)}
              className={`rounded-lg px-2.5 py-1 text-xs ${podId === p.id ? 'bg-violet-600 text-white' : 'border border-gray-300 dark:border-gray-700'}`}
            >
              #{p.name}
            </button>
          ))}
        </div>
      </header>

      <div className="flex items-center gap-1 border-b border-gray-200 pt-2 dark:border-gray-800" style={{ paddingInline: 'var(--app-page-gutter)' }}>
        {([
          { id: 'pods', label: `Pod Stream (${messages.length})`, icon: MessageSquare },
          { id: 'questions', label: `Question Board (${questions.length})`, icon: HelpCircle },
          { id: 'approvals', label: `Approvals (${approvals.filter((a) => a.status === 'pending').length})`, icon: ShieldCheck },
        ] as const).map((item) => (
          <button
            key={item.id}
            type="button"
            onClick={() => setTab(item.id)}
            className={`inline-flex items-center gap-1.5 border-b-2 px-3 py-2 text-xs font-medium ${tab === item.id ? 'border-violet-600 text-violet-700 dark:border-violet-400 dark:text-violet-300' : 'border-transparent text-gray-500'}`}
          >
            <item.icon className="h-3.5 w-3.5" />
            {item.label}
          </button>
        ))}
      </div>

      <div className="flex flex-1 flex-col overflow-hidden py-4" style={{ paddingInline: 'var(--app-page-gutter)' }}>
        {tab === 'pods' && (
          <div className="flex flex-1 flex-col overflow-hidden rounded-xl border border-gray-200 bg-white dark:border-gray-800 dark:bg-gray-900">
            <div className="flex-1 space-y-2.5 overflow-y-auto p-4">
              {messages.map((m) => (
                <div key={m.id} className="rounded-lg border border-gray-200 p-3 text-xs dark:border-gray-800">
                  <div className="flex items-center justify-between">
                    <span className="font-semibold text-gray-900 dark:text-gray-100">{m.author}</span>
                    {m.claimed_by && <span className="rounded bg-amber-100 px-1.5 py-0.5 text-[10px] text-amber-800">claimed: {m.claimed_by}</span>}
                  </div>
                  <p className="mt-1 whitespace-pre-wrap text-gray-700 dark:text-gray-300">{m.body}</p>
                  {m.mentions.length > 0 && (
                    <div className="mt-1.5 flex gap-1">
                      {m.mentions.map((mt) => (
                        <span key={mt} className="rounded bg-violet-100 px-1.5 py-0.5 font-mono text-[10px] text-violet-700 dark:bg-violet-900/40 dark:text-violet-300">{mt}</span>
                      ))}
                    </div>
                  )}
                </div>
              ))}
            </div>
            <div className="flex gap-2 border-t border-gray-200 p-3 dark:border-gray-800">
              <input
                value={draft}
                onChange={(e) => setDraft(e.target.value)}
                onKeyDown={(e) => { if (e.key === 'Enter') void send() }}
                placeholder="Write a message or @claude / @codex mention..."
                className="flex-1 rounded-lg border border-gray-300 bg-white px-3 py-1.5 text-xs dark:border-gray-700 dark:bg-gray-950"
              />
              <button type="button" onClick={() => void send()} className="inline-flex items-center gap-1 rounded-lg bg-violet-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-violet-500">
                <Send className="h-3.5 w-3.5" /> Send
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
                placeholder="Post an open question for human or agent resolution..."
                className="flex-1 rounded-lg border border-gray-300 bg-white px-3 py-1.5 text-xs dark:border-gray-700 dark:bg-gray-950"
              />
              <button type="button" onClick={() => void postQuestion()} className="rounded-lg bg-violet-600 px-3 py-1.5 text-xs font-medium text-white">Post</button>
            </div>
            {questions.map((q) => (
              <div key={q.id} className="rounded-xl border border-gray-200 bg-white p-3.5 text-xs dark:border-gray-800 dark:bg-gray-900">
                <div className="flex items-center justify-between">
                  <span className="font-semibold text-gray-900 dark:text-gray-100">{q.question}</span>
                  <span className="rounded bg-gray-100 px-1.5 py-0.5 text-[10px] uppercase dark:bg-gray-800">{q.status}</span>
                </div>
                {q.answer && <p className="mt-1.5 text-emerald-700 dark:text-emerald-300">Answer: {q.answer}</p>}
              </div>
            ))}
          </div>
        )}

        {tab === 'approvals' && (
          <div className="space-y-2.5 overflow-y-auto">
            {approvals.length === 0 ? (
              <div className="rounded-xl border border-dashed border-gray-300 p-8 text-center text-xs text-gray-500 dark:border-gray-700">
                No pending action approvals.
              </div>
            ) : approvals.map((a) => (
              <div key={a.id} className="flex items-center justify-between rounded-xl border border-gray-200 bg-white p-3.5 text-xs dark:border-gray-800 dark:bg-gray-900">
                <div>
                  <span className="font-semibold text-gray-900 dark:text-gray-100">{a.action}</span>
                  <p className="text-gray-500">{a.requested_by} · risk: {a.risk} · {a.payload_summary}</p>
                </div>
                {a.status === 'pending' && (
                  <div className="flex gap-1.5">
                    <button type="button" onClick={() => void invoke('ws_approval_resolve', { id: a.id, approve: true })} className="inline-flex items-center gap-1 rounded bg-emerald-600 px-2 py-1 text-white"><Check className="h-3 w-3" /> Approve</button>
                    <button type="button" onClick={() => void invoke('ws_approval_resolve', { id: a.id, approve: false })} className="inline-flex items-center gap-1 rounded border border-gray-300 px-2 py-1"><X className="h-3 w-3" /> Reject</button>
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
