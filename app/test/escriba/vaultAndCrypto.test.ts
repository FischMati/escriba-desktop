import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { openStore } from '../../src/main/store'
import { Library } from '../../src/main/library/store'
import { exportBackup, importBackup } from '../../src/main/backup'
import { AUDIO_SCHEME } from '../../src/main/audio'
import { loadEscribaBridge } from '../../src/escriba/bridge'
import { openVaultDatabase } from '../../src/escriba/encryptedDb'
import {
  createEncryptedAudioHandler,
  decryptedTrackIterable,
  decryptMeetingAudioForAppend,
  encryptedPlaybackFile,
  encryptedTrackFile,
  encryptFinishedMeetingsInDir,
  encryptMeetingAudio,
} from '../../src/escriba/encryptedAudio'
import { importLegacySessionsIntoStore } from '../../src/escriba/legacyMigration'

const dirs: string[] = []
function tempDir(prefix: string): string {
  const d = mkdtempSync(join(tmpdir(), prefix))
  dirs.push(d)
  return d
}

beforeEach(() => {
  process.env.ESCRIBA_TEST_DEVICE_SECRET = 'phase2-test-device-secret'
  process.env.ESCRIBA_FAST_KDF_FOR_TESTS = '1'
})

afterEach(() => {
  loadEscribaBridge().vaultLock()
  delete process.env.ESCRIBA_TEST_DEVICE_SECRET
  delete process.env.ESCRIBA_FAST_KDF_FOR_TESTS
  for (const d of dirs.splice(0)) rmSync(d, { recursive: true, force: true })
})

