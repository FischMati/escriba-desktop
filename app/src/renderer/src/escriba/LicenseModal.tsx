import { useEffect, useState } from 'react'
import type { EscribaLicenseStatus, EscribaTemplate } from '../../../escriba/preload'

function cleanError(err: unknown): string {
  const raw = err instanceof Error ? err.message : String(err)
  return raw.replace(/^Error invoking remote method '[^']+':\s*(Error:\s*)?/i, '')
}

export function LicenseAndTemplatesModal({
  onClose,
  onLicenseChange,
}: {
  onClose: () => void
  onLicenseChange: (st: EscribaLicenseStatus) => void
}) {
  const [license, setLicense] = useState<EscribaLicenseStatus | null>(null)
  const [templates, setTemplates] = useState<EscribaTemplate[]>([])
  const [selectedTpl, setSelectedTpl] = useState('general')
  const [keyInput, setKeyInput] = useState('')
  const [curPass, setCurPass] = useState('')
  const [newPass, setNewPass] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [notice, setNotice] = useState('')

  useEffect(() => {
    void Promise.all([
      window.escriba.license.status(),
      window.escriba.templates.list(),
      window.escriba.templates.selected(),
    ]).then(([lic, tpls, sel]) => {
      setLicense(lic)
      setTemplates(tpls)
      setSelectedTpl(sel)
    })
  }, [])

  async function selectTemplate(id: string) {
    const saved = await window.escriba.templates.select(id)
    setSelectedTpl(saved)
    setNotice('Plantilla de resumen actualizada.')
  }

  async function activateLicense(e: React.FormEvent) {
    e.preventDefault()
    if (!keyInput.trim() || busy) return
    setBusy(true)
    setError('')
    setNotice('')
    try {
      const st = await window.escriba.license.activate(keyInput.trim())
      setLicense(st)
      onLicenseChange(st)
      setKeyInput('')
      setNotice('Licencia activada y verificada con Ed25519.')
    } catch (err) {
      setError(cleanError(err))
    } finally {
      setBusy(false)
    }
  }

  async function changePass(e: React.FormEvent) {
    e.preventDefault()
    if (!curPass || newPass.length < 10 || busy) return
    setBusy(true)
    setError('')
    setNotice('')
    try {
      await window.escriba.vault.changePassphrase(curPass, newPass)
      setCurPass('')
      setNewPass('')
      setNotice('Contraseña de la bóveda actualizada (tus sesiones y clave maestra se mantienen intactas).')
    } catch (err) {
      setError(cleanError(err))
    } finally {
      setBusy(false)
    }
  }

  return (
    <div className="escriba-modal-backdrop" onClick={onClose}>
      <div className="escriba-modal escriba-stack" data-testid="escriba-settings-modal" onClick={(e) => e.stopPropagation()}>
        <div className="escriba-row between">
          <h2>Escriba — Plantillas, Licencia y Bóveda</h2>
          <button type="button" className="escriba-btn escriba-btn-ghost escriba-btn-sm" onClick={onClose}>Cerrar</button>
        </div>

        {error && <div className="escriba-alert" role="alert">{error}</div>}
        {notice && <div className="escriba-notice" role="status">{notice}</div>}

        <div className="escriba-list-item escriba-stack">
          <h3>Plantilla de resumen local</h3>
          <p className="escriba-muted">Define la estructura con la que Escriba redacta los resúmenes nuevos.</p>
          <div className="escriba-stack" style={{ gap: 8 }}>
            {templates.map((tpl) => (
              <label key={tpl.id} className="escriba-check" style={{ alignItems: 'flex-start' }}>
                <input
                  type="radio"
                  name="escriba-template"
                  checked={selectedTpl === tpl.id}
                  onChange={() => void selectTemplate(tpl.id)}
                />
                <div>
                  <div style={{ fontWeight: 600 }}>{tpl.label}</div>
                  <div className="escriba-muted">{tpl.description}</div>
                </div>
              </label>
            ))}
          </div>
        </div>

        <div className="escriba-list-item escriba-stack">
          <div className="escriba-row between">
            <h3>Licencia</h3>
            {license && (
              <span className={`escriba-chip ${license.state === 'valid' ? 'ok' : license.state === 'trial' ? 'warn' : 'err'}`}>
                {license.state === 'valid'
                  ? `Activa (${license.name ?? license.plan ?? 'Escriba'})`
                  : license.state === 'trial'
                    ? `Prueba gratuita: ${license.daysLeft ?? 0} días`
                    : 'Prueba / licencia vencida'}
              </span>
            )}
          </div>
          {license?.notice && <p className="escriba-error-inline">{license.notice}</p>}
          <form onSubmit={activateLicense} className="escriba-row">
            <input
              style={{ flex: 1, padding: '7px 10px', borderRadius: 6, border: '1px solid var(--escriba-linea-fuerte)', background: 'var(--escriba-hoja)', color: 'var(--escriba-tinta)', fontSize: 12 }}
              className="escriba-mono"
              value={keyInput}
              onChange={(e) => setKeyInput(e.target.value)}
              placeholder="ESCRIBA-..."
            />
            <button type="submit" className="escriba-btn escriba-btn-primary escriba-btn-sm" disabled={busy || !keyInput.trim()}>
              Activar
            </button>
            {license?.state === 'valid' && (
              <button
                type="button"
                className="escriba-btn escriba-btn-ghost escriba-btn-sm"
                onClick={async () => {
                  const st = await window.escriba.license.remove()
                  setLicense(st)
                  onLicenseChange(st)
                }}
              >
                Quitar
              </button>
            )}
          </form>
        </div>

        <form onSubmit={changePass} className="escriba-list-item escriba-stack">
          <h3>Cambiar contraseña de la bóveda</h3>
          <div className="escriba-row">
            <input
              type="password"
              style={{ flex: 1, padding: '7px 10px', borderRadius: 6, border: '1px solid var(--escriba-linea-fuerte)', background: 'var(--escriba-hoja)', color: 'var(--escriba-tinta)', fontSize: 12 }}
              value={curPass}
              onChange={(e) => setCurPass(e.target.value)}
              placeholder="Contraseña actual"
            />
            <input
              type="password"
              style={{ flex: 1, padding: '7px 10px', borderRadius: 6, border: '1px solid var(--escriba-linea-fuerte)', background: 'var(--escriba-hoja)', color: 'var(--escriba-tinta)', fontSize: 12 }}
              value={newPass}
              onChange={(e) => setNewPass(e.target.value)}
              placeholder="Nueva contraseña (mín. 10)"
            />
            <button type="submit" className="escriba-btn escriba-btn-ghost escriba-btn-sm" disabled={busy || !curPass || newPass.length < 10}>
              Cambiar
            </button>
          </div>
        </form>
      </div>
    </div>
  )
}
