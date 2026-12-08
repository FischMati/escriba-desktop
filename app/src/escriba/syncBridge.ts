import { ipcMain } from 'electron'
import type { Store } from '../main/store'
import { loadEscribaBridge, type EscribaNativeBridge, type SyncStatusDto } from './bridge'
import { importLegacySessionsIntoStore } from './legacyMigration'
import { getSelectedTemplateId, initTemplateStore, listEscribaTemplates, setSelectedTemplateId } from './templates'

export type EscribaIpcDeps = {
  store: Store
  userDataDir: () => string
  meetingsDir: () => string
  isVaultActive: () => boolean
  onMeetingsChanged: () => void
  stopActiveMeeting: (id: string) => void
  broadcast: (channel: string, payload: unknown) => void
  bridgeLoader?: () => EscribaNativeBridge
}

const DEFAULT_SYNC_STATUS: SyncStatusDto = {
  online: false,
  disabled: true,
  pending: 0,
  error: null,
  at: 0,
}

/**
 * Registra todos los canales IPC de Fase 3/4 de Escriba (licencias, plantillas, contactos,
 * invitaciones, sync E2EE y división de sesiones) sin alterar el schema de `yogurt.db`.
 */
export function registerEscribaIpc(deps: EscribaIpcDeps): { stop: () => void; syncNow: () => Promise<SyncStatusDto> } {
  const getBridge = deps.bridgeLoader ?? loadEscribaBridge
  initTemplateStore(deps.userDataDir())

  let lastSyncStatus: SyncStatusDto = { ...DEFAULT_SYNC_STATUS }
  let ticking = false

  const mirrorMeetingFromStore = (meetingId: string, shareWithIds: string[] = []): void => {
    const m = deps.store.meeting(meetingId)
    if (!m) throw new Error('Sesión no encontrada')
    const segs = deps.store.segments(meetingId).map((s) => ({
      startMs: s.startMs,
      endMs: s.endMs,
      speaker: s.track === 'me' ? 'me' : s.speaker,
      text: s.text,
    }))
    getBridge().syncMirrorAndShare(
      m.id,
      m.title || 'Sesión',
      m.language || 'es',
      m.startedAt,
      m.endedAt,
      JSON.stringify(segs),
      shareWithIds,
    )
  }

  const projectIncomingVaultUpdates = async (): Promise<void> => {
    if (!deps.isVaultActive()) return
    const bridge = getBridge()
    // 1) Importa cualquier sesión compartida nueva desde `vault.db` a `yogurt.db`.
    const imported = await importLegacySessionsIntoStore(deps.store, deps.meetingsDir(), bridge)
    // 2) Actualiza segmentos recibidos en sesiones compartidas ya existentes sin borrar notas locales.
    let updated = imported.importedMeetings > 0
    for (const m of bridge.vaultExportLegacySessions()) {
      const existing = deps.store.meeting(m.id)
      if (!existing) continue
      const currentSegs = deps.store.segments(m.id, { hidden: true })
      if (m.segments.length > currentSegs.length) {
        const added = m.segments.slice(currentSegs.length).map((s) => ({
          meetingId: m.id,
          track: s.track,
          startMs: s.startMs,
          endMs: s.endMs,
          text: s.text,
          speaker: s.speaker,
          ...(s.hidden ? { hidden: true } : {}),
        }))
        deps.store.addSegments(added)
        updated = true
      }
      if (m.summary && !deps.store.notes(m.id).enhanced) {
        deps.store.setNotes(m.id, { enhanced: m.summary, edited: m.summaryEdited })
        updated = true
      }
    }
    if (updated) deps.onMeetingsChanged()
  }

  const syncNow = async (): Promise<SyncStatusDto> => {
    if (!deps.isVaultActive()) return lastSyncStatus
    if (ticking) return lastSyncStatus
    ticking = true
    try {
      const res = await getBridge().syncTick()
      lastSyncStatus = res.status
      deps.broadcast('escriba:sync:status', res.status)
      if (res.events.length > 0) {
        await projectIncomingVaultUpdates()
        deps.broadcast('escriba:sync:changed', res.events)
      }
      return res.status
    } catch (err) {
      lastSyncStatus = {
        online: false,
        disabled: false,
        pending: lastSyncStatus.pending,
        error: err instanceof Error ? err.message : String(err),
        at: Date.now(),
      }
      deps.broadcast('escriba:sync:status', lastSyncStatus)
      return lastSyncStatus
    } finally {
      ticking = false
    }
  }

  // ---------- Licencias offline Ed25519 ----------
  ipcMain.handle('escriba:license:status', () => getBridge().licenseStatus(deps.userDataDir()))
  ipcMain.handle('escriba:license:activate', (_e, args: { key: string }) =>
    getBridge().licenseActivate(deps.userDataDir(), String(args?.key ?? '')),
  )
  ipcMain.handle('escriba:license:remove', () => getBridge().licenseRemove(deps.userDataDir()))

  // ---------- Plantillas de resumen Escriba ----------
  ipcMain.handle('escriba:templates:list', () => listEscribaTemplates())
  ipcMain.handle('escriba:templates:selected', () => getSelectedTemplateId())
  ipcMain.handle('escriba:templates:select', (_e, args: { id: string }) => setSelectedTemplateId(String(args?.id ?? 'general')))

  // ---------- Sync E2EE ----------
  ipcMain.handle('escriba:sync:status', () => lastSyncStatus)
  ipcMain.handle('escriba:sync:now', () => syncNow())
  ipcMain.handle('escriba:sync:settings', () => {
    if (!deps.isVaultActive()) return { syncEnabled: false, relayUrl: 'https://relay.escriba.ar' }
    return getBridge().syncGetSettings()
  })
  ipcMain.handle('escriba:sync:set-settings', (_e, args: { syncEnabled?: boolean; relayUrl?: string }) => {
    if (!deps.isVaultActive()) throw new Error('La bóveda está bloqueada')
    const st = getBridge().syncSaveSettings(args?.syncEnabled ?? null, args?.relayUrl ?? null)
    void syncNow()
    return st
  })

  // ---------- Contactos e invitaciones ----------
  ipcMain.handle('escriba:contacts:list', () => (deps.isVaultActive() ? getBridge().contactsList() : []))
  ipcMain.handle('escriba:invites:list', () => (deps.isVaultActive() ? getBridge().invitesList() : []))
  ipcMain.handle('escriba:invites:create', async (_e, args: { label?: string | null }) => {
    if (!deps.isVaultActive()) throw new Error('La bóveda está bloqueada')
    return getBridge().inviteCreate(args?.label ?? null)
  })
  ipcMain.handle('escriba:invites:code', (_e, args: { inviteId: string }) => {
    if (!deps.isVaultActive()) throw new Error('La bóveda está bloqueada')
    return getBridge().inviteCode(String(args?.inviteId ?? ''))
  })
  ipcMain.handle('escriba:invites:cancel', async (_e, args: { inviteId: string }) => {
    if (!deps.isVaultActive()) throw new Error('La bóveda está bloqueada')
    return getBridge().inviteCancel(String(args?.inviteId ?? ''))
  })
  ipcMain.handle('escriba:invites:join', async (_e, args: { code: string }) => {
    if (!deps.isVaultActive()) throw new Error('La bóveda está bloqueada')
    const contact = await getBridge().inviteJoin(String(args?.code ?? ''))
    void syncNow()
    return contact
  })
  ipcMain.handle('escriba:contacts:verify', (_e, args: { id: string; verified: boolean }) => {
    if (!deps.isVaultActive()) throw new Error('La bóveda está bloqueada')
    return !!getBridge().contactVerify(String(args?.id ?? ''), args?.verified === true)
  })
  ipcMain.handle('escriba:contacts:delete', (_e, args: { id: string }) => {
    if (!deps.isVaultActive()) throw new Error('La bóveda está bloqueada')
    return getBridge().contactDelete(String(args?.id ?? ''))
  })
  ipcMain.handle('escriba:meetings:share', (_e, args: { meetingId: string; contactIds: string[] }) => {
    if (!deps.isVaultActive()) throw new Error('La bóveda está bloqueada')
    const ids = Array.isArray(args?.contactIds) ? args.contactIds.map(String) : []
    mirrorMeetingFromStore(String(args?.meetingId ?? ''), ids)
    void syncNow()
    return true
  })

  // ---------- División de sesiones (estado en crates/core, proyección a yogurt.db sin cambiar schema) ----------
  ipcMain.handle('escriba:division:info', (_e, args: { meetingId: string }) => {
    if (!deps.isVaultActive()) return null
    const id = String(args?.meetingId ?? '')
    let info = getBridge().divisionInfo(id)
    if (!info && deps.store.meeting(id)) {
      mirrorMeetingFromStore(id, [])
      info = getBridge().divisionInfo(id)
    }
    return info
  })
  ipcMain.handle('escriba:division:split', (_e, args: { meetingId: string; seq: number; stopRecording?: boolean }) => {
    if (!deps.isVaultActive()) throw new Error('La bóveda está bloqueada')
    const id = String(args?.meetingId ?? '')
    if (args?.stopRecording) deps.stopActiveMeeting(id)
    if (!getBridge().divisionInfo(id)) mirrorMeetingFromStore(id, [])
    const split = getBridge().divisionSplit(id, Number(args?.seq))

    // Proyectar el corte en yogurt.db sin alterar el schema ni borrar notas previas del padre.
    const parent = deps.store.meeting(id)
    const oldSegs = deps.store.segments(id, { hidden: true })
    if (oldSegs.length > 0) {
      deps.store.deleteSegments(oldSegs.map((s) => s.id))
    }
    if (split.parentSegments.length > 0) {
      deps.store.addSegments(
        split.parentSegments.map((s) => ({
          meetingId: id,
          track: s.speaker === 'me' ? 'me' : 'them',
          startMs: s.startMs,
          endMs: s.endMs,
          text: s.text,
          speaker: s.speaker,
        })),
      )
    }
    if (!deps.store.meeting(split.childId)) {
      deps.store.db
        .prepare(
          `INSERT INTO meetings (id, title, started_at, ended_at, event_id, app, attendees, state, language, title_source, source)
           VALUES (?, ?, ?, ?, NULL, ?, ?, 'done', ?, 'user', 'escriba-split')`,
        )
        .run(
          split.childId,
          split.childTitle || `${parent?.title || 'Sesión'} (parte 2)`,
          split.childStartedAt,
          parent?.endedAt ?? split.childStartedAt,
          parent?.app ?? null,
          JSON.stringify(parent?.attendees ?? []),
          parent?.language ?? 'spanish',
        )
    }
    if (split.childSegments.length > 0) {
      deps.store.addSegments(
        split.childSegments.map((s) => ({
          meetingId: split.childId,
          track: s.speaker === 'me' ? 'me' : 'them',
          startMs: s.startMs,
          endMs: s.endMs,
          text: s.text,
          speaker: s.speaker,
        })),
      )
    }
    deps.onMeetingsChanged()
    void syncNow()
    return split.childId
  })
  ipcMain.handle('escriba:division:request', (_e, args: { meetingId: string; seq: number }) => {
    if (!deps.isVaultActive()) throw new Error('La bóveda está bloqueada')
    const ok = getBridge().divisionRequestSplit(String(args?.meetingId ?? ''), Number(args?.seq))
    void syncNow()
    return ok
  })
  ipcMain.handle('escriba:division:dismiss', (_e, args: { meetingId: string; seq: number }) => {
    if (!deps.isVaultActive()) throw new Error('La bóveda está bloqueada')
    return getBridge().divisionDismissSplit(String(args?.meetingId ?? ''), Number(args?.seq))
  })

  // Sincronización periódica en segundo plano (cada 30s mientras la bóveda esté abierta).
  const timer = setInterval(() => {
    if (deps.isVaultActive()) void syncNow()
  }, 30_000)
  timer.unref?.()
  if (deps.isVaultActive()) {
    void syncNow()
  }

  return {
    stop: () => clearInterval(timer),
    syncNow,
  }
}
