import { ipcRenderer } from 'electron'

export type EscribaVaultStatus = {
  exists: boolean
  unlocked: boolean
  hasLegacy: boolean
  legacyPath?: string | null
  displayName?: string | null
  identityFingerprint?: string | null
  gateBypassed: boolean
  ready: boolean
}

export type EscribaProfile = {
  displayName: string
  createdAt: number
}

export type EscribaContact = {
  id: string
  displayName: string
  relayUrl: string
  status: 'pending' | 'active'
  verified: boolean
  pairedAt: number
  safetyNumber: string
}

export type EscribaInvite = {
  inviteId: string
  label: string | null
  createdAt: number
  expiresAt: number
}

export type EscribaSyncStatus = {
  online: boolean
  disabled: boolean
  pending: number
  error: string | null
  at: number
}

export type EscribaLicenseStatus = {
  state: 'trial' | 'valid' | 'expired' | 'trial_expired'
  daysLeft: number | null
  name: string | null
  plan: string | null
  expiresAt: number | null
  notice: string | null
  allowsUse: boolean
}

export type EscribaTemplate = {
  id: string
  label: string
  description: string
}

export type EscribaDivisionSegment = {
  seq: number
  startMs: number
  endMs: number
  speaker: string | null
  text: string
}

export type EscribaDivisionInfo = {
  meetingId: string
  mine: boolean
  participants: Array<{ id: string; name: string }>
  thresholdMs: number
  dismissed: number[]
  resumes: Record<number, number>
  pendingSplitRequest?: { seq: number; status: 'queued' | 'recording' | 'unavailable'; author: string | null } | null
  segments: EscribaDivisionSegment[]
}

export type EscribaApi = {
  vault: {
    status: () => Promise<EscribaVaultStatus>
    create: (displayName: string, passphrase: string) => Promise<{ recoveryCode: string; profile: EscribaProfile }>
    unlock: (passphrase: string) => Promise<{ profile: EscribaProfile; adoptedLegacy: boolean }>
    recover: (recoveryCode: string, newPassphrase: string) => Promise<EscribaProfile>
    changePassphrase: (currentPassphrase: string, newPassphrase: string) => Promise<boolean>
    lock: () => Promise<boolean>
    touch: () => Promise<void>
    onReady: (cb: (status: EscribaVaultStatus) => void) => () => void
    onLocked: (cb: (status: EscribaVaultStatus) => void) => () => void
  }
  sync: {
    status: () => Promise<EscribaSyncStatus>
    now: () => Promise<EscribaSyncStatus>
    settings: () => Promise<{ syncEnabled: boolean; relayUrl: string }>
    setSettings: (opts: { syncEnabled?: boolean; relayUrl?: string }) => Promise<{ syncEnabled: boolean; relayUrl: string }>
    onStatus: (cb: (status: EscribaSyncStatus) => void) => () => void
    onChanged: (cb: (events: unknown[]) => void) => () => void
  }
  contacts: {
    list: () => Promise<EscribaContact[]>
    invitesList: () => Promise<EscribaInvite[]>
    inviteCreate: (label?: string | null) => Promise<{ inviteId: string; code: string }>
    inviteCode: (inviteId: string) => Promise<string>
    inviteCancel: (inviteId: string) => Promise<boolean>
    inviteJoin: (code: string) => Promise<EscribaContact>
    verify: (id: string, verified: boolean) => Promise<boolean>
    delete: (id: string) => Promise<boolean>
    shareMeeting: (meetingId: string, contactIds: string[]) => Promise<boolean>
  }
  division: {
    info: (meetingId: string) => Promise<EscribaDivisionInfo | null>
    split: (meetingId: string, seq: number, stopRecording?: boolean) => Promise<string>
    requestSplit: (meetingId: string, seq: number) => Promise<boolean>
    dismissSplit: (meetingId: string, seq: number) => Promise<boolean>
  }
  license: {
    status: () => Promise<EscribaLicenseStatus>
    activate: (key: string) => Promise<EscribaLicenseStatus>
    remove: () => Promise<EscribaLicenseStatus>
  }
  templates: {
    list: () => Promise<EscribaTemplate[]>
    selected: () => Promise<string>
    select: (id: string) => Promise<string>
  }
}

