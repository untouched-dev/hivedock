/**
 * Native browser WebUI transport replacing `@tauri-apps/api/core` and
 * `@tauri-apps/api/event`.
 *
 * - `invoke(cmd, args)` calls `POST /api/invoke/:cmd` on the HiveDock Rust server.
 * - `listen(event, handler)` subscribes to the shared SSE stream at `/api/events`.
 * - `Channel<T>` multiplexes command progress messages over the same SSE stream.
 */

export type UnlistenFn = () => void

export interface EventEnvelope<T> {
  event: string
  payload: T
}

export type EventCallback<T> = (event: EventEnvelope<T>) => void

const IPC_CHANNEL_EVENT = 'ipc-channel'

type RawHandler = (payload: unknown) => void

const listeners = new Map<string, Set<RawHandler>>()
const channelHandlers = new Map<string, (value: unknown) => void>()

let eventSource: EventSource | null = null
let subscribedEvents = new Set<string>()
let reconnectTimer: number | null = null
let channelSeq = 0

function apiBase(): string {
  // Always use relative URLs so reverse proxies, custom ports and dev proxy work seamlessly.
  return ''
}

function attachEventListener(es: EventSource, eventName: string) {
  es.addEventListener(eventName, (raw) => {
    const msg = raw as MessageEvent<string>
    let payload: unknown = null
    if (msg.data && msg.data !== 'null') {
      try {
        payload = JSON.parse(msg.data)
      } catch {
        payload = msg.data
      }
    }
    if (eventName === IPC_CHANNEL_EVENT && payload && typeof payload === 'object') {
      const rec = payload as { channel_id?: string; payload?: unknown }
      if (rec.channel_id) {
        const cb = channelHandlers.get(rec.channel_id)
        if (cb) cb(rec.payload)
      }
      return
    }
    const set = listeners.get(eventName)
    if (!set) return
    for (const handler of Array.from(set)) {
      try {
        handler(payload)
      } catch (err) {
        console.error(`[webBridge] listener error for '${eventName}':`, err)
      }
    }
  })
}

function ensureEventSource(): EventSource | null {
  if (typeof window === 'undefined' || typeof EventSource === 'undefined') {
    return null
  }
  if (eventSource && eventSource.readyState !== EventSource.CLOSED) {
    return eventSource
  }
  const es = new EventSource(`${apiBase()}/api/events`)
  subscribedEvents = new Set<string>()
  // Always subscribe to IPC channel multiplexing and all already-registered events.
  attachEventListener(es, IPC_CHANNEL_EVENT)
  subscribedEvents.add(IPC_CHANNEL_EVENT)
  for (const name of listeners.keys()) {
    attachEventListener(es, name)
    subscribedEvents.add(name)
  }
  es.onerror = () => {
    // EventSource reconnects automatically; if it closed completely, retry cleanly.
    if (es.readyState === EventSource.CLOSED && reconnectTimer === null) {
      reconnectTimer = window.setTimeout(() => {
        reconnectTimer = null
        eventSource = null
        ensureEventSource()
      }, 2500)
    }
  }
  eventSource = es
  return es
}

export class Channel<T = unknown> {
  readonly id: string
  onmessage: (message: T) => void

  constructor(onmessage?: (message: T) => void) {
    channelSeq += 1
    this.id = `ch-${Date.now()}-${channelSeq}-${Math.random().toString(36).slice(2, 8)}`
    this.onmessage = onmessage ?? (() => {})
    ensureEventSource()
    channelHandlers.set(this.id, (val) => {
      this.onmessage(val as T)
    })
  }

  toJSON(): { __channel_id: string } {
    return { __channel_id: this.id }
  }

  close() {
    channelHandlers.delete(this.id)
  }
}

export async function listen<T>(
  event: string,
  handler: EventCallback<T>,
): Promise<UnlistenFn> {
  const es = ensureEventSource()
  let set = listeners.get(event)
  if (!set) {
    set = new Set()
    listeners.set(event, set)
  }
  const wrapped: RawHandler = (payload) => {
    handler({ event, payload: payload as T })
  }
  set.add(wrapped)
  if (es && !subscribedEvents.has(event)) {
    attachEventListener(es, event)
    subscribedEvents.add(event)
  }
  return () => {
    const current = listeners.get(event)
    if (current) {
      current.delete(wrapped)
      if (current.size === 0) {
        listeners.delete(event)
      }
    }
  }
}

export async function invoke<T>(
  cmd: string,
  args?: Record<string, unknown>,
): Promise<T> {
  const channelsToClose: Channel<unknown>[] = []
  const body: Record<string, unknown> = {}
  if (args) {
    for (const [k, v] of Object.entries(args)) {
      if (v instanceof Channel) {
        channelsToClose.push(v)
        body[k] = v.toJSON()
      } else {
        body[k] = v
      }
    }
  }
  try {
    const resp = await fetch(`${apiBase()}/api/invoke/${encodeURIComponent(cmd)}`, {
      method: 'POST',
      credentials: 'same-origin',
      headers: { 'Content-Type': 'application/json', 'X-Requested-With': 'HiveDock' },
      body: JSON.stringify(body),
    })
    let json: { ok?: boolean; data?: T; error?: string } | null = null
    const text = await resp.text()
    try {
      json = JSON.parse(text) as { ok?: boolean; data?: T; error?: string }
    } catch {
      throw new Error(text || `HTTP ${resp.status} calling ${cmd}`)
    }
    if (!resp.ok || json.ok === false) {
      throw new Error(json.error || `Command '${cmd}' failed (HTTP ${resp.status})`)
    }
    return json.data as T
  } finally {
    // Allow any final SSE event queued right before HTTP return to flush first.
    if (channelsToClose.length > 0) {
      window.setTimeout(() => {
        for (const ch of channelsToClose) ch.close()
      }, 200)
    }
  }
}
