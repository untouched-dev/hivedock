/**
 * Native browser replacement for `@tauri-apps/plugin-dialog` (`open` / `save`).
 *
 * Opens a server-side file & directory picker modal rendered by
 * `<ServerFilePickerHost />` so users managing a server-hosted HiveDock
 * instance can browse server paths, create folders, or upload local files.
 */

export interface DialogFilter {
  name: string
  extensions: string[]
}

export interface OpenDialogOptions {
  directory?: boolean
  multiple?: boolean
  title?: string
  defaultPath?: string
  filters?: DialogFilter[]
}

export interface SaveDialogOptions {
  title?: string
  defaultPath?: string
  filters?: DialogFilter[]
}

export interface ActiveDialogRequest {
  mode: 'open' | 'save'
  title?: string
  directory: boolean
  multiple: boolean
  defaultPath?: string
  filters: DialogFilter[]
  resolve: (value: string | string[] | null) => void
}

type DialogSubscriber = (request: ActiveDialogRequest | null) => void

let currentRequest: ActiveDialogRequest | null = null
const queue: ActiveDialogRequest[] = []
const subscribers = new Set<DialogSubscriber>()

function notify() {
  for (const sub of subscribers) sub(currentRequest)
}

function pump() {
  if (currentRequest || queue.length === 0) return
  currentRequest = queue.shift() ?? null
  notify()
}

export function subscribeDialog(sub: DialogSubscriber): () => void {
  subscribers.add(sub)
  sub(currentRequest)
  return () => {
    subscribers.delete(sub)
  }
}

export function resolveActiveDialog(value: string | string[] | null) {
  const req = currentRequest
  currentRequest = null
  notify()
  if (req) req.resolve(value)
  pump()
}

export function open(options?: OpenDialogOptions & { multiple: true }): Promise<string[] | null>
export function open(options?: OpenDialogOptions & { multiple?: false }): Promise<string | null>
export function open(options?: OpenDialogOptions): Promise<string | string[] | null>
export function open(options: OpenDialogOptions = {}): Promise<string | string[] | null> {
  return new Promise((resolve) => {
    queue.push({
      mode: 'open',
      title: options.title,
      directory: Boolean(options.directory),
      multiple: Boolean(options.multiple),
      defaultPath: options.defaultPath,
      filters: options.filters ?? [],
      resolve,
    })
    pump()
  })
}

export function save(options: SaveDialogOptions = {}): Promise<string | null> {
  return new Promise((resolve) => {
    queue.push({
      mode: 'save',
      title: options.title,
      directory: false,
      multiple: false,
      defaultPath: options.defaultPath,
      filters: options.filters ?? [],
      resolve: (val) => resolve(typeof val === 'string' ? val : null),
    })
    pump()
  })
}
