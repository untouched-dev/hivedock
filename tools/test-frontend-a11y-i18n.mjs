import assert from 'node:assert/strict'
import fs from 'node:fs'
import path from 'node:path'
import { test } from 'node:test'
import { LOCALES, RTL_LOCALES, localeDirection } from '../frontend/src/i18n/locales.ts'

test('supports all 15 Masterplan v2 locales including ar/fa RTL', () => {
  const expected = ['id', 'de', 'en', 'es-ES', 'fr', 'it', 'pt-BR', 'tr', 'ru', 'uk', 'ar', 'fa', 'zh-CN', 'zh-TW', 'ko']
  assert.deepEqual([...LOCALES].sort(), expected.sort())
  assert.deepEqual([...RTL_LOCALES].sort(), ['ar', 'fa'])
  assert.equal(localeDirection('ar'), 'rtl')
  assert.equal(localeDirection('fa'), 'rtl')
  assert.equal(localeDirection('de'), 'ltr')
  assert.equal(localeDirection('en'), 'ltr')
})

test('key modal and login components expose semantic accessibility hooks', () => {
  const loginSrc = fs.readFileSync(path.resolve('frontend/src/components/LoginScreen.tsx'), 'utf8')
  assert.match(loginSrc, /LanguageSwitcher/, 'LoginScreen should embed LanguageSwitcher')
  assert.match(loginSrc, /role="alert"/, 'LoginScreen errors should use role="alert"')
  assert.match(loginSrc, /role="status"/, 'LoginScreen notices should use role="status"')
  assert.match(loginSrc, /htmlFor=/, 'LoginScreen inputs should have explicit labels')

  const pickerSrc = fs.readFileSync(path.resolve('frontend/src/components/ServerFilePickerModal.tsx'), 'utf8')
  assert.match(pickerSrc, /role="dialog"/, 'File picker should have role="dialog"')
  assert.match(pickerSrc, /aria-modal="true"/, 'File picker should set aria-modal="true"')
  assert.match(pickerSrc, /e\.key === 'Escape'/, 'File picker should support Escape dismissal')
})
