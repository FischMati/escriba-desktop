import { existsSync } from 'node:fs'
import { createRequire } from 'node:module'
import { join } from 'node:path'

export type BridgeInfo = {
  version: string
  sandboxExpected: boolean
  sandboxUnavailable?: string | null
}

export type Qwen3LoadOpts = {
  workerPath?: string
  modelPath: string
  mmprojPath: string
  gpu?: boolean
}

export type Qwen3ReadyInfo = {
  model: string
  nCtx: number
  info: string
  sandboxed: boolean
  pid?: number | null
}

export type Qwen3TranscribeOpts = {
  pcm: Float32Array
  language?: string
  prompt?: string
  partial?: boolean
  maxTokens?: number
}

export type Qwen3TranscriptResult = {
  text: string
  elapsedMs: number
  audioMs: number
}

export type Qwen3Status = {
  loaded: boolean
  sandboxed?: boolean | null
  pid?: number | null
  model?: string | null
}

export type EscribaNativeBridge = {
  bridgeInfo(): BridgeInfo
  qwen3Hint(vocabulary: string, names: string[]): string | null
  qwen3AsrLoad(opts: Qwen3LoadOpts): Promise<Qwen3ReadyInfo>
  qwen3AsrTranscribe(opts: Qwen3TranscribeOpts): Promise<Qwen3TranscriptResult>
  qwen3AsrUnload(): Promise<boolean>
  qwen3AsrStatus(): Qwen3Status
}

const require = createRequire(import.meta.url)

function candidatePaths(file: string): string[] {
  return [
    process.resourcesPath && join(process.resourcesPath, 'bin', file),
    join(__dirname, '../../resources/bin', file),
    join(__dirname, '../../../resources/bin', file),
  ].filter((p): p is string => !!p)
}

export function bridgeAddonPath(): string {
  const candidates = candidatePaths('escriba-bridge.node')
  return candidates.find((p) => existsSync(p)) ?? candidates[0]
}

export function workerBinaryPath(): string {
  const file = process.platform === 'win32' ? 'escriba-llm-worker.exe' : 'escriba-llm-worker'
  const candidates = [
    process.env.ESCRIBA_WORKERS_DIR && join(process.env.ESCRIBA_WORKERS_DIR, file),
    ...candidatePaths(file),
    join(__dirname, '../../../rust/target/release', file),
    join(__dirname, '../../../../rust/target/release', file),
  ].filter((p): p is string => !!p)
  return candidates.find((p) => existsSync(p)) ?? candidates[0]
}

let cached: EscribaNativeBridge | undefined

export function loadEscribaBridge(): EscribaNativeBridge {
  if (cached) return cached
  const path = bridgeAddonPath()
  if (!existsSync(path)) {
    throw new Error(`No se encontró escriba-bridge.node en ${path}. Ejecutá \`pnpm native\`.`)
  }
  cached = require(path) as EscribaNativeBridge
  return cached
}
