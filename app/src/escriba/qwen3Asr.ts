import type { Chunk } from '../main/asr/chunker'
import { isPromptEcho, isSilenceGuess, isSubtitleCredit, withoutPromptLabel } from '../main/asr/hallucination'
import { isGarbled, type Line } from '../main/asr/transcribe'
import { loadEscribaBridge, workerBinaryPath, type EscribaNativeBridge, type Qwen3Status } from './bridge'
import type { Qwen3Paths } from './qwen3Setup'

const MIN_AUDIO_SAMPLES = 16 * 80 // 80 ms a 16 kHz, igual que Escriba crates/core / ai.rs

/** Nombre de idioma esperado por `store.meeting.language` y `enhancePrompt`. */
const WHISPER_LANGUAGE_NAME: Record<string, string> = {
  es: 'spanish',
  en: 'english',
  pt: 'portuguese',
  fr: 'french',
  de: 'german',
  it: 'italian',
}

/**
 * Construye el prompt de vocabulario/nombres igual que `escriba_core::prompts::qwen3_hint`
 * (delegando al puente Rust cuando está disponible, con fallback puro JS para tests unitarios).
 */
export function buildQwen3Prompt(
  vocabulary: readonly string[],
  names: readonly string[],
  bridge?: Pick<EscribaNativeBridge, 'qwen3Hint'>,
): string | undefined {
  const vocabCsv = vocabulary.join(', ')
  if (bridge) {
    return bridge.qwen3Hint(vocabCsv, [...names]) ?? undefined
  }
  const terms: string[] = []
  let len = 0
  const push = (raw: string) => {
    const value = raw.trim().replace(/\.+$/, '').trim()
    if (!value) return
    const clipped = value.slice(0, 50)
    const addLen = clipped.length + (terms.length ? 2 : 0)
    if (len + addLen <= 500 && !terms.some((t) => t.toLowerCase() === clipped.toLowerCase())) {
      len += addLen
      terms.push(clipped)
    }
  }
  for (const w of vocabCsv.split(/[,;\n]/).slice(0, 100)) push(w)
  for (const n of names.slice(0, 12)) push(n)
  return terms.length ? terms.join(', ') : undefined
}

/** Mapea el ajuste `spoken` de Yogurt al parámetro `language` de `escriba-llm-worker` (default `'es'`). */
export function qwen3LanguageParam(spoken: string | undefined): string {
  if (!spoken) return 'es'
  if (spoken === 'multi' || spoken === 'auto') return 'auto'
  return spoken
}

/** Limpia salidas espurias (etiqueta de prompt, eco del prompt, créditos de subtítulos o repetición). */
export function cleanQwen3Text(raw: string, prompt: string | undefined, audioMs: number, clearMs?: number): string {
  let text = raw.trim()
  if (!text) return ''
  if (prompt) {
    text = withoutPromptLabel(text, prompt).trim()
    if (!text || isPromptEcho(text, prompt)) return ''
  }
  if (isSubtitleCredit(text) || isGarbled(text)) return ''
  if ((audioMs < 1500 || (clearMs !== undefined && clearMs < 300)) && isSilenceGuess(text)) return ''
  return text
}

export type Qwen3Bridge = Pick<
  EscribaNativeBridge,
  'bridgeInfo' | 'qwen3Hint' | 'qwen3AsrLoad' | 'qwen3AsrTranscribe' | 'qwen3AsrUnload' | 'qwen3AsrStatus'
>

export type Qwen3AsrOptions = {
  /** Rutas verificadas de `Qwen3-ASR-1.7B.Q8_0.gguf` y su `mmproj`. */
  paths: () => Qwen3Paths | undefined
  /** Libera memoria del LLM de notas en equipos de <32 GB antes de cargar Qwen3-ASR. */
  beforeLoad?: () => Promise<void> | undefined
  /** Vocabulario (jerga de Ajustes) y nombres conocidos de la reunión activa. */
  context: () => { vocabulary: string[]; names: string[] }
  /** Idioma hablado (`'es'`, `'en'`, `'multi'`, etc.). Por defecto `'es'`. */
  language: () => string | undefined
  /** Usar aceleración GPU (Metal en Mac, Vulkan en Windows). Por defecto `true`. */
  gpu?: () => boolean
  /** Inyección para tests unitarios (si se omite, carga `escriba-bridge.node`). */
  bridge?: Qwen3Bridge
  /** Ruta explícita a `escriba-llm-worker` (opcional; por defecto `resources/bin/`). */
  workerPath?: () => string
}

