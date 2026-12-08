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

export type SqlRunResult = {
  changes: number
  lastInsertRowid: number
}

export type NativeSqlCipherDb = {
  exec(sql: string): void
  runQuery(sql: string, params: unknown[]): SqlRunResult
  getQuery(sql: string, params: unknown[]): Record<string, unknown> | null | undefined
  allQuery(sql: string, params: unknown[]): Record<string, unknown>[]
  snapshotTo(destPath: string): void
  openSibling(siblingPath: string, readOnly?: boolean): NativeSqlCipherDb
  isEncrypted(): boolean
  close(): void
}

export type VaultStatusInfo = {
  exists: boolean
  unlocked: boolean
  hasLegacy: boolean
  legacyPath?: string | null
  displayName?: string | null
  identityFingerprint?: string | null
}

export type VaultProfile = {
  displayName: string
  createdAt: number
}

export type LegacySegmentExport = {
  seq: number
  track: 'me' | 'them'
  startMs: number
  endMs: number
  text: string
  speaker: string | null
  hidden: boolean
}

export type LegacyMeetingExport = {
  id: string
  title: string
  startedAt: number
  endedAt: number | null
  language: string
  summary: string | null
  summaryEdited: boolean
  hasAudio: boolean
  isMine?: boolean
  segments: LegacySegmentExport[]
}

export type AudioEncMeta = {
  plainSize: number
  ext: string
  chunkSize: number
}

export type LicenseStatusDto = {
  state: 'trial' | 'valid' | 'expired' | 'trial_expired'
  daysLeft: number | null
  name: string | null
  plan: string | null
  expiresAt: number | null
  notice: string | null
  allowsUse: boolean
}

export type ContactDto = {
  id: string
  displayName: string
  relayUrl: string
  status: 'pending' | 'active'
  verified: boolean
  pairedAt: number
  safetyNumber: string
}

export type InviteDto = {
  inviteId: string
  label: string | null
  createdAt: number
  expiresAt: number
}

export type SyncStatusDto = {
  online: boolean
  disabled: boolean
  pending: number
  error: string | null
  at: number
}

export type SyncTickResult = {
  status: SyncStatusDto
  events: Array<{ kind: string; [k: string]: unknown }>
}

export type DivisionSegmentDto = {
  seq: number
  startMs: number
  endMs: number
  speaker: string | null
  text: string
}

export type DivisionInfoDto = {
  meetingId: string
  mine: boolean
  participants: Array<{ id: string; name: string }>
  thresholdMs: number
  dismissed: number[]
  resumes: Record<number, number>
  pendingSplitRequest?: { seq: number; status: 'queued' | 'recording' | 'unavailable'; author: string | null } | null
  segments: DivisionSegmentDto[]
}

export type SplitResultDto = {
  childId: string
  childTitle: string
  childStartedAt: number
  parentSegments: DivisionSegmentDto[]
  childSegments: DivisionSegmentDto[]
}

export type EscribaNativeBridge = {
  SqlCipherDb: new (path: string, keyHex?: string | null, readOnly?: boolean) => NativeSqlCipherDb
  bridgeInfo(): BridgeInfo
  qwen3Hint(vocabulary: string, names: string[]): string | null
  qwen3AsrLoad(opts: Qwen3LoadOpts): Promise<Qwen3ReadyInfo>
  qwen3AsrTranscribe(opts: Qwen3TranscribeOpts): Promise<Qwen3TranscriptResult>
  qwen3AsrUnload(): Promise<boolean>
  qwen3AsrStatus(): Qwen3Status
  vaultStatus(dataDir: string, legacyDir?: string | null): VaultStatusInfo
  vaultCreate(dataDir: string, displayName: string, passphrase: string): Promise<{ recoveryCode: string; profile: VaultProfile }>
  vaultUnlock(dataDir: string, passphrase: string, legacyDir?: string | null): Promise<{ profile: VaultProfile; adoptedLegacy: boolean }>
  vaultRecover(dataDir: string, recoveryCode: string, newPassphrase: string, legacyDir?: string | null): Promise<VaultProfile>
  vaultChangePassphrase(currentPassphrase: string, newPassphrase: string): Promise<void>
  vaultLock(): boolean
  openVaultStoreDb(dbPath: string, readOnly?: boolean): NativeSqlCipherDb
  vaultExportLegacySessions(): LegacyMeetingExport[]
  vaultExportLegacyAudioEnc(meetingId: string, destEncPath: string): Promise<boolean>
  encryptAudioFile(plainPath: string, encPath: string, ext: string, removePlain?: boolean): Promise<number>
  audioEncMeta(encPath: string): AudioEncMeta
  decryptAudioRange(encPath: string, start: number, end: number): Buffer
  decryptAudioToFile(encPath: string, destPath: string): Promise<AudioEncMeta>
  licenseStatus(dataDir: string, pubkeyHex?: string | null): LicenseStatusDto
  licenseActivate(dataDir: string, key: string, pubkeyHex?: string | null): LicenseStatusDto
  licenseRemove(dataDir: string, pubkeyHex?: string | null): LicenseStatusDto
  syncGetSettings(): { syncEnabled: boolean; relayUrl: string }
  syncSaveSettings(syncEnabled?: boolean | null, relayUrl?: string | null): { syncEnabled: boolean; relayUrl: string }
  contactsList(): ContactDto[]
  invitesList(): InviteDto[]
  inviteCreate(label?: string | null): Promise<{ inviteId: string; code: string }>
  inviteCode(inviteId: string): string
  inviteCancel(inviteId: string): Promise<boolean>
  inviteJoin(code: string): Promise<ContactDto>
  contactVerify(id: string, verified: boolean): ContactDto
  contactDelete(id: string): boolean
  syncMirrorAndShare(
    meetingId: string,
    title: string,
    language: string,
    startedAt: number,
    endedAt: number | null,
    segmentsJson: string,
    shareWithIds: string[],
    summary?: string | null,
    summaryEdited?: boolean | null,
  ): number
  syncUpdateSharedMeeting(
    meetingId: string,
    title: string,
    segmentsJson: string,
    summary?: string | null,
    summaryEdited?: boolean | null,
  ): boolean
  divisionInfo(meetingId: string): DivisionInfoDto | null
  divisionSplit(meetingId: string, seq: number): SplitResultDto
  divisionRequestSplit(meetingId: string, seq: number): boolean
  divisionDismissSplit(meetingId: string, seq: number): boolean
  syncTick(): Promise<SyncTickResult>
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
