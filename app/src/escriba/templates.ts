import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { dirname, join } from 'node:path'

export type SummaryTemplateId = 'general' | 'clinico' | 'acta' | 'acciones'

export type SummaryTemplate = {
  id: SummaryTemplateId
  label: string
  description: string
  instructions?: string
}

export const ESCRIBA_TEMPLATES: readonly SummaryTemplate[] = [
  {
    id: 'general',
    label: 'Notas por tema',
    description: 'Notas estructuradas por tema con decisiones y próximos pasos (estándar Escriba).',
  },
  {
    id: 'clinico',
    label: 'Nota clínica / sesión',
    description: 'Evolución, temas trabajados, intervenciones/acuerdos y seguimiento sin especular.',
    instructions: [
      'Redactá una nota clínica clara y fiel únicamente a lo dicho en la transcripción.',
      'Reglas estrictas:',
      '- Escribí todo en español claro y directo, incluidos los títulos.',
      '- Usá solo información presente en la transcripción: no inventes diagnósticos, dosis, fechas ni compromisos.',
      '- Si una palabra parece mal transcripta, señalalo brevemente en vez de adivinar.',
      '- Usá exactamente las secciones Markdown siguientes (sin texto antes del primer "## "):',
      '## Foco y motivo de la sesión',
      '## Temas tratados y evolución',
      '## Acuerdos, indicaciones y próximos pasos',
      '## Observaciones y puntos abiertos',
    ].join('\n'),
  },
  {
    id: 'acta',
    label: 'Acta detallada',
    description: 'Temas tratados, decisiones con fundamento, pendientes y preguntas abiertas.',
    instructions: [
      'Redactá un acta de la conversación en español con estas secciones Markdown (sin introducción previa):',
      '## Temas tratados',
      'Un tema por viñeta, con un par de oraciones concretas cada uno.',
      '## Decisiones',
      'Qué se decidió y por qué.',
      '## Pendientes',
      'Lo que quedó abierto, con responsables y plazos si se mencionaron.',
      '## Preguntas sin responder',
      'Si no hubo, escribí "Ninguna."',
    ].join('\n'),
  },
  {
    id: 'acciones',
    label: 'Solo acciones',
    description: 'Lista concreta de compromisos acordados con responsable y plazo.',
    instructions: [
      'Listá únicamente las acciones concretas acordadas en la conversación en español.',
      'Empezá directamente con "## Acciones acordadas" y una viñeta "- " por acción con responsable y plazo si se mencionaron.',
      'No inventes compromisos. Si no se acordaron acciones, escribí "- No se acordaron acciones."',
    ].join('\n'),
  },
]

const VALID_IDS = new Set<string>(ESCRIBA_TEMPLATES.map((t) => t.id))

let activeTemplateId: SummaryTemplateId = 'general'
let templateStorePath: string | undefined

export function initTemplateStore(userDataDir: string): void {
  templateStorePath = join(userDataDir, 'escriba-template.txt')
  try {
    if (existsSync(templateStorePath)) {
      const saved = readFileSync(templateStorePath, 'utf8').trim()
      if (VALID_IDS.has(saved)) {
        activeTemplateId = saved as SummaryTemplateId
      }
    }
  } catch {
    activeTemplateId = 'general'
  }
}

export function getSelectedTemplateId(): SummaryTemplateId {
  return activeTemplateId
}

export function setSelectedTemplateId(id: string): SummaryTemplateId {
  if (!VALID_IDS.has(id)) return activeTemplateId
  activeTemplateId = id as SummaryTemplateId
  if (templateStorePath) {
    try {
      mkdirSync(dirname(templateStorePath), { recursive: true })
      writeFileSync(templateStorePath, activeTemplateId, 'utf8')
    } catch { /* ignore */ }
  }
  return activeTemplateId
}

export function listEscribaTemplates(): Array<{ id: SummaryTemplateId; label: string; description: string }> {
  return ESCRIBA_TEMPLATES.map(({ id, label, description }) => ({ id, label, description }))
}

/**
 * Hook de 3 líneas en `app/src/main/notes/enhance.ts::enhancePrompt`.
 * - Si la plantilla activa es `'general'`, devuelve `undefined` para preservar el prompt
 *   nativo de Yogurt y su prefijo de caché KV (`readAhead`).
 * - Si hay una plantilla específica de Escriba (`clinico`, `acta`, `acciones`), conserva
 *   exactamente el mismo prefijo `<transcript>...</transcript>` al inicio para no perder
 *   caché KV en Macs ≥32 GB y agrega las reglas de la plantilla elegida.
 */
export function buildEscribaTemplatePrompt(
  input: {
    transcript: string
    parts?: boolean
    title: string
    mine: string
    spelling?: string
    summaryLanguage?: string
  },
  transcriptHead: string,
): string | undefined {
  if (activeTemplateId === 'general') return undefined
  const tpl = ESCRIBA_TEMPLATES.find((t) => t.id === activeTemplateId)
  if (!tpl?.instructions) return undefined
  const mine = input.mine.trim()
  const head = input.parts
    ? ['A continuación hay resúmenes parciales de una sesión larga en orden:', '<transcript>', input.transcript, '</transcript>']
    : [transcriptHead + input.transcript, '</transcript>']
  return [
    ...head,
    '',
    `Sesión: ${input.title || 'Sin título'}`,
    ...(mine ? ['', 'Notas tomadas durante la sesión (pistas, no texto para copiar literal):', '<notes>', mine, '</notes>'] : []),
    ...(input.spelling ? ['', input.spelling] : []),
    ...(input.summaryLanguage ? ['', `Idioma solicitado: ${input.summaryLanguage}.`] : []),
    '',
    tpl.instructions,
  ].join('\n')
}
