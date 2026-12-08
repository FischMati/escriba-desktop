/**
 * Reemplaza menciones visibles de la marca upstream ("Yogurt") por "Escriba" en runtime
 * y corrige traducciones literales torpes del locale español sin tocar los JSON upstream
 * (cero conflictos en merges con FrigadeHQ/yogurt).
 */
const ES_OVERRIDES: Record<string, string> = {
  "Your summary is waiting for Yogurt's AI to download.": 'Descargando el modelo de resúmenes…',
  "Your question is waiting for Yogurt's AI to download.": 'Descargando el modelo local…',
  'Waiting for Yogurt AI to download': 'Descargando el modelo local…',
  'Downloading AI': 'Descargando modelo local',
  'Downloading AI · {percent}': 'Descargando modelo local · {percent}',
  'AI download stopped': 'Descarga del modelo detenida',
  'Upgrading AI': 'Actualizando modelo local',
  'Upgrading AI · {percent}': 'Actualizando modelo local · {percent}',
  'AI upgrade paused': 'Actualización del modelo en pausa',
  'AI upgrade skipped': 'Actualización del modelo omitida',
  'Getting ready to answer. Yogurt is still setting up.': 'Preparando el modelo local…',
  'You can record meetings. AI summaries and Ask work when this finishes.':
    'Ya podés grabar. Los resúmenes y Preguntar estarán disponibles al terminar la descarga.',
}

export function escribaOverride(lang: string, key: string): string | undefined {
  if (lang === 'es') return ES_OVERRIDES[key]
  return undefined
}

export function brandText(text: string): string {
  return text.replace(/\bYogurt\b/g, 'Escriba')
}
