import { existsSync, mkdirSync } from 'node:fs'
import { join } from 'node:path'
import type { Store } from '../main/store'
import { loadEscribaBridge, type EscribaNativeBridge, type LegacyMeetingExport } from './bridge'

const LANG_CODE_TO_WHISPER: Record<string, string> = {
  es: 'spanish',
  en: 'english',
  pt: 'portuguese',
  fr: 'french',
  de: 'german',
  it: 'italian',
}

function normalizeLanguage(lang: string | undefined): string | null {
  if (!lang) return null
  const low = lang.trim().toLowerCase()
  if (!low || low === 'auto') return null
  return LANG_CODE_TO_WHISPER[low] ?? LANG_CODE_TO_WHISPER[low.split('-')[0]] ?? low
}

export type LegacyImportResult = {
  importedMeetings: number
  skippedMeetings: number
  importedAudio: number
}

/**
 * Importa de forma idempotente todas las sesiones existentes en `vault.db` (bóveda previa de Escriba
 * o sesiones sincronizadas vía E2EE) hacia `yogurt.db` cifrado con SQLCipher.
 *
 * REGLA ESTRICTA: jamás borra ni sobrescribe una sesión que ya exista en `store`.
 */
export async function importLegacySessionsIntoStore(
  store: Store,
  meetingsDir: string,
  bridge: Pick<EscribaNativeBridge, 'vaultExportLegacySessions' | 'vaultExportLegacyAudioEnc'> = loadEscribaBridge(),
): Promise<LegacyImportResult> {
  const sessions: LegacyMeetingExport[] = bridge.vaultExportLegacySessions()
  let importedMeetings = 0
  let skippedMeetings = 0
  let importedAudio = 0

  for (const m of sessions) {
    const existing = store.meeting(m.id)
    if (existing) {
      skippedMeetings++
      // Si la sesión ya existía pero faltaba migrar su audio cifrado legacy, lo copiamos sin tocar la sesión.
      if (m.hasAudio) {
        const dest = join(meetingsDir, m.id, 'me.wav.enc')
        if (!existsSync(dest)) {
          mkdirSync(join(meetingsDir, m.id), { recursive: true })
          if (await bridge.vaultExportLegacyAudioEnc(m.id, dest)) importedAudio++
        }
      }
      continue
    }

    const lang = normalizeLanguage(m.language)
    store.db
      .prepare(
        `INSERT INTO meetings (id, title, started_at, ended_at, event_id, app, attendees, state, language, title_source, source)
         VALUES (?, ?, ?, ?, NULL, NULL, '[]', 'done', ?, 'user', 'escriba-vault')`,
      )
      .run(m.id, m.title || 'Sesión', m.startedAt, m.endedAt ?? m.startedAt, lang)

    if (m.segments.length > 0) {
      store.addSegments(
        m.segments.map((s) => ({
          meetingId: m.id,
          track: s.track === 'me' ? 'me' : 'them',
          startMs: s.startMs,
          endMs: s.endMs,
          text: s.text,
          speaker: s.speaker,
          ...(s.hidden ? { hidden: true } : {}),
        })),
      )
    }

    if (m.summary && m.summary.trim()) {
      store.setNotes(m.id, { enhanced: m.summary, edited: m.summaryEdited })
    }

    if (m.hasAudio) {
      const destDir = join(meetingsDir, m.id)
      const dest = join(destDir, 'me.wav.enc')
      mkdirSync(destDir, { recursive: true })
      if (await bridge.vaultExportLegacyAudioEnc(m.id, dest)) importedAudio++
    }

    importedMeetings++
  }

  if (importedMeetings > 0 || importedAudio > 0) {
    console.info(
      'ESCRIBA VAULT',
      `migración retrocompatible: ${importedMeetings} sesiones importadas, ${skippedMeetings} ya presentes, ${importedAudio} pistas de audio cifradas`,
    )
  }

  return { importedMeetings, skippedMeetings, importedAudio }
}
