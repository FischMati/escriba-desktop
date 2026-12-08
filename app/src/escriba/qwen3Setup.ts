import type { Catalog, CatalogAsr } from '@yogurt/picker'
import { copyFileSync, existsSync, linkSync, mkdirSync, statSync } from 'node:fs'
import { homedir } from 'node:os'
import { join } from 'node:path'
import { ensureFile, fileNameFor, isVerified, type DownloadDeps } from '../main/downloader'
import { friendly, SetupController, type Installed, type SetupDeps } from '../main/setup'
import type { SetupState } from '../shared/types'

function legacyModelsDir(): string | undefined {
  if (process.env.ESCRIBA_LEGACY_DIR) return join(process.env.ESCRIBA_LEGACY_DIR, 'models')
  if (process.platform === 'darwin') return join(homedir(), 'Library', 'Application Support', 'com.fischmati.escriba', 'models')
  if (process.platform === 'win32' && process.env.APPDATA) return join(process.env.APPDATA, 'com.fischmati.escriba', 'models')
  return undefined
}

/**
 * Reutiliza sin volver a descargar los archivos Qwen3-ASR 1.7B (~2.5 GB) ya presentes en una
 * instalación previa de Escriba (`com.fischmati.escriba/models`), enlazando o copiando hacia
 * `<modelsDir>/asr/` antes de que `ensureFile` verifique su SHA-256.
 */
function reuseLegacyQwen3Models(asrDir: string): void {
  const srcDir = legacyModelsDir()
  if (!srcDir || !existsSync(srcDir)) return
  for (const item of [QWEN3_ASR_MODEL, QWEN3_MMPROJ_MODEL]) {
    const file = fileNameFor(item.url)
    const dst = join(asrDir, file)
    if (existsSync(dst)) continue
    const src = join(srcDir, file)
    if (!existsSync(src)) continue
    try {
      const st = statSync(src)
      if (!st.isFile() || st.size !== item.bytes) continue
      mkdirSync(asrDir, { recursive: true })
      try {
        linkSync(src, dst)
      } catch {
        copyFileSync(src, dst)
      }
      console.info('ESCRIBA MODELS', `reutilizado ${file} desde instalación previa`)
    } catch {
      /* fallback a descarga normal */
    }
  }
}

/** Especificación exacta de Qwen3-ASR 1.7B Q8_0 + mmproj de Escriba (models/manifest.json). */
export const QWEN3_ASR_MODEL: CatalogAsr = {
  id: 'qwen3-asr-1.7b',
  name: 'Qwen3-ASR 1.7B (Q8_0)',
  license: 'Apache-2.0',
  url: 'https://huggingface.co/mradermacher/Qwen3-ASR-1.7B-GGUF/resolve/main/Qwen3-ASR-1.7B.Q8_0.gguf',
  sha256: '49eefdfad5b5b272220d150ca0cd2ca1734fe2e3651c412ea686e35299f4d7d7',
  sizeGB: 2.17,
  bytes: 2165035488,
  minMemGB: 8,
}

/**
 * Codificador de audio mmproj de Qwen3-ASR.
 * Se marca `lastResort: true` para que `pickAsr` siempre elija `QWEN3_ASR_MODEL` como modelo principal
 * y `models.ts` / `SetupController.smallerAsr` reconozcan y protejan este archivo como en uso.
 */
export const QWEN3_MMPROJ_MODEL: CatalogAsr = {
  id: 'qwen3-asr-1.7b-mmproj',
  name: 'Qwen3-ASR 1.7B (mmproj Q8_0)',
  license: 'Apache-2.0',
  url: 'https://huggingface.co/mradermacher/Qwen3-ASR-1.7B-GGUF/resolve/main/Qwen3-ASR-1.7B.mmproj-Q8_0.gguf',
  sha256: '780b5b48dfbc23c219cc9d3da9fdaccc7da567fa661b3724d19bda50fbcfc8c3',
  sizeGB: 0.36,
  bytes: 355709472,
  minMemGB: 8,
  lastResort: true,
}

const MMPROJ_SHARE = QWEN3_MMPROJ_MODEL.bytes / (QWEN3_ASR_MODEL.bytes + QWEN3_MMPROJ_MODEL.bytes)

/** Transforma el catálogo de Yogurt para usar solo Qwen3-ASR (sin Whisper, sin Parakeet, sin diarización `voices`). */
export function escribaCatalog(base: Catalog): Catalog {
  return {
    ...base,
    asr: [QWEN3_ASR_MODEL, QWEN3_MMPROJ_MODEL],
    parakeet: undefined,
    voices: undefined,
  }
}

export type Qwen3Paths = { model: string; mmproj: string }

export type EscribaSetup = {
  readonly state: SetupState
  onState(cb: (s: SetupState) => void): () => void
  start(): Promise<void>
  retry(): Promise<void>
  installed(): Installed | undefined
  qwen3Paths(): Qwen3Paths | undefined
  modelActivity(): ReturnType<SetupController['modelActivity']>
  notesPath(): string | undefined
  notesModelLoaded(path: string): void
  downloadUpgrade(): void
  skipUpgrade(): Promise<void>
  removeUpgrade(retire: (remove: () => void) => Promise<void>): Promise<void>
  onNotesModel(cb: () => void): () => void
  onEmbedModel(cb: () => void): () => void
  onWhisper(cb: () => void): () => void
  wantWhisper(): void
  idle(): Promise<void>
}