describe('Fase 2: Bóveda SQLCipher + Audio cifrado + Retrocompatibilidad', () => {
  it('cifra yogurt.db + FTS5 + vectores RAG en reposo y rechaza apertura sin clave', async () => {
    const bridge = loadEscribaBridge()
    const dataDir = tempDir('escriba-p2-vault-')
    const { recoveryCode, profile } = await bridge.vaultCreate(dataDir, 'Farid', 'mi-frase-secreta-clinica')
    expect(profile.displayName).toBe('Farid')
    expect(recoveryCode.replace(/[^A-Z0-9]/gi, '').length).toBeGreaterThanOrEqual(30)

    const dbPath = join(dataDir, 'yogurt.db')
    const store = openStore(dbPath, (f) => openVaultDatabase(f))
    const lib = new Library(store.db)
    const m = store.createMeeting({
      title: 'Sesión confidencial de diagnóstico',
      startedAt: 10_000,
      endedAt: 20_000,
      eventId: null,
      app: 'Google Meet',
      attendees: [],
      state: 'done',
    })
    store.addSegments([
      { meetingId: m.id, track: 'me', startMs: 0, endMs: 2500, text: 'Ajustamos la dosis de clonazepam esta semana.', speaker: 'me' },
    ])
    lib.setChunks(m.id, 'sig-1', ['Farid'], [{ startMs: 0, endMs: 2500, text: 'Ajustamos la dosis de clonazepam esta semana.', speakers: ['Farid'] }])
    const chunkId = lib.chunksOf(m.id)[0].id
    const vec = new Float32Array([0.25, -0.5, 0.75, 1.0])
    lib.setVector(chunkId, 'embed-gemma', vec)
    store.close()

    // 1. SQLite plano SIN clave debe fallar al consultar.
    expect(() => {
      const plain = new DatabaseSync(dbPath, { readOnly: true })
      try {
        plain.prepare('SELECT * FROM meetings').all()
      } finally {
        plain.close()
      }
    }).toThrow()

    // 2. Cero texto plano en disco (`yogurt.db`, `-wal`, `-shm`).
    for (const f of [dbPath, `${dbPath}-wal`, `${dbPath}-shm`]) {
      if (!existsSync(f)) continue
      const raw = readFileSync(f).toString('latin1')
      expect(raw).not.toContain('clonazepam')
      expect(raw).not.toContain('diagnóstico')
    }

    // 3. Bloquear -> cambiar contraseña -> desbloquear preserva la misma clave SQLCipher y vectores RAG exactos.
    await bridge.vaultChangePassphrase('mi-frase-secreta-clinica', 'nueva-frase-aun-mas-larga')
    expect(bridge.vaultLock()).toBe(true)
    await bridge.vaultUnlock(dataDir, 'nueva-frase-aun-mas-larga', null)

    const reopened = openStore(dbPath, (f) => openVaultDatabase(f))
    const reopenedLib = new Library(reopened.db)
    expect(reopened.meeting(m.id)?.title).toBe('Sesión confidencial de diagnóstico')
    expect(reopened.segments(m.id)[0]?.text).toContain('clonazepam')
    const vectors = reopenedLib.vectors('embed-gemma', [m.id])
    expect(vectors).toHaveLength(1)
    expect(Array.from(vectors[0].vector)).toEqual([0.25, -0.5, 0.75, 1.0])
    reopened.close()
  })

  it('migra automáticamente una yogurt.db previa en texto plano a SQLCipher sin perder sesiones', async () => {
    const bridge = loadEscribaBridge()
    const dataDir = tempDir('escriba-p2-plain-migrate-')
    const dbPath = join(dataDir, 'yogurt.db')

    // Crear DB previa en claro con una sesión existente.
    const plainStore = openStore(dbPath)
    const prev = plainStore.createMeeting({
      title: 'Sesión anterior en claro',
      startedAt: 5000,
      endedAt: 9000,
      eventId: null,
      app: null,
      attendees: [],
      state: 'done',
    })
    plainStore.addSegments([{ meetingId: prev.id, track: 'them', startMs: 0, endMs: 1500, text: 'No perder esta sesión jamás.', speaker: 'Paciente' }])
    plainStore.close()

    await bridge.vaultCreate(dataDir, 'Matías', 'clave-segura-de-prueba')
    const encryptedStore = openStore(dbPath, (f) => openVaultDatabase(f))
    expect(encryptedStore.meeting(prev.id)?.title).toBe('Sesión anterior en claro')
    expect(encryptedStore.segments(prev.id)[0]?.text).toBe('No perder esta sesión jamás.')
    encryptedStore.close()

    // El archivo ahora está cifrado en disco.
    const raw = readFileSync(dbPath).toString('latin1')
    expect(raw.startsWith('SQLite format 3\0')).toBe(false)
    expect(raw).not.toContain('No perder esta sesión jamás')
  })

  it('cifra pistas en bloques AEAD 64 KB, borra planos y hace streaming Range 206 exacto', async () => {
    const bridge = loadEscribaBridge()
    const dataDir = tempDir('escriba-p2-audio-')
    await bridge.vaultCreate(dataDir, 'Laura', 'clave-audio-super-segura')

    const meetingId = '11111111-2222-4333-8444-555555555555'
    const dir = join(dataDir, 'meetings', meetingId)
    const plainMe = Buffer.alloc(160 * 1024)
    plainMe.write('RIFF', 0, 'ascii')
    plainMe.write('WAVE', 8, 'ascii')
    for (let i = 16; i < plainMe.length; i++) plainMe[i] = (i * 13) & 0xff
    const plainClean = Buffer.from(plainMe)
    plainClean[20] = 0xaa

    const mePath = join(dir, 'me.wav')
    const cleanPath = join(dir, 'me-clean.wav')
    // Crear directorio y archivos planos simulando cierre de grabación.
    await import('node:fs').then((fs) => {
      fs.mkdirSync(dir, { recursive: true })
      fs.writeFileSync(mePath, plainMe)
      fs.writeFileSync(cleanPath, plainClean)
    })

    const encryptedCount = await encryptMeetingAudio(dir, ['wav'])
    expect(encryptedCount).toBe(2)
    expect(existsSync(mePath)).toBe(false)
    expect(existsSync(cleanPath)).toBe(false)
    expect(encryptedTrackFile(dir, 'me', ['wav'])).toBe(`${mePath}.enc`)
    expect(encryptedPlaybackFile(dir, 'me', ['wav'])).toBe(`${cleanPath}.enc`)

    // En disco no queda cabecera RIFF/WAVE en texto plano.
    const encRaw = readFileSync(`${mePath}.enc`).toString('latin1')
    expect(encRaw.startsWith('ESCAUD01')).toBe(true)
    expect(encRaw).not.toContain('RIFF')

    // Handler de AUDIO_SCHEME con Range cruzando frontera de 64 KB -> 206 Partial Content exacto sobre me-clean.
    const handler = createEncryptedAudioHandler({
      dirOf: () => dir,
      known: () => true,
      ready: async () => {},
      exts: ['wav'],
    })
    const res = await handler(new Request(`${AUDIO_SCHEME}://${meetingId}/me`, { headers: { range: 'bytes=65000-132000' } }))
    expect(res.status).toBe(206)
    expect(res.headers.get('content-type')).toBe('audio/wav')
    expect(res.headers.get('content-range')).toBe(`bytes 65000-132000/${plainClean.length}`)
    const got = Buffer.from(await res.arrayBuffer())
    expect(got.equals(plainClean.subarray(65000, 132001))).toBe(true)

    // Lectura temporal para re-transcripción borra el archivo efímero al finalizar.
    let readBytes = 0
    const iter = decryptedTrackIterable(`${mePath}.enc`, (plain) => ({
      async *[Symbol.asyncIterator]() {
        readBytes = readFileSync(plain).length
        yield new Float32Array([0.1, 0.2])
      },
    }))
    for await (const chunk of iter) {
      expect(chunk.length).toBe(2)
    }
    expect(readBytes).toBe(plainMe.length)
  })

  it('exporta backup cifrado (sin DB en claro) e importa tanto backup cifrado como backup legacy en claro', async () => {
    const bridge = loadEscribaBridge()
    const dataDir = tempDir('escriba-p2-backup-')
    await bridge.vaultCreate(dataDir, 'Matías', 'clave-backup-cifrado-123')

    const s1 = openStore(join(dataDir, 's1.db'), (f) => openVaultDatabase(f))
    const m = s1.createMeeting({ title: 'Sesión protegida', startedAt: 1000, endedAt: 2000, eventId: null, app: null, attendees: [], state: 'done' })
    s1.addSegments([{ meetingId: m.id, track: 'me', startMs: 0, endMs: 1000, text: 'Palabra secreta backup', speaker: 'me' }])
    const zipEnc = join(dataDir, 'backup-enc.zip')
    await exportBackup({ db: s1.db, meetingsDir: join(dataDir, 'm1'), out: zipEnc, appVersion: '0.1.0' })
    s1.close()

    // Verificar que el ZIP exportado no contiene texto plano de la sesión.
    expect(readFileSync(zipEnc).toString('latin1')).not.toContain('Palabra secreta backup')

    // Importar en otra bóveda abierta con la misma clave.
    const s2 = openStore(join(dataDir, 's2.db'), (f) => openVaultDatabase(f))
    const r1 = await importBackup({ db: s2.db, meetingsDir: join(dataDir, 'm2'), zip: zipEnc })
    expect(r1).toMatchObject({ ok: true, added: 1, skipped: 0 })
    expect(s2.segments(m.id)[0]?.text).toBe('Palabra secreta backup')

    // Además, importar un backup legacy de Yogurt en texto plano en la bóveda cifrada también funciona.
    const legacyDir = tempDir('escriba-p2-legacy-zip-')
    const plain = openStore(join(legacyDir, 'plain.db'))
    const mOld = plain.createMeeting({ title: 'Sesión Yogurt previa', startedAt: 3000, endedAt: 4000, eventId: null, app: null, attendees: [], state: 'done' })
    const zipPlain = join(legacyDir, 'backup-plain.zip')
    await exportBackup({ db: plain.db, meetingsDir: join(legacyDir, 'mp'), out: zipPlain, appVersion: '0.3.0' })
    plain.close()

    const r2 = await importBackup({ db: s2.db, meetingsDir: join(dataDir, 'm2'), zip: zipPlain })
    expect(r2).toMatchObject({ ok: true, added: 1, skipped: 0 })
    expect(s2.meeting(mOld.id)?.title).toBe('Sesión Yogurt previa')
    s2.close()
  })

  it('importLegacySessionsIntoStore es 100% idempotente y nunca pisa ni borra sesiones existentes', async () => {
    const dir = tempDir('escriba-p2-legacy-import-')
    const store = openStore(join(dir, 'yogurt.db'))
    const legacy = [
      {
        id: 'aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee',
        title: 'Sesión histórica de Escriba',
        startedAt: 1700000000000,
        endedAt: 1700003600000,
        language: 'es',
        summary: '## Resumen histórico\n- Todo intacto.',
        summaryEdited: true,
        hasAudio: false,
        segments: [
          { seq: 0, track: 'me' as const, startMs: 0, endMs: 2000, text: 'Hola, empezamos.', speaker: 'me', hidden: false },
          { seq: 1, track: 'them' as const, startMs: 2500, endMs: 5000, text: 'Sí, gracias.', speaker: 'Paciente', hidden: false },
        ],
      },
    ]
    const fakeBridge = {
      vaultExportLegacySessions: () => legacy,
      vaultExportLegacyAudioEnc: async () => false,
    }

    const first = await importLegacySessionsIntoStore(store, join(dir, 'meetings'), fakeBridge)
    expect(first).toEqual({ importedMeetings: 1, skippedMeetings: 0, importedAudio: 0 })
    expect(store.meeting(legacy[0].id)?.title).toBe('Sesión histórica de Escriba')
    expect(store.segments(legacy[0].id)).toHaveLength(2)
    expect(store.notes(legacy[0].id).enhanced).toContain('Todo intacto.')

    // Usuario edita el título localmente; una segunda corrida NO pisa ni duplica nada.
    store.updateMeeting(legacy[0].id, { title: 'Título editado por el usuario' })
    const second = await importLegacySessionsIntoStore(store, join(dir, 'meetings'), fakeBridge)
    expect(second).toEqual({ importedMeetings: 0, skippedMeetings: 1, importedAudio: 0 })
    expect(store.meeting(legacy[0].id)?.title).toBe('Título editado por el usuario')
    store.close()
  })

  it('cierra huecos de audio plano: importación them.wav en macOS, barrido tras crash y re-cifrado tras fallo de resume', async () => {
    const bridge = loadEscribaBridge()
    const dataDir = tempDir('escriba-p2-audio-gaps-')
    await bridge.vaultCreate(dataDir, 'Matías', 'clave-gaps-audio-2026')

    const meetingsRoot = join(dataDir, 'meetings')
    const uploadedId = '11111111-1111-4111-8111-111111111111'
    const crashedId = '22222222-2222-4222-8222-222222222222'
    const recordingId = '33333333-3333-4333-8333-333333333333'
    const uploadsTmp = join(meetingsRoot, '.uploads')

    for (const d of [join(meetingsRoot, uploadedId), join(meetingsRoot, crashedId), join(meetingsRoot, recordingId), uploadsTmp]) {
      mkdirSync(d, { recursive: true })
    }

    // 1) Audio importado siempre guarda `them.wav`, incluso en macOS donde exts=['m4a'].
    const uploadedWav = join(meetingsRoot, uploadedId, 'them.wav')
    writeFileSync(uploadedWav, Buffer.from('RIFF....WAVEfmt uploaded audio secret'))
    const nUp = await encryptMeetingAudio(join(meetingsRoot, uploadedId), ['m4a'])
    expect(nUp).toBe(1)
    expect(existsSync(uploadedWav)).toBe(false)
    expect(existsSync(`${uploadedWav}.enc`)).toBe(true)
    expect(encryptedTrackFile(join(meetingsRoot, uploadedId), 'them', ['m4a'])).toBe(`${uploadedWav}.enc`)

    // 2) Barrido tras crash: cifra sesiones terminadas, pero NO toca `.uploads` ni grabaciones activas.
    const crashedM4a = join(meetingsRoot, crashedId, 'me.m4a')
    const recordingM4a = join(meetingsRoot, recordingId, 'me.m4a')
    const stagingWav = join(uploadsTmp, 'audio.wav')
    writeFileSync(crashedM4a, Buffer.from('ftypM4A crashed audio secret'))
    writeFileSync(recordingM4a, Buffer.from('ftypM4A live recording'))
    writeFileSync(stagingWav, Buffer.from('RIFF staging'))

    const swept = await encryptFinishedMeetingsInDir(meetingsRoot, (id) => id !== recordingId, ['m4a'])
    expect(swept).toBe(1)
    expect(existsSync(crashedM4a)).toBe(false)
    expect(existsSync(`${crashedM4a}.enc`)).toBe(true)
    expect(existsSync(recordingM4a)).toBe(true)
    expect(existsSync(stagingWav)).toBe(true)

    // 3) Simulación de fallo en `meetings:resume`: descifra para append y en `finally` re-cifra sin dejar plano.
    await decryptMeetingAudioForAppend(join(meetingsRoot, crashedId), ['m4a'])
    expect(existsSync(crashedM4a)).toBe(true)
    expect(existsSync(`${crashedM4a}.enc`)).toBe(false)
    // Resume falla -> bloque `finally` vuelve a cifrar.
    await encryptMeetingAudio(join(meetingsRoot, crashedId), ['m4a'])
    expect(existsSync(crashedM4a)).toBe(false)
    expect(existsSync(`${crashedM4a}.enc`)).toBe(true)
  })

  it('rechaza con mensaje claro en español un backup ZIP cifrado con otra bóveda distinta', async () => {
    const bridge = loadEscribaBridge()
    const dirA = tempDir('escriba-vault-a-')
    const dirB = tempDir('escriba-vault-b-')

    await bridge.vaultCreate(dirA, 'Alicia', 'clave-boveda-alicia-2026')
    const storeA = openStore(join(dirA, 'yogurt.db'), (f) => openVaultDatabase(f))
    storeA.createMeeting({ title: 'Privada de Alicia', startedAt: 1000, endedAt: 2000, eventId: null, app: null, attendees: [], state: 'done' })
    const zipA = join(dirA, 'alicia.zip')
    await exportBackup({ db: storeA.db, meetingsDir: join(dirA, 'm'), out: zipA, appVersion: '0.1.0' })
    storeA.close()
    bridge.vaultLock()

    // Abrir una segunda bóveda con Master Key distinta e intentar abrir/importar el backup de Alicia.
    await bridge.vaultCreate(dirB, 'Bruno', 'clave-boveda-bruno-2026')
    const storeB = openStore(join(dirB, 'yogurt.db'), (f) => openVaultDatabase(f))
    // 1) openSibling sobre una DB cifrada con otra bóveda devuelve un mensaje claro en español.
    expect(() =>
      (storeB.db as unknown as { openSibling(p: string, o?: { readOnly?: boolean }): unknown }).openSibling(
        join(dirA, 'yogurt.db'),
        { readOnly: true },
      ),
    ).toThrow(/otra bóveda cifrada de Escriba/)
    // 2) importBackup rechaza de forma segura sin corromper ni agregar datos a la bóveda de Bruno.
    const res = await importBackup({ db: storeB.db, meetingsDir: join(dirB, 'm'), zip: zipA })
    expect(res).toEqual({ ok: false, error: 'failed' })
    expect(storeB.meetings({ limit: 10 })).toHaveLength(0)
    storeB.close()
  })
})
