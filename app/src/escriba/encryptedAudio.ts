import { existsSync, mkdtempSync, readdirSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { basename, join } from 'node:path'
import { AUDIO_SCHEME, createAudioHandler, parseRange, playbackFile, trackFile, type AudioExt } from '../main/audio'
import { CLEAN_MIC } from '../main/asr/cleanMic'
import { loadEscribaBridge, type EscribaNativeBridge } from './bridge'

const TYPES: Record<string, string> = {
  m4a: 'audio/mp4',
  ogg: 'audio/ogg',
  wav: 'audio/wav',
}

const TRACKS = ['me', 'them'] as const
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/
const STREAM_SLICE_BYTES = 256 * 1024

export const ENCRYPTED_SUFFIX = '.enc'
const notFound = () => new Response(null, { status: 404 })

export function isEncryptedAudioPath(path: string | null | undefined): path is string {
  return !!path && path.endsWith(ENCRYPTED_SUFFIX)
}

/** Incluye siempre `wav` (p. ej. audios importados `them.wav` o migrados de bóveda legacy) junto a las extensiones nativas. */
function allAudioExts(exts: readonly AudioExt[]): AudioExt[] {
  return exts.includes('wav') ? [...exts] : [...exts, 'wav']
}

/** Busca primero `<track>.<ext>.enc` cifrado; cae a `<track>.<ext>` en plano (p. ej. fake mode o antes de cifrar). */
export function encryptedTrackFile(dir: string, track: string, exts: readonly AudioExt[]): string | null {
  const full = allAudioExts(exts)
  for (const ext of full) {
    const enc = join(dir, `${track}.${ext}${ENCRYPTED_SUFFIX}`)
    if (existsSync(enc)) return enc
  }
  return trackFile(dir, track, full)
}

/** Pista para reproducción: prioriza `me-clean.wav.enc` (mic sin eco), luego `me-clean.wav`, luego pista principal cifrada. */
export function encryptedPlaybackFile(dir: string, track: string, exts: readonly AudioExt[]): string | null {
  if (track === 'me') {
    const cleanEnc = join(dir, `${CLEAN_MIC}${ENCRYPTED_SUFFIX}`)
    if (existsSync(cleanEnc)) return cleanEnc
    const cleanPlain = join(dir, CLEAN_MIC)
    if (existsSync(cleanPlain)) return cleanPlain
  }
  return encryptedTrackFile(dir, track, exts)
}

/**
 * Cifra en reposo todas las pistas planas de una reunión (`me.*`, `them.*`, `me-clean.wav`, incluyendo `.wav` importados)
 * a archivos `.enc` por bloques AEAD de 64 KB y elimina los archivos planos.
 */
export async function encryptMeetingAudio(
  dir: string,
  exts: readonly AudioExt[],
  bridge: Pick<EscribaNativeBridge, 'encryptAudioFile'> = loadEscribaBridge(),
): Promise<number> {
  if (!existsSync(dir)) return 0
  let count = 0
  const full = allAudioExts(exts)
  const candidates: Array<{ plain: string; ext: string }> = []
  for (const track of TRACKS) {
    for (const ext of full) {
      const plain = join(dir, `${track}.${ext}`)
      if (existsSync(plain)) candidates.push({ plain, ext })
    }
  }
  const cleanPlain = join(dir, CLEAN_MIC)
  if (existsSync(cleanPlain)) candidates.push({ plain: cleanPlain, ext: 'wav' })

  for (const item of candidates) {
    const enc = `${item.plain}${ENCRYPTED_SUFFIX}`
    await bridge.encryptAudioFile(item.plain, enc, item.ext, true)
    count++
  }
  return count
}

/**
 * Barrido defensivo al arranque (tras `rejoinInterrupted`): cifra cualquier pista de audio plana
 * remanente en reuniones ya finalizadas/interrumpidas (p. ej. tras un crash previo).
 */
export async function encryptFinishedMeetingsInDir(
  meetingsDir: string,
  canEncrypt: (meetingId: string) => boolean,
  exts: readonly AudioExt[],
  bridge: Pick<EscribaNativeBridge, 'encryptAudioFile'> = loadEscribaBridge(),
): Promise<number> {
  if (!existsSync(meetingsDir)) return 0
  let total = 0
  for (const entry of readdirSync(meetingsDir, { withFileTypes: true })) {
    if (!entry.isDirectory() || entry.name.startsWith('.')) continue
    if (!canEncrypt(entry.name)) continue
    total += await encryptMeetingAudio(join(meetingsDir, entry.name), exts, bridge)
  }
  return total
}

/**
 * Descifra temporalmente una pista `.enc` a un archivo efímero 0600 (para re-transcripción o resume)
 * y garantiza su borrado en `finally`.
 */
export async function withDecryptedAudioFile<T>(
  file: string,
  fn: (plainPath: string) => Promise<T>,
  bridge: Pick<EscribaNativeBridge, 'decryptAudioToFile'> = loadEscribaBridge(),
): Promise<T> {
  if (!isEncryptedAudioPath(file)) return fn(file)
  const dir = mkdtempSync(join(tmpdir(), 'escriba-audio-dec-'))
  try {
    const base = basename(file, ENCRYPTED_SUFFIX)
    const dest = join(dir, base)
    await bridge.decryptAudioToFile(file, dest)
    return await fn(dest)
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
}

/**
 * Envuelve un lector AsyncIterable<Float32Array> para pistas `.enc`: descifra a un archivo 0600
 * efímero al iniciar la iteración y lo elimina automáticamente al terminar o abortar.
 */
export function decryptedTrackIterable(
  file: string,
  openPlain: (plainPath: string) => AsyncIterable<Float32Array>,
  bridge: Pick<EscribaNativeBridge, 'decryptAudioToFile'> = loadEscribaBridge(),
): AsyncIterable<Float32Array> {
  if (!isEncryptedAudioPath(file)) return openPlain(file)
  return {
    async *[Symbol.asyncIterator]() {
      const dir = mkdtempSync(join(tmpdir(), 'escriba-audio-stream-'))
      try {
        const dest = join(dir, basename(file, ENCRYPTED_SUFFIX))
        await bridge.decryptAudioToFile(file, dest)
        for await (const chunk of openPlain(dest)) {
          yield chunk
        }
      } finally {
        rmSync(dir, { recursive: true, force: true })
      }
    },
  }
}

/**
 * Previo a `prepareAppend` (reanudar una grabación): restaura temporalmente los `.enc` a sus
 * nombres planos originales para que el grabador pueda concatenar, y borra los `.enc` viejos
 * (se vuelven a cifrar al cerrar la toma).
 */
export async function decryptMeetingAudioForAppend(
  dir: string,
  exts: readonly AudioExt[],
  bridge: Pick<EscribaNativeBridge, 'decryptAudioToFile'> = loadEscribaBridge(),
): Promise<void> {
  if (!existsSync(dir)) return
  const full = allAudioExts(exts)
  for (const track of TRACKS) {
    for (const ext of full) {
      const plain = join(dir, `${track}.${ext}`)
      const enc = `${plain}${ENCRYPTED_SUFFIX}`
      if (existsSync(enc) && !existsSync(plain)) {
        await bridge.decryptAudioToFile(enc, plain)
        rmSync(enc, { force: true })
      }
    }
  }
  const cleanEnc = join(dir, `${CLEAN_MIC}${ENCRYPTED_SUFFIX}`)
  if (existsSync(cleanEnc)) rmSync(cleanEnc, { force: true })
}

/**
 * Handler del protocolo `yogurt-audio://<meetingId>/<track>` con descifrado en streaming al vuelo
 * para archivos `.enc` (seek O(1) sobre bloques de 64 KB, `206 Partial Content`, RAM acotada).
 * Si la pista está en plano (p. ej. fake mode en E2E), delega al handler original de Yogurt.
 */
export function createEncryptedAudioHandler(
  p: {
    dirOf: (id: string) => string
    known: (id: string) => boolean
    ready: (id: string) => Promise<void>
    exts: readonly AudioExt[]
    bridge?: Pick<EscribaNativeBridge, 'audioEncMeta' | 'decryptAudioRange'>
  },
) {
  const plainFallback = createAudioHandler(p)
  return async (req: Request): Promise<Response> => {
    let url: URL
    try { url = new URL(req.url) } catch { return notFound() }
    const id = url.hostname, track = url.pathname.slice(1)
    if (url.protocol !== `${AUDIO_SCHEME}:` || !UUID.test(id) || !(TRACKS as readonly string[]).includes(track) || !p.known(id)) {
      return notFound()
    }
    await p.ready(id)
    const file = encryptedPlaybackFile(p.dirOf(id), track, p.exts)
    if (!file) return notFound()
    if (!isEncryptedAudioPath(file)) {
      // Mantiene comportamiento 100% original para fake mode / archivos en claro.
      return plainFallback(req)
    }

    const bridge = p.bridge ?? loadEscribaBridge()
    let meta: { plainSize: number; ext: string }
    try {
      meta = bridge.audioEncMeta(file)
    } catch {
      return notFound()
    }
    const size = meta.plainSize
    const type = TYPES[meta.ext] ?? 'application/octet-stream'
    const range = parseRange(req.headers.get('range'), size)
    if (range === 'bad') {
      return new Response(null, { status: 416, headers: { 'Content-Range': `bytes */${size}` } })
    }
    const { start, end } = range ?? { start: 0, end: size - 1 }
    let cursor = start
    const body = size
      ? new ReadableStream<Uint8Array>({
          pull(controller) {
            if (cursor > end) {
              controller.close()
              return
            }
            const sliceEnd = Math.min(end, cursor + STREAM_SLICE_BYTES - 1)
            try {
              const buf = bridge.decryptAudioRange(file, cursor, sliceEnd)
              cursor = sliceEnd + 1
              controller.enqueue(new Uint8Array(buf.buffer, buf.byteOffset, buf.byteLength))
            } catch (err) {
              controller.error(err)
            }
          },
        })
      : null

    const headers: Record<string, string> = {
      'Content-Type': type,
      'Accept-Ranges': 'bytes',
      'Content-Length': String(size ? end - start + 1 : 0),
    }
    if (range) headers['Content-Range'] = `bytes ${start}-${end}/${size}`
    return new Response(body, { status: range ? 206 : 200, headers })
  }
}

export { playbackFile }
