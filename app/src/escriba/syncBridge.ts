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

export type ReconcileOptions = {
  /** IDs de reuniones con eventos entrantes en este `syncTick` (evita tocar sesiones no afectadas). */
  affectedIds?: ReadonlySet<string>
  /** IDs de reuniones con evento explícito `meetingUpdated` (único caso que puede recortar una sesión propia). */
  ownSplitIds?: ReadonlySet<string>
}

/**
 * Reconcilia `vault.db` hacia `yogurt.db` cifrado sin alterar su schema ni pisar notas editadas:
 * 1) Importa sesiones compartidas nuevas o hijas creadas por una división remota.
 * 2) Para sesiones propias (`isMine === true`): nunca pisa segmentos locales ni ecos ocultos
 *    ante eventos ajenos o reanudaciones en curso; solo recorta segmentos posteriores al corte
 *    cuando `syncTick` emitió un `meetingUpdated` explícito para esa sesión y el conteo visible
 *    en `vault.db` efectivamente se redujo.
 * 3) Para sesiones remotas (`!isMine`): propaga título, segmentos nuevos, recortes por división
 *    remota y resúmenes compartidos (respetando ediciones locales).
 */
export async function reconcileVaultIntoStore(
  store: Store,
  meetingsDir: string,
  bridge: Pick<EscribaNativeBridge, 'vaultExportLegacySessions' | 'vaultExportLegacyAudioEnc'> = loadEscribaBridge(),
  opts?: ReconcileOptions,
): Promise<boolean> {
  const imported = await importLegacySessionsIntoStore(store, meetingsDir, bridge)
  let updated = imported.importedMeetings > 0 || imported.importedAudio > 0

  for (const m of bridge.vaultExportLegacySessions()) {
    const existing = store.meeting(m.id)
    if (!existing || existing.state === 'recording') continue
    if (opts?.affectedIds && !opts.affectedIds.has(m.id)) continue

    if (m.isMine) {
      // Para sesiones propias, yogurt.db es la fuente local (incluye ecos `hidden: true` y
      // segmentos recién grabados/reanudados aún pendientes de espejar). Solo aplicamos un
      // recorte si `syncTick` notificó explícitamente `meetingUpdated` para este ID.
      if (!opts?.ownSplitIds?.has(m.id)) continue
      const vaultVisible = m.segments.filter((s) => !s.hidden)
      const localVisible = store.segments(m.id)
      if (vaultVisible.length >= localVisible.length) continue

      const allLocal = store.segments(m.id, { hidden: true })
      const lastKeptVisible = vaultVisible.length > 0 ? localVisible[vaultVisible.length - 1] : undefined
      const idsToDelete = lastKeptVisible
        ? allLocal.filter((s) => s.id > lastKeptVisible.id).map((s) => s.id)
        : allLocal.map((s) => s.id)
      if (idsToDelete.length > 0) {
        store.deleteSegments(idsToDelete)
        updated = true
      }
      continue
    }

    if (m.title && m.title !== existing.title) {
      store.updateMeeting(m.id, { title: m.title })
      updated = true
    }

    const currentSegs = store.segments(m.id, { hidden: true })
    const sameSegment = (a: (typeof currentSegs)[number], b: (typeof m.segments)[number]) =>
      a.text === b.text &&
      a.startMs === b.startMs &&
      a.endMs === b.endMs &&
      (a.speaker ?? null) === (b.speaker ?? null) &&
      !!a.hidden === !!b.hidden

    const exactMatch =
      m.segments.length === currentSegs.length &&
      currentSegs.every((seg, i) => sameSegment(seg, m.segments[i]))

    if (!exactMatch) {
      const prefixMatches =
        m.segments.length > currentSegs.length &&
        currentSegs.every((seg, i) => sameSegment(seg, m.segments[i]))

      if (prefixMatches) {
        const added = m.segments.slice(currentSegs.length).map((s) => ({
          meetingId: m.id,
          track: s.track,
          startMs: s.startMs,
          endMs: s.endMs,
          text: s.text,
          speaker: s.speaker,
          ...(s.hidden ? { hidden: true } : {}),
        }))
        store.addSegments(added)
        updated = true
      } else {
        // División remota o actualización de segmentos en una sesión recibida:
        // reconciliar de forma exacta sin tocar las notas locales.
        if (currentSegs.length > 0) {
          store.deleteSegments(currentSegs.map((s) => s.id))
        }
        if (m.segments.length > 0) {
          store.addSegments(
            m.segments.map((s) => ({
              meetingId: m.id,
              track: s.track,
              startMs: s.startMs,
              endMs: s.endMs,
              text: s.text,
              speaker: s.speaker,
              ...(s.hidden ? { hidden: true } : {}),
            })),
          )
        }
        updated = true
      }
    }

    if (m.summary && m.summary.trim()) {
      const localNotes = store.notes(m.id)
      const canApplySummary = !localNotes.enhanced || (!localNotes.edited && localNotes.enhanced !== m.summary)
      if (canApplySummary && localNotes.enhanced !== m.summary) {
        store.setNotes(m.id, { enhanced: m.summary, edited: false })
        updated = true
      }
    }
  }

  return updated
}

