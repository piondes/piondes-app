/**
 * Internationalisation de l'interface : français (défaut) et anglais.
 *
 * Le choix de langue est persisté dans le navigateur (localStorage) ;
 * à défaut, la langue du navigateur décide (fr* → français, sinon
 * anglais).
 */
import { createI18n } from 'vue-i18n'

import en from './en'
import fr from './fr'

export const LOCALES = ['fr', 'en'] as const
export type Locale = (typeof LOCALES)[number]

/** Drapeau affiché dans le sélecteur de langue. */
export const LOCALE_FLAGS: Record<Locale, string> = {
  fr: '🇫🇷',
  en: '🇬🇧',
}

const STORAGE_KEY = 'piondes.locale'

/** Langue enregistrée par l'utilisateur, sinon celle du navigateur. */
export function initialLocale(): Locale {
  const saved = localStorage.getItem(STORAGE_KEY)
  if (saved === 'fr' || saved === 'en') return saved
  return navigator.language.toLowerCase().startsWith('fr') ? 'fr' : 'en'
}

/** Persiste le choix de langue dans le navigateur. */
export function persistLocale(locale: Locale) {
  localStorage.setItem(STORAGE_KEY, locale)
}

const i18n = createI18n({
  legacy: false,
  locale: initialLocale(),
  fallbackLocale: 'fr',
  messages: { fr, en },
})

export default i18n
