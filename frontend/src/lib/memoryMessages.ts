import type { TFunction } from 'i18next'
import type { MemoryRetrievalDiagnostics } from '../types/memory'

export function retrievalStatusKey(info: MemoryRetrievalDiagnostics | null) {
  const mode = info?.mode ?? ''
  if (mode === 'semantic_partial_index') return 'retrievalPartial'
  if (mode === 'hybrid') return 'retrievalReady'
  if (mode.startsWith('semantic')) return info?.local_keyword_candidates ? 'retrievalReady' : 'retrievalSemanticReady'
  if (mode === 'local_fallback_cold_index') return 'retrievalCold'
  if (mode === 'local_fallback_busy') return 'retrievalBusy'
  if (mode === 'local_fallback_budget') return 'retrievalTimeout'
  if (mode.startsWith('local_fallback')) return 'retrievalUnavailable'
  return 'recallTrace.unknown'
}

// Backend log/error strings arrive in the backend's source language (Chinese).
// Map the known families to localized templates with extracted parameters;
// unknown text falls through to the generic sanitization below unchanged.
const BACKEND_MESSAGE_PATTERNS: Array<[RegExp, string, (match: RegExpMatchArray) => Record<string, string>]> = [
  // Organize/ingest queue family (memory_ingest.rs).
  [/^整理队列开始：原生扫描新增 (\d+)；待处理 (\d+) 个会话，每批 (\d+) 个$/, 'memory.backendLog.queueStart', (m) => ({ native: m[1], pending: m[2], batch: m[3] })],
  [/^正在执行第 (\d+) 批（(\d+) 个会话）$/, 'memory.backendLog.batchRunning', (m) => ({ index: m[1], count: m[2] })],
  [/^正在提取会话要点（第 (\d+)\/(\d+) 次）$/, 'memory.backendLog.extracting', (m) => ({ attempt: m[1], total: m[2] })],
  [/^整理完成：写入 (\d+) 条记忆$/, 'memory.backendLog.organized', (m) => ({ count: m[1] })],
  [/^整理队列结束：成功 (\d+)，失败 (\d+)$/, 'memory.backendLog.queueEnd', (m) => ({ succeeded: m[1], failed: m[2] })],
  [/^整理队列已中断：成功 (\d+)，失败 (\d+)$/, 'memory.backendLog.queueCancelled', (m) => ({ succeeded: m[1], failed: m[2] })],
  [/^正在提取单个会话要点（第 (\d+)\/(\d+) 次）$/, 'memory.backendLog.singleExtracting', (m) => ({ attempt: m[1], total: m[2] })],
  [/^单会话整理完成：写入 (\d+) 条记忆$/, 'memory.backendLog.singleOrganized', (m) => ({ count: m[1] })],
  [/^单会话记忆提取已中断$/, 'memory.backendLog.singleInterrupted', () => ({})],
  [/记忆模型在 (\d+) 秒内未完成/, 'memory.backendLog.modelTimeoutSecs', (m) => ({ secs: m[1] })],
  // Cloud-sync family (cloud_sync/envelope.rs, vault_remote.rs).
  [/^远端信封在本轮同步期间被其他设备更新，将在下一轮合并$/, 'memory.backendLog.syncRemoteChanged', () => ({})],
  [/^云端记忆库未配置地址$/, 'memory.backendLog.syncNoAddress', () => ({})],
  [/^WebDAV 上级目录不存在（HTTP 409）：/, 'memory.backendLog.syncParentMissing', () => ({})],
  [/^WebDAV 服务端上没有 (.+) 的上一级目录（HTTP 409）：/, 'memory.backendLog.syncParentMissingFor', (m) => ({ path: m[1] })],
  [/^(.+) 读取失败：(.+)$/, 'memory.backendLog.syncReadFailed', (m) => ({ label: m[1], error: m[2] })],
  [/^(.+) 写入失败（信封 (\d+) 字节）：(.+)$/, 'memory.backendLog.syncWriteFailed', (m) => ({ label: m[1], bytes: m[2], error: m[3] })],
]