export type Qwen3AsrController = {
  /** Callback `transcriber` compatible 1:1 con `hookTranscription` de Yogurt. */
  transcriber: (
    chunk: Chunk,
    heard?: (language: string, chars: number, locked?: boolean) => void,
    o?: { partial?: boolean },
  ) => Promise<Line[]>
  /** Cierra el sidecar `escriba-llm-worker` para liberar ~2,5 GB antes del resumen en PCs de 16 GB. */
  unload: () => Promise<boolean>
  /** Descarga el sidecar solo si no hay sesiones activas ni transcripciones en curso. */
  unloadIfIdle: (busy: () => boolean) => Promise<boolean>
  /** Estado actual del worker aislado. */
  status: () => Qwen3Status
}

export function createQwen3Asr(opts: Qwen3AsrOptions): Qwen3AsrController {
  let native: Qwen3Bridge | undefined = opts.bridge
  const getBridge = (): Qwen3Bridge => {
    if (!native) native = loadEscribaBridge()
    return native
  }

  let loading: Promise<void> | undefined
  let loadedKey: string | undefined
  let inFlight = 0

  const ensureLoaded = async (): Promise<Qwen3Bridge> => {
    const paths = opts.paths()
    if (!paths) {
      throw new Error('Qwen3-ASR todavía no terminó de descargarse.')
    }
    const bridge = getBridge()
    const gpu = opts.gpu ? opts.gpu() : true
    const key = `${paths.model}|${paths.mmproj}|${gpu ? '1' : '0'}`
    if (loadedKey === key && bridge.qwen3AsrStatus().loaded) {
      return bridge
    }
    if (!loading) {
      loading = (async () => {
        await opts.beforeLoad?.()
        const workerPath = opts.workerPath ? opts.workerPath() : workerBinaryPath()
        const ready = await bridge.qwen3AsrLoad({
          workerPath,
          modelPath: paths.model,
          mmprojPath: paths.mmproj,
          gpu,
        })
        loadedKey = key
        console.info(
          'ESCRIBA ASR',
          `Qwen3-ASR cargado (${ready.model}, ${ready.info}, sandbox=${ready.sandboxed}, pid=${ready.pid ?? '?'})`,
        )
      })().finally(() => {
        loading = undefined
      })
    }
    await loading
    return bridge
  }

  const transcriber: Qwen3AsrController['transcriber'] = async (chunk, heard, o) => {
    if (chunk.samples.length < MIN_AUDIO_SAMPLES) return []
    const bridge = await ensureLoaded()
    const ctx = opts.context()
    const prompt = buildQwen3Prompt(ctx.vocabulary, ctx.names, bridge)
    const langParam = qwen3LanguageParam(opts.language())
    const partial = !!o?.partial

    inFlight++
    try {
      const res = await bridge.qwen3AsrTranscribe({
        pcm: chunk.samples,
        language: langParam,
        prompt,
        partial,
        maxTokens: partial ? 192 : 384,
      })
      const text = cleanQwen3Text(res.text, prompt, res.audioMs, chunk.clearMs)
      if (!text) return []

      const knownLang = WHISPER_LANGUAGE_NAME[langParam]
      if (knownLang && !partial) {
        heard?.(knownLang, text.length, true)
      }

      const endMs = chunk.startMs + Math.round(chunk.samples.length / 16)
      return [{ track: chunk.track, startMs: chunk.startMs, endMs, text }]
    } catch (err) {
      loadedKey = undefined
      throw err
    } finally {
      inFlight--
    }
  }

  const unload = async (): Promise<boolean> => {
    loading = undefined
    loadedKey = undefined
    if (!native) return false
    const unloaded = await native.qwen3AsrUnload()
    if (unloaded) {
      console.info('ESCRIBA ASR', 'escriba-llm-worker descargado (memoria liberada)')
    }
    return unloaded
  }

  const unloadIfIdle = async (busy: () => boolean): Promise<boolean> => {
    if (inFlight > 0 || busy()) return false
    return unload()
  }

  const status = (): Qwen3Status => {
    if (!native) return { loaded: false, sandboxed: null, pid: null, model: null }
    return native.qwen3AsrStatus()
  }

  return { transcriber, unload, unloadIfIdle, status }
}
