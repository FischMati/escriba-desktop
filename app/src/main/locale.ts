import { app } from 'electron'
import { matchLocale } from '../shared/i18n'

/** Idioma por defecto de Escriba: español (en tests respeta YOGURT_SYSTEM_LANGUAGES / YOGURT_FAKE). */
export const systemLocale = () =>
  process.env.YOGURT_SYSTEM_LANGUAGES
    ? matchLocale(process.env.YOGURT_SYSTEM_LANGUAGES.split(','))
    : process.env.YOGURT_FAKE === '1'
      ? matchLocale(app.getPreferredSystemLanguages())
      : 'es'
