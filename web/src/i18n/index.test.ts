// @vitest-environment jsdom
/**
 * Tests du choix de langue initiale (i18n) : priorité au choix
 * persisté, sinon la langue du navigateur (TEST-03).
 */
import { afterEach, describe, expect, it, vi } from 'vitest'
import { initialLocale } from './index'

afterEach(() => {
  localStorage.clear()
  vi.unstubAllGlobals()
})

describe('initialLocale', () => {
  it('reprend le choix persisté (clé piondes.locale)', () => {
    localStorage.setItem('piondes.locale', 'en')
    expect(initialLocale()).toBe('en')
    localStorage.setItem('piondes.locale', 'fr')
    expect(initialLocale()).toBe('fr')
  })

  it('ignore une valeur persistée invalide', () => {
    localStorage.setItem('piondes.locale', 'de')
    vi.stubGlobal('navigator', { language: 'fr-FR' })
    expect(initialLocale()).toBe('fr')
  })

  it('suit la langue du navigateur à défaut de choix', () => {
    vi.stubGlobal('navigator', { language: 'fr-FR' })
    expect(initialLocale()).toBe('fr')
    vi.stubGlobal('navigator', { language: 'en-GB' })
    expect(initialLocale()).toBe('en')
  })
})