/**
 * Registra todos los canales IPC de Fase 3/4 de Escriba (licencias, plantillas, contactos,
 * invitaciones, sync E2EE y división de sesiones) sin alterar el schema de `yogurt.db`.
 */
export function registerEscribaIpc(deps: EscribaIpcDeps): {
  stop: () => void
  syncNow: () => Promise<SyncStatusDto>
  syncMeetingUpdate: (meetingId: string, debounceMs?: number) => void
} {
  const getBridge = deps.bridgeLoader ?? loadEscribaBridge
  initTemplateStore(deps.userDataDir())

  let lastSyncStatus: SyncStatusDto = { ...DEFAULT_SYNC_STATUS }
  let ticking = false
  const pendingUpdates = new Map<string, ReturnType<typeof setTimeout>>()

  const serializeSegments = (meetingId: string): string => {
    const segs = deps.store.segments(meetingId).map((s) => ({
      startMs: s.startMs,
      endMs: s.endMs,
      speaker: s.track === 'me' ? 'me' : s.speaker,
      text: s.text,
    }))
    return JSON.stringify(segs)
  }

  const mirrorMeetingFromStore = (meetingId: string, shareWithIds: string[] = []): void => {
    const m = deps.store.meeting(meetingId)
    if (!m) throw new Error('Sesión no encontrada')
    const notes = deps.store.notes(meetingId)
    getBridge().syncMirrorAndShare(
      m.id,
      m.title || 'Sesión',
      m.language || 'es',
      m.startedAt,
      m.endedAt,
      serializeSegments(meetingId),
      shareWithIds,
      notes.enhanced?.trim() ? notes.enhanced : null,
      notes.edited,
    )
  }

  const projectIncomingVaultUpdates = async (events: Array<{ kind: string; [k: string]: unknown }>): Promise<void> => {
    if (!deps.isVaultActive()) return
    const affectedIds = new Set<string>()
    const ownSplitIds = new Set<string>()
    for (const ev of events) {
      if (typeof ev.meetingId === 'string') {
        affectedIds.add(ev.meetingId)
        if (ev.kind === 'meetingUpdated') ownSplitIds.add(ev.meetingId)
      }
    }
    const updated = await reconcileVaultIntoStore(deps.store, deps.meetingsDir(), getBridge(), { affectedIds, ownSplitIds })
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
        await projectIncomingVaultUpdates(res.events)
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

  const flushMeetingUpdate = (meetingId: string): void => {
    if (!deps.isVaultActive()) return
    const m = deps.store.meeting(meetingId)
    if (!m || m.trashedAt != null || m.state === 'recording') return
    try {
      const notes = deps.store.notes(meetingId)
      const changed = getBridge().syncUpdateSharedMeeting(
        m.id,
        m.title || 'Sesión',
        serializeSegments(meetingId),
        notes.enhanced?.trim() ? notes.enhanced : null,
        notes.edited,
      )
      if (changed) void syncNow()
    } catch (err) {
      console.warn('escriba syncMeetingUpdate failed', meetingId, err)
    }
  }

  const syncMeetingUpdate = (meetingId: string, debounceMs = 0): void => {
    if (!deps.isVaultActive()) return
    const existing = pendingUpdates.get(meetingId)
    if (existing) clearTimeout(existing)
    if (debounceMs <= 0) {
      pendingUpdates.delete(meetingId)
      flushMeetingUpdate(meetingId)
      return
    }
    const handle = setTimeout(() => {
      pendingUpdates.delete(meetingId)
      flushMeetingUpdate(meetingId)
    }, debounceMs)
    handle.unref?.()
    pendingUpdates.set(meetingId, handle)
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
    if (!deps.isVaultActive()) return { syncEnabled: false, relayUrl: 'https://escriba-relay.escriba-relay-cf.workers.dev' }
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
    stop: () => {
      clearInterval(timer)
      for (const h of pendingUpdates.values()) clearTimeout(h)
      pendingUpdates.clear()
    },
    syncNow,
    syncMeetingUpdate,
  }
}