export type EscribaSetupDeps = Omit<SetupDeps, 'speed' | 'parakeet'>

/**
 * Envuelve `SetupController` de Yogurt garantizando:
 * - Cero descarga/ejecución de Whisper, Parakeet ni `speedCheck` en Windows/Linux.
 * - Descarga verificada por SHA-256 de ambos archivos de Qwen3-ASR (`Q8_0` + `mmproj`) en `<modelsDir>/asr/`.
 * - Progreso unificado y compatibilidad total con la gestión de modelos LLM/embeddings de Yogurt.
 */
export function createEscribaSetup(deps: EscribaSetupDeps): EscribaSetup {
  const asrDir = join(deps.modelsDir, 'asr')
  const mmprojFile = fileNameFor(QWEN3_MMPROJ_MODEL.url)
  const mmprojSha = deps.sha256Override ?? QWEN3_MMPROJ_MODEL.sha256
  const mmprojFull = join(asrDir, mmprojFile)

  const inner = new SetupController({
    ...deps,
    getCatalog: async () => escribaCatalog(await deps.getCatalog()),
    speed: undefined,
    parakeet: undefined,
  })

  let phaseOverride: SetupState | undefined
  let mmprojPath: string | undefined
  let mmprojDownloadFraction: number | undefined
  let busy = false
  let mmprojNeededWeight = false
  const listeners = new Set<(s: SetupState) => void>()

  const currentState = (): SetupState => {
    if (phaseOverride) return phaseOverride
    const s = inner.state
    if (mmprojNeededWeight && s.phase === 'downloading') {
      return { ...s, fraction: Math.min(1, MMPROJ_SHARE + s.fraction * (1 - MMPROJ_SHARE)) }
    }
    return s
  }

  const emit = () => {
    const st = currentState()
    for (const l of listeners) l(st)
  }

  inner.onState(() => {
    if (!phaseOverride) emit()
  })

  const ensureMmproj = async (download: DownloadDeps): Promise<string> => {
    if (isVerified(asrDir, mmprojFile, mmprojSha)) {
      mmprojNeededWeight = false
      mmprojPath = mmprojFull
      return mmprojFull
    }
    mmprojNeededWeight = true
    mmprojDownloadFraction = 0
    phaseOverride = { phase: 'downloading', fraction: 0 }
    emit()
    let lastPct = -1
    try {
      const path = await ensureFile(
        {
          url: QWEN3_MMPROJ_MODEL.url,
          sha256: mmprojSha,
          sizeGB: QWEN3_MMPROJ_MODEL.sizeGB,
          dir: asrDir,
          fileName: mmprojFile,
          onProgress: (p) => {
            mmprojDownloadFraction = p.fraction
            const mapped = Math.min(MMPROJ_SHARE, p.fraction * MMPROJ_SHARE)
            const pct = Math.floor(mapped * 100)
            if (pct !== lastPct) {
              lastPct = pct
              phaseOverride = { phase: 'downloading', fraction: mapped }
              emit()
            }
          },
        },
        download,
      )
      mmprojPath = path
      return path
    } finally {
      mmprojDownloadFraction = undefined
    }
  }

  const start = async (): Promise<void> => {
    if (busy) return
    busy = true
    try {
      phaseOverride = { phase: 'checking', fraction: 0 }
      emit()
      if (!deps.sha256Override) reuseLegacyQwen3Models(asrDir)
      await ensureMmproj(deps.download)
      phaseOverride = undefined
      await inner.start()
    } catch (err) {
      console.error('escriba setup (mmproj) failed', err)
      phaseOverride = { phase: 'error', fraction: 0, message: friendly(err) }
      emit()
    } finally {
      busy = false
    }
  }

  const retry = async (): Promise<void> => {
    if (phaseOverride?.phase === 'error') {
      phaseOverride = undefined
      return start()
    }
    return inner.retry()
  }

  return {
    get state() {
      return currentState()
    },
    onState(cb) {
      listeners.add(cb)
      return () => { listeners.delete(cb) }
    },
    start,
    retry,
    installed: () => inner.installed(),
    qwen3Paths: () => {
      const model = inner.installed()?.asr
      if (!model || !mmprojPath) return undefined
      return { model, mmproj: mmprojPath }
    },
    modelActivity: () => {
      const base = inner.modelActivity()
      const downloads = new Map(base.downloads)
      if (mmprojDownloadFraction !== undefined) downloads.set(mmprojFull, mmprojDownloadFraction)
      return { downloads, busy: base.busy || busy }
    },
    notesPath: () => inner.notesPath(),
    notesModelLoaded: (path) => inner.notesModelLoaded(path),
    downloadUpgrade: () => inner.downloadUpgrade(),
    skipUpgrade: () => inner.skipUpgrade(),
    removeUpgrade: (retire) => inner.removeUpgrade(retire),
    onNotesModel: (cb) => inner.onNotesModel(cb),
    onEmbedModel: (cb) => inner.onEmbedModel(cb),
    onWhisper: (cb) => inner.onWhisper(cb),
    wantWhisper: () => {},
    idle: () => inner.idle(),
  }
}