// Sync report summary ("推送 X · 拉取 Y · 用量 Z 条 · 跳过 S · 冲突 C · 错误 E").
const SYNC_REPORT_PATTERN = /^推送 (\d+) · 拉取 (\d+) · 用量 (\d+) 条 · 跳过 (\d+) · 冲突 (\d+) · 错误 (\d+)$/

export function cloudSyncReportMessage(report: string | null | undefined, t: TFunction) {
  const text = (report ?? '').trim()
  if (!text) return ''
  const match = text.match(SYNC_REPORT_PATTERN)
  if (!match) return text
  return t('memory.backendLog.syncReport', {
    pushed: match[1], pulled: match[2], usage: match[3], skipped: match[4], conflicts: match[5], errors: match[6],
  })
}

// For status/error text only. Do not run memory bodies, quotes, or queries
// through this formatter. Keep the original error for logging and recovery.
export function memoryMessage(message: string | null | undefined, t: TFunction) {
  const text = (message ?? '').trim().replace(/[（(](?:\d+\s*(?:字符|characters?)\s*[,，]\s*)?(?:指纹|fingerprint)\s*[:：]?\s*[\da-f]+[）)]/gi, '').trim()
  if (!text) return t('memory.operationError')
  if (text === '自动重试 4 次后仍未成功，请检查模型服务或网络后再试。') return t('memory.reviewRetryExhausted')
  for (const [pattern, key, params] of BACKEND_MESSAGE_PATTERNS) {
    const match = text.match(pattern)
    if (match) return t(key, params(match))
  }
  if (/no such (?:table|column)|database (?:is locked|disk image)|SQLITE_|sqlite error/i.test(text)) return t('memory.storageError')
  if (/\bHTTP\s*429\b|\brate_limit(?:ed|_exceeded)\b/i.test(text)) return t('memory.dreamingRateLimited')
  if (/\bHTTP\s*(401|403)\b|\binvalid_api_key\b/i.test(text)) return t('memory.modelAccessError')
  if (/\bHTTP\s*(408|504)\b|\brequest timed out\b/i.test(text)) return t('memory.modelTimeout')
  if (/\bHTTP\s*5\d\d\b/i.test(text)) return t('memory.dreamingHttpFailure')
  const internalId = /指纹|fingerprint|(?:request|trace|session|event)[_ -]?(?:id|key)\b|(?:请求|会话|追踪)\s*ID|local-l1:|\b[a-f0-9]{16,}\b|\b[\da-f]{8}-(?:[\da-f]{4}-){3}[\da-f]{12}\b/i
  const diagnostic = /^(?:\{|\[object Object\]|TypeError:)|\b(?:Bearer\s+|sk-)[\w-]+|https?:\/\/|\b[a-z0-9]+_[a-z0-9]+_[a-z0-9_]+\b/i
  if (internalId.test(text) || diagnostic.test(text)) return t('memory.operationError')
  return text
}

// Resolve references only in the model's explanation. The proposed edits and
// original conversations must remain verbatim, even if they contain IDs.
export function reviewExplanation(text: string, originals: readonly { id: string }[], t: TFunction) {
  return originals.reduce((result, item, index) => item.id.length >= 8 && result.includes(item.id)
    ? result.replaceAll(item.id, t('memory.dreamingSourceIndex', { number: index + 1 })) : result, text)
}

// Batch and single-conversation extraction return “event_key：reason”.
export function extractionFailure(reason: string, t: TFunction) {
  const separator = reason.indexOf('：')
  const message = separator > 0 && reason.slice(0, separator).includes(':') ? reason.slice(separator + 1) : reason
  return memoryMessage(message, t) || t('memory.pending.organizeOneFailed')
}
