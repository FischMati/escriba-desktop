import { useEffect, useState, type ReactNode } from 'react'
import type { EscribaLicenseStatus, EscribaSyncStatus, EscribaVaultStatus } from '../../../escriba/preload'
import { ContactsModal } from './ContactsModal'
import { LicenseAndTemplatesModal } from './LicenseModal'
import { SessionDivisionModal } from './SessionDivisionModal'
import { VaultGate } from './VaultGate'
import './theme.css'

/**
 * Compuerta y contenedor aislado de Escriba sobre el árbol React de Yogurt.
 * - Antes del desbloqueo: muestra `<VaultGate />` sin montar `<App />` (cero llamadas IPC a DB cerrada).
 * - Tras desbloquear: monta Yogurt + barra discreta de utilidades Escriba (Contactos E2EE, División, Plantillas/Licencia, Bloquear).
 */
export function EscribaShell({ children }: { children: ReactNode }) {
  const [status, setStatus] = useState<EscribaVaultStatus | null>(null)
  const [holdRecovery, setHoldRecovery] = useState(false)
  const [panel, setPanel] = useState<'contacts' | 'division' | 'license' | null>(null)
  const [syncStatus, setSyncStatus] = useState<EscribaSyncStatus | null>(null)
  const [license, setLicense] = useState<EscribaLicenseStatus | null>(null)
  const [activeNoteId, setActiveNoteId] = useState<string | null>(null)

  // Sincroniza data-theme con la preferencia de Escriba (oscuro por defecto) y cambios de nativeTheme.
  useEffect(() => {
    const mq = window.matchMedia('(prefers-color-scheme: dark)')
    const apply = (mode: 'dark' | 'light' | 'system') => {
      document.documentElement.dataset.theme = mode === 'system' ? (mq.matches ? 'dark' : 'light') : mode
    }
    void window.yogurt?.settings?.get?.()
      .then((s) => apply(s.theme ?? 'dark'))
      .catch(() => apply('dark'))
    const onChange = () => {
      document.documentElement.dataset.theme = mq.matches ? 'dark' : 'light'
    }
    mq.addEventListener('change', onChange)
    return () => mq.removeEventListener('change', onChange)
  }, [])

  useEffect(() => {
    let alive = true
    const api = window.escriba?.vault
    if (!api) {
      setStatus({
        exists: true,
        unlocked: true,
        hasLegacy: false,
        gateBypassed: true,
        ready: true,
      })
      return
    }
    void api.status().then((st) => {
      if (!alive) return
      if (!st.exists && !st.gateBypassed) setHoldRecovery(true)
      setStatus(st)
    })
    const offReady = api.onReady((st) => {
      if (alive) setStatus(st)
    })
    const offLocked = api.onLocked((st) => {
      if (alive) {
        setHoldRecovery(false)
        setPanel(null)
        setStatus(st)
      }
    })
    return () => {
      alive = false
      offReady()
      offLocked()
    }
  }, [])

  // Sincronización, licencia y seguimiento de ruta activa una vez desbloqueada la bóveda.
  useEffect(() => {
    if (!status?.ready || status.gateBypassed || !window.escriba) return
    let alive = true
    void window.escriba.sync.status().then((st) => { if (alive) setSyncStatus(st) }).catch(() => {})
    void window.escriba.license.status().then((st) => { if (alive) setLicense(st) }).catch(() => {})
    const offSync = window.escriba.sync.onStatus((st) => { if (alive) setSyncStatus(st) })
    const readRoute = (r: string) => {
      setActiveNoteId(r.startsWith('/note/') ? r.slice(6) : null)
    }
    void window.yogurt?.nav?.current?.().then((r) => { if (alive && typeof r === 'string') readRoute(r) }).catch(() => {})
    const offNav = window.yogurt?.nav?.onGo?.((r) => { if (alive) readRoute(r) })
    return () => {
      alive = false
      offSync()
      offNav?.()
    }
  }, [status?.ready, status?.gateBypassed])

  // Actividad del usuario -> reinicia contador de auto-bloqueo (throttled a 30s).
  useEffect(() => {
    const api = window.escriba?.vault
    if (!api || !status?.ready || status.gateBypassed) return
    let last = 0
    const ping = () => {
      const now = Date.now()
      if (now - last < 30_000) return
      last = now
      void api.touch().catch(() => {})
    }
    window.addEventListener('pointerdown', ping, { passive: true })
    window.addEventListener('keydown', ping, { passive: true })
    return () => {
      window.removeEventListener('pointerdown', ping)
      window.removeEventListener('keydown', ping)
    }
  }, [status?.ready, status?.gateBypassed])

  if (!status) {
    return <div className="escriba-gate" />
  }

  if (!status.gateBypassed && (!status.ready || !status.unlocked || holdRecovery)) {
    return (
      <VaultGate
        status={status}
        onUnlocked={() => {
          setHoldRecovery(false)
          void window.escriba?.vault.status().then((st) => setStatus(st))
        }}
      />
    )
  }

  const showChrome = !status.gateBypassed
  const dotClass = syncStatus?.disabled
    ? ''
    : syncStatus?.online
      ? 'online'
      : syncStatus?.error
        ? 'error'
        : 'warn'

  return (
    <>
      {showChrome && license && (!license.allowsUse || (license.state === 'trial' && (license.daysLeft ?? 99) <= 5)) && (
        <div className="escriba-license-banner" role="status">
          <span>
            {!license.allowsUse
              ? 'Tu prueba/licencia venció. Podés leer tus sesiones y activar una licencia.'
              : `Prueba gratuita de Escriba: quedan ${license.daysLeft} días.`}
          </span>
          <button type="button" className="escriba-btn escriba-btn-primary escriba-btn-sm" onClick={() => setPanel('license')}>
            Licencia
          </button>
        </div>
      )}

      {children}

      {showChrome && (
        <div className="escriba-toolbar" data-testid="escriba-toolbar">
          <button type="button" className="escriba-pill-btn" onClick={() => setPanel('contacts')}>
            <span className={`escriba-dot ${dotClass}`} />
            Contactos
          </button>
          {activeNoteId && (
            <button type="button" className="escriba-pill-btn" onClick={() => setPanel('division')}>
              Dividir
            </button>
          )}
          <button type="button" className="escriba-pill-btn" onClick={() => setPanel('license')}>
            Escriba
          </button>
          <button
            type="button"
            className="escriba-pill-btn"
            data-testid="escriba-lock-btn"
            onClick={() => void window.escriba.vault.lock()}
          >
            Bloquear
          </button>
        </div>
      )}

      {panel === 'contacts' && (
        <ContactsModal
          activeMeetingId={activeNoteId}
          syncStatus={syncStatus}
          onClose={() => setPanel(null)}
          onSyncNow={() => void window.escriba.sync.now()}
        />
      )}

      {panel === 'division' && activeNoteId && (
        <SessionDivisionModal
          meetingId={activeNoteId}
          onClose={() => setPanel(null)}
          onSplitDone={(childId) => {
            setPanel(null)
            window.yogurt?.nav?.go?.(`/note/${childId}`)
          }}
        />
      )}

      {panel === 'license' && (
        <LicenseAndTemplatesModal
          onClose={() => setPanel(null)}
          onLicenseChange={(st) => setLicense(st)}
        />
      )}
    </>
  )
}
