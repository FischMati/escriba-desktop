import { useCallback, useEffect, useState } from 'react'
import type { EscribaContact, EscribaInvite, EscribaSyncStatus } from '../../../escriba/preload'

type Flow =
  | { step: 'choice' }
  | { step: 'join' }
  | { step: 'code'; inviteId: string; code: string }
  | { step: 'requested'; contact: EscribaContact }

function cleanError(err: unknown): string {
  const raw = err instanceof Error ? err.message : String(err)
  return raw.replace(/^Error invoking remote method '[^']+':\s*(Error:\s*)?/i, '')
}

export function ContactsModal({
  activeMeetingId,
  syncStatus,
  onClose,
  onSyncNow,
}: {
  activeMeetingId: string | null
  syncStatus: EscribaSyncStatus | null
  onClose: () => void
  onSyncNow: () => void
}) {
  const [contacts, setContacts] = useState<EscribaContact[]>([])
  const [invites, setInvites] = useState<EscribaInvite[]>([])
  const [flow, setFlow] = useState<Flow | null>(null)
  const [openId, setOpenId] = useState<string | null>(null)
  const [label, setLabel] = useState('')
  const [joinCode, setJoinCode] = useState('')
  const [relayUrl, setRelayUrl] = useState('')
  const [syncEnabled, setSyncEnabled] = useState(true)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [notice, setNotice] = useState('')
  const [copied, setCopied] = useState(false)

  const load = useCallback(async () => {
    try {
      const [c, i, st] = await Promise.all([
        window.escriba.contacts.list(),
        window.escriba.contacts.invitesList(),
        window.escriba.sync.settings(),
      ])
      setContacts(c)
      setInvites(i)
      setRelayUrl(st.relayUrl)
      setSyncEnabled(st.syncEnabled)
    } catch (err) {
      setError(cleanError(err))
    }
  }, [])

  useEffect(() => {
    void load()
    const off = window.escriba.sync.onChanged(() => void load())
    return () => off()
  }, [load])

  async function run(action: () => Promise<void>) {
    if (busy) return
    setBusy(true)
    setError('')
    setNotice('')
    try {
      await action()
      await load()
    } catch (err) {
      setError(cleanError(err))
    } finally {
      setBusy(false)
    }
  }

  return (
    <div className="escriba-modal-backdrop" onClick={onClose}>
      <div className="escriba-modal escriba-stack" data-testid="escriba-contacts-modal" onClick={(e) => e.stopPropagation()}>
        <div className="escriba-row between">
          <h2>Contactos y sincronización E2EE</h2>
          <div className="escriba-row">
            <button type="button" className="escriba-btn escriba-btn-primary escriba-btn-sm" disabled={busy} onClick={() => { setError(''); setFlow({ step: 'choice' }) }}>
              + Agregar contacto
            </button>
            <button type="button" className="escriba-btn escriba-btn-ghost escriba-btn-sm" onClick={onClose}>Cerrar</button>
          </div>
        </div>

        <div className="escriba-list-item escriba-stack">
          <div className="escriba-row between">
            <label className="escriba-check">
              <input
                type="checkbox"
                checked={syncEnabled}
                onChange={(e) => {
                  const next = e.target.checked
                  setSyncEnabled(next)
                  void run(async () => { await window.escriba.sync.setSettings({ syncEnabled: next }) })
                }}
              />
              <span>Sincronización cifrada (E2EE)</span>
            </label>
            <button type="button" className="escriba-btn escriba-btn-ghost escriba-btn-sm" disabled={busy} onClick={onSyncNow}>
              Sincronizar ahora
            </button>
          </div>
          <div className="escriba-row">
            <input
              style={{ flex: 1, padding: '6px 9px', borderRadius: 6, border: '1px solid var(--escriba-linea-fuerte)', background: 'var(--escriba-hoja)', color: 'var(--escriba-tinta)', fontSize: 12 }}
              value={relayUrl}
              onChange={(e) => setRelayUrl(e.target.value)}
              placeholder="https://relay.escriba.ar"
            />
            <button
              type="button"
              className="escriba-btn escriba-btn-ghost escriba-btn-sm"
              disabled={busy}
              onClick={() => void run(async () => {
                await window.escriba.sync.setSettings({ relayUrl })
                setNotice('Relay actualizado.')
              })}
            >
              Guardar relay
            </button>
          </div>
          {syncStatus && (
            <p className="escriba-muted">
              Estado: {syncStatus.disabled ? 'Desactivado' : syncStatus.online ? 'Conectado' : syncStatus.error ? `Sin conexión (${syncStatus.error})` : 'Esperando'} · Pendientes: {syncStatus.pending}
            </p>
          )}
        </div>

        {flow && (
          <div className="escriba-list-item escriba-stack">
            {flow.step === 'choice' && (
              <>
                <h3>Vincular un contacto</h3>
                <p className="escriba-muted">
                  Un contacto recibe solo las sesiones que elijas compartir, cifradas de extremo a extremo con firmas Ed25519.
                </p>
                <label className="escriba-field">
                  <span>Etiqueta opcional</span>
                  <input value={label} onChange={(e) => setLabel(e.target.value)} placeholder="Ej.: Consultorio / Paciente" />
                </label>
                <div className="escriba-row between">
                  <button type="button" className="escriba-btn escriba-btn-ghost escriba-btn-sm" disabled={busy} onClick={() => setFlow({ step: 'join' })}>
                    Tengo un código
                  </button>
                  <div className="escriba-row">
                    <button type="button" className="escriba-btn escriba-btn-ghost escriba-btn-sm" onClick={() => setFlow(null)}>Cancelar</button>
                    <button
                      type="button"
                      className="escriba-btn escriba-btn-primary escriba-btn-sm"
                      disabled={busy}
                      onClick={() => void run(async () => {
                        const res = await window.escriba.contacts.inviteCreate(label.trim() || null)
                        setCopied(false)
                        setFlow({ step: 'code', inviteId: res.inviteId, code: res.code })
                      })}
                    >
                      {busy ? 'Creando…' : 'Crear invitación'}
                    </button>
                  </div>
                </div>
              </>
            )}

            {flow.step === 'code' && (
              <>
                <h3>Compartí tu código de un solo uso</h3>
                <p className="escriba-muted">
                  Pasalo por privado. En su Escriba, la otra persona abre Contactos → Agregar contacto → Tengo un código.
                </p>
                <div className="escriba-recovery-code">{flow.code}</div>
                <div className="escriba-row between">
                  <button type="button" className="escriba-btn escriba-btn-ghost escriba-btn-sm" onClick={() => setFlow(null)}>Volver</button>
                  <button
                    type="button"
                    className="escriba-btn escriba-btn-primary escriba-btn-sm"
                    onClick={() => void navigator.clipboard?.writeText(flow.code).then(() => setCopied(true))}
                  >
                    {copied ? 'Código copiado' : 'Copiar código'}
                  </button>
                </div>
              </>
            )}

            {flow.step === 'join' && (
              <form
                className="escriba-stack"
                onSubmit={(e) => {
                  e.preventDefault()
                  void run(async () => {
                    const contact = await window.escriba.contacts.inviteJoin(joinCode.trim())
                    setFlow({ step: 'requested', contact })
                  })
                }}
              >
                <h3>Usar un código de invitación</h3>
                <label className="escriba-field">
                  <span>Código (20 símbolos)</span>
                  <input
                    className="escriba-mono"
                    autoFocus
                    value={joinCode}
                    onChange={(e) => setJoinCode(e.target.value)}
                    placeholder="XXXXX-XXXXX-XXXXX-XXXXX"
                  />
                </label>
                <div className="escriba-row between">
                  <button type="button" className="escriba-btn escriba-btn-ghost escriba-btn-sm" onClick={() => setFlow({ step: 'choice' })}>Volver</button>
                  <button
                    type="submit"
                    className="escriba-btn escriba-btn-primary escriba-btn-sm"
                    disabled={busy || joinCode.replace(/[^0-9a-z]/gi, '').length !== 20}
                  >
                    {busy ? 'Enviando…' : 'Agregar contacto'}
                  </button>
                </div>
              </form>
            )}

            {flow.step === 'requested' && (
              <>
                <h3>{flow.contact.status === 'active' ? 'Contacto agregado' : 'Solicitud enviada'}</h3>
                <p className="escriba-muted">
                  {flow.contact.status === 'active'
                    ? `${flow.contact.displayName} ya está en tus contactos.`
                    : `Esperando confirmación del equipo de ${flow.contact.displayName}.`}
                </p>
                <button type="button" className="escriba-btn escriba-btn-primary escriba-btn-sm" onClick={() => setFlow(null)}>Listo</button>
              </>
            )}
          </div>
        )}

        {error && <div className="escriba-alert" role="alert">{error}</div>}
        {notice && <div className="escriba-notice" role="status">{notice}</div>}

        {invites.length > 0 && (
          <div className="escriba-stack">
            <h3>Invitaciones pendientes</h3>
            {invites.map((inv) => (
              <div key={inv.inviteId} className="escriba-list-item escriba-row between">
                <span>{inv.label || 'Invitación'}</span>
                <div className="escriba-row">
                  <button
                    type="button"
                    className="escriba-btn escriba-btn-ghost escriba-btn-sm"
                    disabled={busy}
                    onClick={() => void run(async () => {
                      const code = await window.escriba.contacts.inviteCode(inv.inviteId)
                      setCopied(false)
                      setFlow({ step: 'code', inviteId: inv.inviteId, code })
                    })}
                  >
                    Ver código
                  </button>
                  <button
                    type="button"
                    className="escriba-btn escriba-btn-danger escriba-btn-sm"
                    disabled={busy}
                    onClick={() => void run(async () => { await window.escriba.contacts.inviteCancel(inv.inviteId) })}
                  >
                    Anular
                  </button>
                </div>
              </div>
            ))}
          </div>
        )}

        <div className="escriba-stack">
          <h3>Contactos ({contacts.length})</h3>
          {contacts.length === 0 && <p className="escriba-muted">Todavía no agregaste contactos.</p>}
          {contacts.map((c) => (
            <div key={c.id} className="escriba-list-item escriba-stack">
              <div className="escriba-row between">
                <button
                  type="button"
                  style={{ background: 'none', border: 'none', textAlign: 'left', flex: 1, fontWeight: 600, color: 'inherit', cursor: 'pointer' }}
                  onClick={() => setOpenId(openId === c.id ? null : c.id)}
                >
                  {c.displayName}
                </button>
                <span className={`escriba-chip ${c.status === 'active' && c.verified ? 'ok' : 'warn'}`}>
                  {c.status === 'pending' ? 'Pendiente' : c.verified ? 'Verificado' : 'Sin verificar'}
                </span>
                {activeMeetingId && c.status === 'active' && (
                  <button
                    type="button"
                    className="escriba-btn escriba-btn-primary escriba-btn-sm"
                    disabled={busy}
                    onClick={() => void run(async () => {
                      await window.escriba.contacts.shareMeeting(activeMeetingId, [c.id])
                      setNotice(`Sesión compartida con ${c.displayName} (cifrada E2EE).`)
                    })}
                  >
                    Compartir esta sesión
                  </button>
                )}
              </div>

              {openId === c.id && (
                <div className="escriba-stack">
                  <p className="escriba-muted">Número de seguridad (comparalo en persona o por llamada):</p>
                  <div className="escriba-safety">
                    {c.safetyNumber.split(' ').map((grp, i) => <span key={i}>{grp}</span>)}
                  </div>
                  <div className="escriba-row between">
                    {c.verified ? (
                      <button type="button" className="escriba-btn escriba-btn-ghost escriba-btn-sm" onClick={() => void run(async () => { await window.escriba.contacts.verify(c.id, false) })}>
                        Quitar verificación
                      </button>
                    ) : (
                      <button type="button" className="escriba-btn escriba-btn-primary escriba-btn-sm" disabled={c.status !== 'active'} onClick={() => void run(async () => { await window.escriba.contacts.verify(c.id, true) })}>
                        Los números coinciden
                      </button>
                    )}
                    <button
                      type="button"
                      className="escriba-btn escriba-btn-danger escriba-btn-sm"
                      onClick={() => {
                        if (window.confirm(`¿Desvincular a ${c.displayName}?`)) {
                          void run(async () => { await window.escriba.contacts.delete(c.id) })
                        }
                      }}
                    >
                      Desvincular
                    </button>
                  </div>
                </div>
              )}
            </div>
          ))}
        </div>
      </div>
    </div>
  )
}