export const escribaPreloadApi: EscribaApi = {
  vault: {
    status: () => ipcRenderer.invoke('escriba:vault:status'),
    create: (displayName, passphrase) => ipcRenderer.invoke('escriba:vault:create', { displayName, passphrase }),
    unlock: (passphrase) => ipcRenderer.invoke('escriba:vault:unlock', { passphrase }),
    recover: (recoveryCode, newPassphrase) => ipcRenderer.invoke('escriba:vault:recover', { recoveryCode, newPassphrase }),
    changePassphrase: (currentPassphrase, newPassphrase) => ipcRenderer.invoke('escriba:vault:change-passphrase', { currentPassphrase, newPassphrase }),
    lock: () => ipcRenderer.invoke('escriba:vault:lock'),
    touch: () => ipcRenderer.invoke('escriba:vault:touch'),
    onReady: (cb) => {
      const fn = (_e: unknown, s: EscribaVaultStatus) => cb(s)
      ipcRenderer.on('escriba:vault:ready', fn)
      return () => { ipcRenderer.removeListener('escriba:vault:ready', fn) }
    },
    onLocked: (cb) => {
      const fn = (_e: unknown, s: EscribaVaultStatus) => cb(s)
      ipcRenderer.on('escriba:vault:locked', fn)
      return () => { ipcRenderer.removeListener('escriba:vault:locked', fn) }
    },
  },
  sync: {
    status: () => ipcRenderer.invoke('escriba:sync:status'),
    now: () => ipcRenderer.invoke('escriba:sync:now'),
    settings: () => ipcRenderer.invoke('escriba:sync:settings'),
    setSettings: (opts) => ipcRenderer.invoke('escriba:sync:set-settings', opts),
    onStatus: (cb) => {
      const fn = (_e: unknown, s: EscribaSyncStatus) => cb(s)
      ipcRenderer.on('escriba:sync:status', fn)
      return () => { ipcRenderer.removeListener('escriba:sync:status', fn) }
    },
    onChanged: (cb) => {
      const fn = (_e: unknown, evs: unknown[]) => cb(evs)
      ipcRenderer.on('escriba:sync:changed', fn)
      return () => { ipcRenderer.removeListener('escriba:sync:changed', fn) }
    },
  },
  contacts: {
    list: () => ipcRenderer.invoke('escriba:contacts:list'),
    invitesList: () => ipcRenderer.invoke('escriba:invites:list'),
    inviteCreate: (label) => ipcRenderer.invoke('escriba:invites:create', { label: label ?? null }),
    inviteCode: (inviteId) => ipcRenderer.invoke('escriba:invites:code', { inviteId }),
    inviteCancel: (inviteId) => ipcRenderer.invoke('escriba:invites:cancel', { inviteId }),
    inviteJoin: (code) => ipcRenderer.invoke('escriba:invites:join', { code }),
    verify: (id, verified) => ipcRenderer.invoke('escriba:contacts:verify', { id, verified }),
    delete: (id) => ipcRenderer.invoke('escriba:contacts:delete', { id }),
    shareMeeting: (meetingId, contactIds) => ipcRenderer.invoke('escriba:meetings:share', { meetingId, contactIds }),
  },
  division: {
    info: (meetingId) => ipcRenderer.invoke('escriba:division:info', { meetingId }),
    split: (meetingId, seq, stopRecording = false) => ipcRenderer.invoke('escriba:division:split', { meetingId, seq, stopRecording }),
    requestSplit: (meetingId, seq) => ipcRenderer.invoke('escriba:division:request', { meetingId, seq }),
    dismissSplit: (meetingId, seq) => ipcRenderer.invoke('escriba:division:dismiss', { meetingId, seq }),
  },
  license: {
    status: () => ipcRenderer.invoke('escriba:license:status'),
    activate: (key) => ipcRenderer.invoke('escriba:license:activate', { key }),
    remove: () => ipcRenderer.invoke('escriba:license:remove'),
  },
  templates: {
    list: () => ipcRenderer.invoke('escriba:templates:list'),
    selected: () => ipcRenderer.invoke('escriba:templates:selected'),
    select: (id) => ipcRenderer.invoke('escriba:templates:select', { id }),
  },
}
