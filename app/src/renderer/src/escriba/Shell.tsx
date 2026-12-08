import { useEffect, useState, type ReactNode } from 'react'
import type { EscribaVaultStatus } from '../../../escriba/preload'
import { VaultGate } from './VaultGate'
import './theme.css'

/**
 * Compuerta y contenedor aislado de Escriba sobre el árbol React de Yogurt.
 * - Antes del desbloqueo: muestra `<VaultGate />` sin montar `<App />` (cero llamadas IPC a DB cerrada).
 * - Cuando la bóveda está lista (o en fake mode sin gate): monta `children` (Yogurt) + barra de utilidades Escriba.
 */
export function EscribaShell({ children }: { children: ReactNode }) {
  const [status, setStatus] = useState<EscribaVaultStatus | null>(null)
  const [holdRecovery, setHoldRecovery] = useState(false)

  useEffect(() => {
    let alive = true
    const api = window.escriba?.vault
    if (!api) {
      // Fallback defensivo para tests unitarios de componentes sin preload.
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
        setStatus(st)
      }
    })
    return () => {
      alive = false
      offReady()
      offLocked()
    }
  }, [])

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

  return <>{children}</>
}
