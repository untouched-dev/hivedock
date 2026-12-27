import assert from 'node:assert/strict'
import { test } from 'node:test'
import zh from '../frontend/src/i18n/locales/zh.ts'
import en from '../frontend/src/i18n/locales/en.ts'
import de from '../frontend/src/i18n/locales/de.ts'

const LOCALES = [
  ['zh', zh],
  ['en', en],
  ['de', de],
]

function flatten(obj, prefix = '', out = {}) {
  for (const [key, value] of Object.entries(obj)) {
    const path = prefix ? `${prefix}.${key}` : key
    if (value !== null && typeof value === 'object' && !Array.isArray(value)) {
      flatten(value, path, out)
    } else {
      out[path] = value
    }
  }
  return out
}

function placeholders(value) {
  return new Set(
    [...String(value).matchAll(/\{\{\s*([^}\s]+)\s*\}\}/g)].map((match) => match[1]),
  )
}

test('zh, en, and de locales define the exact same top-level sections', () => {
  const baseSections = Object.keys(zh).sort()
  for (const [name, locale] of LOCALES.slice(1)) {
    assert.deepEqual(
      Object.keys(locale).sort(),
      baseSections,
      `Top-level sections mismatch in ${name}.ts`,
    )
  }
})

test('zh, en, and de locales have identical flattened leaf keys', () => {
  const zhFlat = flatten(zh)
  for (const [name, locale] of LOCALES.slice(1)) {
    const flat = flatten(locale)
    const missingInTarget = Object.keys(zhFlat).filter((key) => !(key in flat))
    const missingInZh = Object.keys(flat).filter((key) => !(key in zhFlat))
    assert.deepEqual(missingInTarget, [], `Keys missing in ${name}.ts: ${missingInTarget.join(', ')}`)
    assert.deepEqual(missingInZh, [], `Extra keys in ${name}.ts missing from zh.ts: ${missingInZh.join(', ')}`)
  }
})

test('all leaf locale values are non-empty strings with matching types', () => {
  const zhFlat = flatten(zh)
  const invalid = []
  for (const [name, locale] of LOCALES) {
    const flat = flatten(locale)
    for (const key of Object.keys(zhFlat)) {
      if (typeof flat[key] !== 'string' || flat[key].trim().length === 0) {
        invalid.push(`${name}:${key}`)
      }
      if (typeof zhFlat[key] !== typeof flat[key]) {
        invalid.push(`type:${name}:${key}`)
      }
    }
  }
  assert.deepEqual(invalid, [], `Invalid locale entries: ${invalid.join(', ')}`)
})

test('zh, en, and de locales use the same unique interpolation placeholders per key', () => {
  const zhFlat = flatten(zh)
  const mismatches = []
  for (const [name, locale] of LOCALES.slice(1)) {
    const flat = flatten(locale)
    for (const key of Object.keys(zhFlat)) {
      if (!(key in flat)) continue
      const zhVars = [...placeholders(zhFlat[key])].sort()
      const targetVars = [...placeholders(flat[key])].sort()
      if (zhVars.join(',') !== targetVars.join(',')) {
        mismatches.push({ locale: name, key, zh: zhVars, [name]: targetVars })
      }
    }
  }
  assert.deepEqual(mismatches, [], `Placeholder mismatches: ${JSON.stringify(mismatches)}`)
})
