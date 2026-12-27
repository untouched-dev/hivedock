import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import {
  ArrowUp,
  Check,
  Eye,
  EyeOff,
  File as FileIcon,
  Folder,
  FolderPlus,
  Home,
  Loader2,
  Upload,
  X,
} from 'lucide-react'
import {
  resolveActiveDialog,
  subscribeDialog,
  type ActiveDialogRequest,
} from '../lib/webDialog'

interface FsEntry {
  name: string
  path: string
  is_dir: boolean
  size: number
}

interface FsListResponse {
  current_path: string
  parent_path: string | null
  home_path: string | null
  roots: string[]
  entries: FsEntry[]
}

function formatSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`
}

function splitDefaultPath(defaultPath?: string): { dir?: string; file?: string } {
  if (!defaultPath) return {}
  const normalized = defaultPath.replace(/\\/g, '/')
  const idx = normalized.lastIndexOf('/')
  if (idx === -1) return { file: defaultPath }
  return { dir: defaultPath.slice(0, idx) || '/', file: defaultPath.slice(idx + 1) }
}

function joinPath(dir: string, name: string): string {
  if (!dir) return name
  const sep = dir.includes('\\') ? '\\' : '/'
  if (dir.endsWith('/') || dir.endsWith('\\')) return `${dir}${name}`
  return `${dir}${sep}${name}`
}

export function ServerFilePickerHost() {
  const { t } = useTranslation()
  const [req, setReq] = useState<ActiveDialogRequest | null>(null)
  const [listing, setListing] = useState<FsListResponse | null>(null)
  const [pathInput, setPathInput] = useState('')
  const [filename, setFilename] = useState('')
  const [selected, setSelected] = useState<string[]>([])
  const [showHidden, setShowHidden] = useState(false)
  const [loading, setLoading] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [creatingDir, setCreatingDir] = useState(false)
  const [newDirName, setNewDirName] = useState('')
  const [uploading, setUploading] = useState(false)
  const uploadInputRef = useRef<HTMLInputElement | null>(null)

  useEffect(() => subscribeDialog(setReq), [])

  useEffect(() => {
    if (!req) return
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') resolveActiveDialog(null)
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [req])

  const extensions = req
    ? req.filters.flatMap((f) => f.extensions).filter(Boolean)
    : []

  async function loadDir(targetPath?: string, hidden = showHidden) {
    if (!req) return
    setLoading(true)
    setError(null)
    try {
      const resp = await fetch('/api/fs/list', {
        method: 'POST',
        credentials: 'same-origin',
        headers: { 'Content-Type': 'application/json', 'X-Requested-With': 'HiveDock' },
        body: JSON.stringify({
          path: targetPath || undefined,
          show_hidden: hidden,
          directories_only: req.directory,
          extensions: req.mode === 'open' && !req.directory ? extensions : [],
        }),
      })
      const data = await resp.json()
      if (!resp.ok) throw new Error(data.error || `HTTP ${resp.status}`)
      const list = data as FsListResponse
      setListing(list)
      setPathInput(list.current_path)
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
    } finally {
      setLoading(false)
    }
  }

  useEffect(() => {
    if (!req) return
    setSelected([])
    setCreatingDir(false)
    setNewDirName('')
    setError(null)
    const { dir, file } = splitDefaultPath(req.defaultPath)
    setFilename(req.mode === 'save' ? file || 'export.json' : '')
    void loadDir(req.directory ? req.defaultPath : dir, false)
    setShowHidden(false)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [req])

  if (!req) return null

  function confirm() {
    if (!req) return
    if (req.mode === 'save') {
      const trimmed = filename.trim()
      if (!trimmed) {
        setError(t('filePicker.errFilename'))
        return
      }
      const target =
        trimmed.startsWith('/') || /^[A-Za-z]:[\\/]/.test(trimmed)
          ? trimmed
          : joinPath(listing?.current_path || '', trimmed)
      resolveActiveDialog(target)
      return
    }
    if (req.directory) {
      const target = selected[0] || listing?.current_path || pathInput.trim()
      resolveActiveDialog(target || null)
      return
    }
    if (selected.length === 0) {
      setError(t('filePicker.errSelectFile'))
      return
    }
    resolveActiveDialog(req.multiple ? selected : selected[0])
  }

  function handleEntryClick(entry: FsEntry) {
    if (!req) return
    if (req.multiple && !req.directory) {
      setSelected((prev) =>
        prev.includes(entry.path)
          ? prev.filter((p) => p !== entry.path)
          : [...prev, entry.path],
      )
    } else if (req.mode === 'save' && !entry.is_dir) {
      setFilename(entry.name)
      setSelected([entry.path])
    } else {
      setSelected([entry.path])
    }
  }

  function handleEntryDoubleClick(entry: FsEntry) {
    if (entry.is_dir) {
      setSelected([])
      void loadDir(entry.path)
    } else if (req?.mode === 'open' && !req.directory) {
      resolveActiveDialog(req.multiple ? [entry.path] : entry.path)
    }
  }

  async function handleCreateDir() {
    const name = newDirName.trim()
    if (!name || !listing) return
    setError(null)
    try {
      const resp = await fetch('/api/fs/mkdir', {
        method: 'POST',
        credentials: 'same-origin',
        headers: { 'Content-Type': 'application/json', 'X-Requested-With': 'HiveDock' },
        body: JSON.stringify({ parent: listing.current_path, name }),
      })
      const data = await resp.json()
      if (!resp.ok) throw new Error(data.error || `HTTP ${resp.status}`)
      setCreatingDir(false)
      setNewDirName('')
      await loadDir(data.path as string)
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
    }
  }

  async function handleUploadFiles(files: FileList | null) {
    if (!files || files.length === 0 || !req) return
    setUploading(true)
    setError(null)
    try {
      const form = new FormData()
      for (const file of Array.from(files)) {
        form.append('file', file, file.name)
      }
      const resp = await fetch('/api/fs/upload', {
        method: 'POST',
        credentials: 'same-origin',
        headers: { 'X-Requested-With': 'HiveDock' },
        body: form,
      })
      const data = await resp.json()
      if (!resp.ok) throw new Error(data.error || `HTTP ${resp.status}`)
      const paths = (data.paths as string[]) || []
      if (paths.length > 0) {
        resolveActiveDialog(req.multiple ? paths : paths[0])
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err))
    } finally {
      setUploading(false)
      if (uploadInputRef.current) uploadInputRef.current.value = ''
    }
  }

  const title =
    req.title ||
    (req.mode === 'save'
      ? t('filePicker.titleSave')
      : req.directory
        ? t('filePicker.titleDir')
        : req.multiple
          ? t('filePicker.titleFiles')
          : t('filePicker.titleFile'))

  return (
    <div
      className="fixed inset-0 z-[100] flex items-center justify-center bg-black/50 p-4 backdrop-blur-xs"
      role="dialog"
      aria-modal="true"
      aria-label={title}
    >
      <div className="flex max-h-[85vh] w-full max-w-2xl flex-col overflow-hidden rounded-xl border border-[var(--app-stroke)] bg-[var(--app-surface)] shadow-2xl">
        {/* Header */}
        <div className="flex items-center justify-between border-b border-[var(--app-stroke)] px-4 py-3">
          <div className="min-w-0">
            <h2 className="truncate text-sm font-semibold text-[var(--app-text)]">
              {title}
            </h2>
            {req.filters.length > 0 && (
              <p className="text-[11px] text-[var(--app-secondary)]">
                Filter: {req.filters.map((f) => `${f.name} (*.${f.extensions.join(', *.')})`).join(' · ')}
              </p>
            )}
          </div>
          <button
            type="button"
            onClick={() => resolveActiveDialog(null)}
            className="rounded-lg p-1.5 text-[var(--app-secondary)] transition hover:bg-[var(--app-hover)] hover:text-[var(--app-text)]"
            aria-label={t('common.close')}
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        {/* Path toolbar */}
        <div className="flex items-center gap-1.5 border-b border-[var(--app-stroke)] bg-[var(--app-layer)] px-3 py-2">
          <button
            type="button"
            onClick={() => listing?.parent_path && void loadDir(listing.parent_path)}
            disabled={!listing?.parent_path || loading}
            className="rounded-md p-1.5 text-[var(--app-secondary)] transition hover:bg-[var(--app-hover)] hover:text-[var(--app-text)] disabled:opacity-40"
            title={t('filePicker.parentDir')}
          >
            <ArrowUp className="h-3.5 w-3.5" />
          </button>
          <button
            type="button"
            onClick={() => listing?.home_path && void loadDir(listing.home_path)}
            disabled={!listing?.home_path || loading}
            className="rounded-md p-1.5 text-[var(--app-secondary)] transition hover:bg-[var(--app-hover)] hover:text-[var(--app-text)] disabled:opacity-40"
            title={t('filePicker.homeDir')}
          >
            <Home className="h-3.5 w-3.5" />
          </button>
          <form
            className="flex flex-1 gap-1"
            onSubmit={(e) => {
              e.preventDefault()
              void loadDir(pathInput.trim())
            }}
          >
            <input
              type="text"
              value={pathInput}
              onChange={(e) => setPathInput(e.target.value)}
              className="w-full rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2.5 py-1 font-mono text-xs text-[var(--app-text)] focus:border-[var(--app-accent)] focus:outline-none"
              placeholder="/path/on/server"
            />
            <button
              type="submit"
              className="rounded-md border border-[var(--app-stroke)] bg-[var(--app-surface)] px-2.5 py-1 text-xs font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)]"
            >
              {t('filePicker.go')}
            </button>
          </form>
          <button
            type="button"
            onClick={() => {
              const next = !showHidden
              setShowHidden(next)
              void loadDir(listing?.current_path, next)
            }}
            className="rounded-md p-1.5 text-[var(--app-secondary)] transition hover:bg-[var(--app-hover)] hover:text-[var(--app-text)]"
            title={showHidden ? t('filePicker.hideHidden') : t('filePicker.showHidden')}
          >
            {showHidden ? <Eye className="h-3.5 w-3.5" /> : <EyeOff className="h-3.5 w-3.5" />}
          </button>
          <button
            type="button"
            onClick={() => setCreatingDir((v) => !v)}
            className="rounded-md p-1.5 text-[var(--app-secondary)] transition hover:bg-[var(--app-hover)] hover:text-[var(--app-text)]"
            title={t('filePicker.newFolder')}
          >
            <FolderPlus className="h-3.5 w-3.5" />
          </button>
        </div>

        {/* New folder inline bar */}
        {creatingDir && (
          <div className="flex items-center gap-2 border-b border-[var(--app-stroke)] bg-[var(--app-accent-soft)] px-3 py-2">
            <input
              type="text"
              value={newDirName}
              onChange={(e) => setNewDirName(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter') void handleCreateDir()
                if (e.key === 'Escape') setCreatingDir(false)
              }}
              placeholder={t('filePicker.newFolderPlaceholder')}
              autoFocus
              className="flex-1 rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2.5 py-1 text-xs text-[var(--app-text)] focus:border-[var(--app-accent)] focus:outline-none"
            />
            <button
              type="button"
              onClick={() => void handleCreateDir()}
              className="rounded-md bg-blue-600 px-2.5 py-1 text-xs font-medium text-white hover:bg-blue-700"
            >
              {t('filePicker.create')}
            </button>
          </div>
        )}

        {/* Directory entries */}
        <div className="min-h-[260px] flex-1 overflow-y-auto p-2">
          {loading ? (
            <div className="flex h-48 items-center justify-center text-[var(--app-secondary)]">
              <Loader2 className="h-5 w-5 animate-spin" />
            </div>
          ) : error ? (
            <div className="m-2 rounded-lg border border-red-500/30 bg-red-500/10 px-3 py-2 text-xs text-red-700 dark:text-red-300">
              {error}
            </div>
          ) : listing && listing.entries.length === 0 ? (
            <div className="flex h-48 items-center justify-center text-xs text-[var(--app-secondary)]">
              {t('filePicker.empty')}
            </div>
          ) : (
            <div className="space-y-0.5">
              {listing?.entries.map((entry) => {
                const isSelected = selected.includes(entry.path)
                return (
                  <button
                    key={entry.path}
                    type="button"
                    onClick={() => handleEntryClick(entry)}
                    onDoubleClick={() => handleEntryDoubleClick(entry)}
                    className={`flex w-full items-center gap-2 rounded-lg px-2.5 py-1.5 text-left text-xs transition ${
                      isSelected
                        ? 'bg-[var(--app-accent-soft)] text-[var(--app-accent)]'
                        : 'text-[var(--app-text)] hover:bg-[var(--app-hover)]'
                    }`}
                  >
                    {entry.is_dir ? (
                      <Folder className="h-4 w-4 shrink-0 text-amber-500" />
                    ) : (
                      <FileIcon className="h-4 w-4 shrink-0 text-[var(--app-secondary)]" />
                    )}
                    <span className="flex-1 truncate font-mono">{entry.name}</span>
                    {!entry.is_dir && (
                      <span className="shrink-0 text-[11px] text-[var(--app-secondary)]">
                        {formatSize(entry.size)}
                      </span>
                    )}
                    {isSelected && <Check className="h-3.5 w-3.5 shrink-0 text-[var(--app-accent)]" />}
                  </button>
                )
              })}
            </div>
          )}
        </div>

        {/* Save filename bar */}
        {req.mode === 'save' && (
          <div className="flex items-center gap-2 border-t border-[var(--app-stroke)] bg-[var(--app-layer)] px-4 py-2.5">
            <label className="text-xs font-medium text-[var(--app-secondary)]">
              {t('filePicker.filename')}
            </label>
            <input
              type="text"
              value={filename}
              onChange={(e) => setFilename(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter') confirm()
              }}
              className="flex-1 rounded-md border border-[var(--app-control-stroke)] bg-[var(--app-surface)] px-2.5 py-1 font-mono text-xs text-[var(--app-text)] focus:border-[var(--app-accent)] focus:outline-none"
            />
          </div>
        )}

        {/* Footer */}
        <div className="flex items-center justify-between gap-2 border-t border-[var(--app-stroke)] px-4 py-3">
          <div>
            {req.mode === 'open' && !req.directory && (
              <>
                <input
                  ref={uploadInputRef}
                  type="file"
                  className="hidden"
                  multiple={req.multiple}
                  accept={
                    extensions.length > 0
                      ? extensions.map((e) => `.${e.replace(/^\./, '')}`).join(',')
                      : undefined
                  }
                  onChange={(e) => void handleUploadFiles(e.target.files)}
                />
                <button
                  type="button"
                  disabled={uploading}
                  onClick={() => uploadInputRef.current?.click()}
                  className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] px-3 py-1.5 text-xs font-medium text-[var(--app-text)] transition hover:bg-[var(--app-hover)] disabled:opacity-50"
                >
                  {uploading ? (
                    <Loader2 className="h-3.5 w-3.5 animate-spin" />
                  ) : (
                    <Upload className="h-3.5 w-3.5" />
                  )}
                  {t('filePicker.upload')}
                </button>
              </>
            )}
          </div>
          <div className="flex items-center gap-2">
            <button
              type="button"
              onClick={() => resolveActiveDialog(null)}
              className="rounded-lg border border-[var(--app-stroke)] bg-[var(--app-surface)] px-3 py-1.5 text-xs font-medium text-[var(--app-text)] hover:bg-[var(--app-hover)]"
            >
              {t('filePicker.cancel')}
            </button>
            <button
              type="button"
              onClick={confirm}
              className="rounded-lg bg-blue-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-blue-700"
            >
              {req.mode === 'save'
                ? t('filePicker.save')
                : req.directory
                  ? t('filePicker.selectFolder')
                  : t('filePicker.select')}
            </button>
          </div>
        </div>
      </div>
    </div>
  )
}
