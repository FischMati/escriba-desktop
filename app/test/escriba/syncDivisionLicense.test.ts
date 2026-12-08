import { generateKeyPairSync, sign } from 'node:crypto'
import { existsSync, mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { afterEach, describe, expect, it } from 'vitest'
import { loadEscribaBridge, type LegacyMeetingExport } from '../../src/escriba/bridge'
import { openVaultDatabase } from '../../src/escriba/encryptedDb'
import { reconcileVaultIntoStore } from '../../src/escriba/syncBridge'
import {
  getSelectedTemplateId,
  initTemplateStore,
  listEscribaTemplates,
  setSelectedTemplateId,
} from '../../src/escriba/templates'
import { enhancePrompt, transcriptHead } from '../../src/main/notes/enhance'
import { openStore } from '../../src/main/store'

function encodeUvarint(n: bigint): number[] {
  const out: number[] = []
  let v = n
  while (v >= 0x80n) {
    out.push(Number((v & 0x7fn) | 0x80n))
    v >>= 7n
  }
  out.push(Number(v))
  return out
}

function encodeZigzagI64(n: bigint): number[] {
  const zz = n >= 0n ? n << 1n : ((-n) << 1n) - 1n
  return encodeUvarint(zz)
}

function encodePostcardString(s: string): number[] {
  const bytes = Buffer.from(s, 'utf8')
  return [...encodeUvarint(BigInt(bytes.length)), ...bytes]
}

function issueTestLicense(
  privateKey: ReturnType<typeof generateKeyPairSync>['privateKey'],
  lic: { id: string; name: string; plan: string; issuedAt: number; expiresAt: number | null },
): string {
  const payload = Buffer.from([
    ...encodePostcardString(lic.id),
    ...encodePostcardString(lic.name),
    ...encodePostcardString(lic.plan),
    ...encodeZigzagI64(BigInt(lic.issuedAt)),
    ...(lic.expiresAt == null ? [0] : [1, ...encodeZigzagI64(BigInt(lic.expiresAt))]),
  ])
  const signingInput = Buffer.concat([Buffer.from('escriba/v1/license', 'utf8'), payload])
  const signature = sign(null, signingInput, privateKey)
  return `ESCRIBA-${payload.toString('base64url')}.${signature.toString('base64url')}`
}

const dirs: string[] = []
function tempDir(prefix: string): string {
  const d = mkdtempSync(join(tmpdir(), prefix))
  dirs.push(d)
  return d
}

afterEach(() => {
  try { loadEscribaBridge().vaultLock() } catch { /* ignore */ }
  setSelectedTemplateId('general')
  while (dirs.length) {
    const d = dirs.pop()!
    rmSync(d, { recursive: true, force: true })
  }
})

describe('Fase 3: Licencias Ed25519, plantillas KV-safe, sync y división de sesiones', () => {
  it('gestiona prueba de 30 días y activa/verifica/rechaza licencias Ed25519 offline', () => {
    const bridge = loadEscribaBridge()
    const dir = tempDir('escriba-lic-')

    // Genera un par de claves Ed25519 efímero para el emisor de prueba.
    const { publicKey, privateKey } = generateKeyPairSync('ed25519')
    const rawSpki = publicKey.export({ format: 'der', type: 'spki' })
    // Los últimos 32 bytes de SPKI Ed25519 son la clave pública cruda.
    const pubHex = rawSpki.subarray(rawSpki.length - 32).toString('hex')

    const initial = bridge.licenseStatus(dir, pubHex)
    expect(initial.state).toBe('trial')
    expect(initial.allowsUse).toBe(true)
    expect(initial.daysLeft).toBe(30)
    expect(existsSync(join(dir, 'prueba.json'))).toBe(true)

    const validKey = issueTestLicense(privateKey, {
      id: 'LIC-TEST-01',
      name: 'Consultorio Dra. Paz',
      plan: 'personal',
      issuedAt: Date.now() - 1000,
      expiresAt: Date.now() + 90 * 86_400_000,
    })

    const active = bridge.licenseActivate(dir, validKey, pubHex)
    expect(active.state).toBe('valid')
    expect(active.allowsUse).toBe(true)
    expect(active.name).toBe('Consultorio Dra. Paz')
    expect(active.plan).toBe('personal')
    expect(existsSync(join(dir, 'licencia.txt'))).toBe(true)

    // Modificar 1 carácter de la firma debe ser rechazado.
    const tampered = validKey.slice(0, -1) + (validKey.endsWith('A') ? 'B' : 'A')
    expect(() => bridge.licenseActivate(dir, tampered, pubHex)).toThrow()

    // Al quitar la licencia vuelve al estado de prueba sin borrar `prueba.json`.
    const removed = bridge.licenseRemove(dir, pubHex)
    expect(removed.state).toBe('trial')
    expect(removed.allowsUse).toBe(true)
  })

  it('conserva el prefijo de caché KV en plantillas Escriba y deja intacto general', () => {
    const dir = tempDir('escriba-tpl-')
    initTemplateStore(dir)
    expect(getSelectedTemplateId()).toBe('general')
    expect(listEscribaTemplates().map((t) => t.id)).toEqual(['general', 'clinico', 'acta', 'acciones'])

    const transcript = 'You: Hola, ¿cómo venís esta semana?\nAna: Mejor, dormí más horas.'
    const baseInput = {
      title: 'Sesión semanal',
      attendees: [],
      mine: 'Revisar sueño',
      transcript,
      language: 'Spanish',
    }

    const defaultPrompt = enhancePrompt(baseInput)
    expect(defaultPrompt.startsWith(transcriptHead + transcript)).toBe(true)
    expect(defaultPrompt).toContain('## Next steps')

    setSelectedTemplateId('clinico')
    const clinicoPrompt = enhancePrompt({ ...baseInput, note: 'Mantené un tono breve' })
    expect(clinicoPrompt.startsWith(transcriptHead + transcript)).toBe(true)
    expect(clinicoPrompt).toContain('## Foco y motivo de la sesión')
    expect(clinicoPrompt).toContain('Mantené un tono breve')

    // Recargar desde disco verifica persistencia de la plantilla elegida.
    initTemplateStore(dir)
    expect(getSelectedTemplateId()).toBe('clinico')
  })

  it('refleja sesiones en vault.db, divide sesiones con firma Ed25519 y proyecta en yogurt.db cifrada sin cambiar su schema', async () => {
    const bridge = loadEscribaBridge()
    const dir = tempDir('escriba-div-')
    await bridge.vaultCreate(dir, 'Mati', 'clave-super-segura-2026')

    // Configuración de sync y validación de relay URL.
    const st0 = bridge.syncGetSettings()
    expect(st0.syncEnabled).toBe(true)
    expect(st0.relayUrl).toContain('https://')
    const st1 = bridge.syncSaveSettings(false, 'https://relay.ejemplo.ar/')
    expect(st1.syncEnabled).toBe(false)
    expect(st1.relayUrl).toBe('https://relay.ejemplo.ar')
    expect(() => bridge.syncSaveSettings(true, 'http://inseguro.ejemplo.ar')).toThrow()

    const store = openStore(join(dir, 'yogurt.db'), (file) => openVaultDatabase(file))
    try {
      const startedAt = Date.now() - 3_600_000
      const m = store.createMeeting({
        title: 'Sesión doble',
        startedAt,
        endedAt: startedAt + 3_000_000,
        eventId: null,
        app: 'Google Meet',
        attendees: [],
        state: 'done',
      })
      store.setNotes(m.id, { mine: 'Nota manual del padre', enhanced: '## Resumen previo' })
      store.addSegments([
        { meetingId: m.id, track: 'me', startMs: 0, endMs: 4000, text: 'Primera parte inicio', speaker: 'me' },
        { meetingId: m.id, track: 'them', startMs: 5000, endMs: 9000, text: 'Primera parte cierre', speaker: 'Lucía' },
        { meetingId: m.id, track: 'me', startMs: 2_400_000, endMs: 2_405_000, text: 'Segunda sesión inicio', speaker: 'me' },
        { meetingId: m.id, track: 'them', startMs: 2_406_000, endMs: 2_410_000, text: 'Segunda sesión cierre', speaker: 'Lucía' },
      ])

      const segs = store.segments(m.id).map((s) => ({
        startMs: s.startMs,
        endMs: s.endMs,
        speaker: s.track === 'me' ? 'me' : s.speaker,
        text: s.text,
      }))
      bridge.syncMirrorAndShare(m.id, m.title, 'es', m.startedAt, m.endedAt, JSON.stringify(segs), [])

      const info = bridge.divisionInfo(m.id)
      expect(info).not.toBeNull()
      expect(info!.mine).toBe(true)
      expect(info!.segments).toHaveLength(4)

      // Ignorar un sugerido persiste en vault.db.
      expect(bridge.divisionDismissSplit(m.id, 2)).toBe(true)
      expect(bridge.divisionInfo(m.id)?.dismissed).toContain(2)

      // Dividir en seq=2 (tercer fragmento).
      const split = bridge.divisionSplit(m.id, 2)
      expect(split.childId).toBeTruthy()
      expect(split.parentSegments.map((s) => s.text)).toEqual(['Primera parte inicio', 'Primera parte cierre'])
      expect(split.childSegments.map((s) => s.text)).toEqual(['Segunda sesión inicio', 'Segunda sesión cierre'])

      // Proyección en yogurt.db cifrada conservando las notas del padre.
      const oldSegs = store.segments(m.id, { hidden: true })
      store.deleteSegments(oldSegs.map((s) => s.id))
      store.addSegments(
        split.parentSegments.map((s) => ({
          meetingId: m.id,
          track: s.speaker === 'me' ? 'me' : 'them',
          startMs: s.startMs,
          endMs: s.endMs,
          text: s.text,
          speaker: s.speaker,
        })),
      )
      store.db
        .prepare(
          `INSERT INTO meetings (id, title, started_at, ended_at, event_id, app, attendees, state, language, title_source, source)
           VALUES (?, ?, ?, ?, NULL, ?, '[]', 'done', 'spanish', 'user', 'escriba-split')`,
        )
        .run(split.childId, split.childTitle, split.childStartedAt, m.endedAt, m.app)
      store.addSegments(
        split.childSegments.map((s) => ({
          meetingId: split.childId,
          track: s.speaker === 'me' ? 'me' : 'them',
          startMs: s.startMs,
          endMs: s.endMs,
          text: s.text,
          speaker: s.speaker,
        })),
      )

      expect(store.notes(m.id).mine).toBe('Nota manual del padre')
      expect(store.segments(m.id).map((s) => s.text)).toEqual(['Primera parte inicio', 'Primera parte cierre'])
      expect(store.meeting(split.childId)?.source).toBe('escriba-split')
      expect(store.segments(split.childId).map((s) => s.text)).toEqual(['Segunda sesión inicio', 'Segunda sesión cierre'])

      // Sesiones privadas no compartidas devuelven false en syncUpdateSharedMeeting (no encolan nada).
      const priv = store.createMeeting({ title: 'Privada', startedAt, endedAt: startedAt + 5000, eventId: null, app: null, attendees: [], state: 'done' })
      expect(bridge.syncUpdateSharedMeeting(priv.id, 'Privada', '[]', null, false)).toBe(false)
    } finally {
      store.close()
    }
  })

  it('reconcileVaultIntoStore proyecta divisiones remotas (acorta padre sin duplicar) y actualizaciones de resumen/título respetando ediciones locales', async () => {
    const dir = tempDir('escriba-reconcile-')
    const store = openStore(join(dir, 'yogurt.db'))
    try {
      const parentId = 'aaaaaaaa-1111-4111-8111-111111111111'
      const childId = 'bbbbbbbb-2222-4222-8222-222222222222'
      let remoteVaultState: LegacyMeetingExport[] = [
        {
          id: parentId,
          title: 'Sesión compartida original',
          startedAt: 1700000000000,
          endedAt: 1700003600000,
          language: 'es',
          summary: '## Resumen v1',
          summaryEdited: false,
          hasAudio: false,
          isMine: false,
          segments: [
            { seq: 0, track: 'me' as const, startMs: 0, endMs: 2000, text: 'Parte 1A', speaker: 'me', hidden: false },
            { seq: 1, track: 'them' as const, startMs: 2500, endMs: 4500, text: 'Parte 1B', speaker: 'Dra. Paz', hidden: false },
            { seq: 2, track: 'me' as const, startMs: 1_800_000, endMs: 1_802_000, text: 'Parte 2A', speaker: 'me', hidden: false },
            { seq: 3, track: 'them' as const, startMs: 1_802_500, endMs: 1_805_000, text: 'Parte 2B', speaker: 'Dra. Paz', hidden: false },
          ],
        },
      ]
      const fakeBridge = {
        vaultExportLegacySessions: () => remoteVaultState,
        vaultExportLegacyAudioEnc: async () => false,
      }

      // 1) Llegada inicial de la sesión compartida.
      expect(await reconcileVaultIntoStore(store, join(dir, 'meetings'), fakeBridge)).toBe(true)
      expect(store.segments(parentId).map((s) => s.text)).toEqual(['Parte 1A', 'Parte 1B', 'Parte 2A', 'Parte 2B'])
      expect(store.notes(parentId).enhanced).toBe('## Resumen v1')
      store.setNotes(parentId, { mine: 'Mis apuntes privados del padre' })

      // 2) El contacto divide remotamente la sesión en seq=2, actualiza título y comparte resumen v2.
      remoteVaultState = [
        {
          ...remoteVaultState[0],
          title: 'Sesión parte 1 (renombrada)',
          summary: '## Resumen v2 actualizado',
          segments: remoteVaultState[0].segments.slice(0, 2),
        },
        {
          id: childId,
          title: 'Sesión parte 2',
          startedAt: 1700001800000,
          endedAt: 1700003600000,
          language: 'es',
          summary: null,
          summaryEdited: false,
          hasAudio: false,
          isMine: false,
          segments: [
            { seq: 0, track: 'me' as const, startMs: 0, endMs: 2000, text: 'Parte 2A', speaker: 'me', hidden: false },
            { seq: 1, track: 'them' as const, startMs: 2500, endMs: 5000, text: 'Parte 2B', speaker: 'Dra. Paz', hidden: false },
          ],
        },
      ]

      expect(await reconcileVaultIntoStore(store, join(dir, 'meetings'), fakeBridge)).toBe(true)
      // El padre quedó acortado SIN segmentos duplicados, conservó apuntes privados y tomó título + resumen v2.
      expect(store.meeting(parentId)?.title).toBe('Sesión parte 1 (renombrada)')
      expect(store.segments(parentId).map((s) => s.text)).toEqual(['Parte 1A', 'Parte 1B'])
      expect(store.notes(parentId).mine).toBe('Mis apuntes privados del padre')
      expect(store.notes(parentId).enhanced).toBe('## Resumen v2 actualizado')
      // La sesión hija se creó correctamente con los segmentos recortados.
      expect(store.meeting(childId)?.title).toBe('Sesión parte 2')
      expect(store.segments(childId).map((s) => s.text)).toEqual(['Parte 2A', 'Parte 2B'])

      // 3) Si el receptor edita manualmente su copia del resumen, nuevas versiones remotas NO pisan su edición.
      store.setNotes(parentId, { enhanced: '## Mi edición manual local', edited: true })
      remoteVaultState[0] = { ...remoteVaultState[0], summary: '## Resumen v3 remoto' }
      await reconcileVaultIntoStore(store, join(dir, 'meetings'), fakeBridge)
      expect(store.notes(parentId).enhanced).toBe('## Mi edición manual local')
    } finally {
      store.close()
    }
  })

  it('reconcileVaultIntoStore jamás borra segmentos ni ecos ocultos de una sesión propia salvo ante meetingUpdated explícito', async () => {
    const dir = tempDir('escriba-own-race-')
    const store = openStore(join(dir, 'yogurt.db'))
    try {
      const own = store.createMeeting({
        title: 'Mi sesión propia compartida',
        startedAt: 1700000000000,
        endedAt: 1700003600000,
        eventId: null,
        app: 'Google Meet',
        attendees: [],
        state: 'done',
      })
      // yogurt.db tiene 1 segmento de eco oculto + 3 segmentos visibles (1 recién agregado tras reanudar).
      store.addSegments([
        { meetingId: own.id, track: 'me', startMs: 0, endMs: 1000, text: 'Visible 1', speaker: 'me' },
        { meetingId: own.id, track: 'me', startMs: 1100, endMs: 1500, text: 'Eco oculto', speaker: 'me', hidden: true },
        { meetingId: own.id, track: 'them', startMs: 2000, endMs: 4000, text: 'Visible 2', speaker: 'Paciente' },
        { meetingId: own.id, track: 'me', startMs: 1_800_000, endMs: 1_803_000, text: 'Recién reanudado', speaker: 'me' },
      ])

      // vault.db todavía solo espejó los 2 primeros visibles (sin eco oculto ni segmento recién reanudado).
      let vaultState: LegacyMeetingExport[] = [
        {
          id: own.id,
          title: 'Mi sesión propia compartida',
          startedAt: own.startedAt,
          endedAt: own.endedAt,
          language: 'es',
          summary: null,
          summaryEdited: false,
          hasAudio: false,
          isMine: true,
          segments: [
            { seq: 0, track: 'me', startMs: 0, endMs: 1000, text: 'Visible 1', speaker: 'me', hidden: false },
            { seq: 1, track: 'them', startMs: 2000, endMs: 4000, text: 'Visible 2', speaker: 'Paciente', hidden: false },
          ],
        },
      ]
      const fakeBridge = {
        vaultExportLegacySessions: () => vaultState,
        vaultExportLegacyAudioEnc: async () => false,
      }

      // 1) Evento de otro contacto (otra reunión) NO debe tocar nuestra sesión propia.
      const otherId = 'cccccccc-3333-4333-8333-333333333333'
      expect(
        await reconcileVaultIntoStore(store, join(dir, 'meetings'), fakeBridge, {
          affectedIds: new Set([otherId]),
          ownSplitIds: new Set(),
        }),
      ).toBe(false)
      expect(store.segments(own.id, { hidden: true })).toHaveLength(4)

      // 2) Incluso sin filtro de affectedIds o con otro evento sobre la sesión (sin ownSplitIds), NO borra nada.
      expect(
        await reconcileVaultIntoStore(store, join(dir, 'meetings'), fakeBridge, {
          affectedIds: new Set([own.id]),
          ownSplitIds: new Set(),
        }),
      ).toBe(false)
      expect(store.segments(own.id).map((s) => s.text)).toEqual(['Visible 1', 'Visible 2', 'Recién reanudado'])
      expect(store.segments(own.id, { hidden: true })).toHaveLength(4)

      // 3) Cuando sí se aplicó una solicitud de división (ownSplitIds incluye own.id) y vault.db tiene los 2 visibles
      // del tramo padre + una sesión hija nueva, recorta SOLO el segmento posterior y conserva el eco oculto previo.
      const childId = 'dddddddd-4444-4444-8444-444444444444'
      vaultState = [
        vaultState[0],
        {
          id: childId,
          title: 'Mi sesión propia compartida (parte 2)',
          startedAt: own.startedAt + 1_800_000,
          endedAt: own.endedAt,
          language: 'es',
          summary: null,
          summaryEdited: false,
          hasAudio: false,
          isMine: true,
          segments: [{ seq: 0, track: 'me', startMs: 0, endMs: 3000, text: 'Recién reanudado', speaker: 'me', hidden: false }],
        },
      ]
      expect(
        await reconcileVaultIntoStore(store, join(dir, 'meetings'), fakeBridge, {
          affectedIds: new Set([own.id]),
          ownSplitIds: new Set([own.id]),
        }),
      ).toBe(true)
      expect(store.segments(own.id).map((s) => s.text)).toEqual(['Visible 1', 'Visible 2'])
      // El eco oculto del tramo padre sobrevivió intacto para poder restaurarlo si hace falta.
      expect(store.segments(own.id, { hidden: true }).some((s) => s.hidden && s.text === 'Eco oculto')).toBe(true)
      expect(store.segments(childId).map((s) => s.text)).toEqual(['Recién reanudado'])
    } finally {
      store.close()
    }
  })
})
