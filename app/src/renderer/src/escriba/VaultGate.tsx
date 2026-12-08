import { useEffect, useId, useRef, useState } from 'react'
import type { EscribaVaultStatus } from '../../../escriba/preload'

function passphraseStrength(value: string): number {
  if (value.length < 10) return 0
  const classes = [/[a-z]/, /[A-Z]/, /\d/, /[^a-zA-Z0-9]/].filter((re) => re.test(value)).length
  return value.length >= 16 || (value.length >= 12 && classes >= 3) ? 2 : 1
}

function errorMessage(err: unknown): string {
  const raw = err instanceof Error ? err.message : String(err)
  return raw.replace(/^Error invoking remote method '[^']+':\s*(Error:\s*)?/i, '')
}

function LogoMark() {
  return (
    <svg width="30" height="30" viewBox="0 0 1024 1024" aria-hidden="true">
      <defs>
        <linearGradient id="escriba-g" x1="0" y1="0" x2="1" y2="1">
          <stop offset="0" stopColor="#14857a" />
          <stop offset="1" stopColor="#0b4f4a" />
        </linearGradient>
      </defs>
      <rect x="64" y="64" width="896" height="896" rx="200" fill="url(#escriba-g)" />
      <g fill="#f4fbf9">
        <rect x="262" y="430" width="64" height="164" rx="32" />
        <rect x="362" y="340" width="64" height="344" rx="32" />
        <rect x="462" y="262" width="64" height="500" rx="32" opacity=".95" />
        <rect x="562" y="370" width="64" height="284" rx="32" />
        <rect x="662" y="452" width="64" height="120" rx="32" />
      </g>
      <path
        d="M694 690h64a26 26 0 0 1 26 26v84a26 26 0 0 1-26 26h-64a26 26 0 0 1-26-26v-84a26 26 0 0 1 26-26zm32-74a52 52 0 0 1 52 52v22h-26v-22a26 26 0 0 0-52 0v22h-26v-22a52 52 0 0 1 52-52z"
        fill="#bff3e6"
      />
    </svg>
  )
}

export function VaultGate({
  status,
  onUnlocked,
}: {
  status: EscribaVaultStatus
  onUnlocked: () => void
}) {
  const [mode, setMode] = useState<'create' | 'unlock' | 'recover'>(status.exists ? 'unlock' : 'create')
  const [name, setName] = useState('')
  const [pass, setPass] = useState('')
  const [pass2, setPass2] = useState('')
  const [code, setCode] = useState('')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [recovery, setRecovery] = useState<string | null>(null)
  const [savedCode, setSavedCode] = useState(false)
  const [copied, setCopied] = useState(false)
  const passRef = useRef<HTMLInputElement>(null)
  const reqsId = useId()

  useEffect(() => {
    setMode(status.exists ? 'unlock' : 'create')
  }, [status.exists])

  useEffect(() => {
    if (!recovery) return
    const timer = window.setInterval(() => {
      void window.escriba.vault.touch().catch(() => {})
    }, 60_000)
    return () => window.clearInterval(timer)
  }, [recovery])

  async function handleCreate(e: React.FormEvent) {
    e.preventDefault()
    if (!name.trim() || passphraseStrength(pass) < 1 || pass !== pass2 || busy) return
    setBusy(true)
    setError('')
    try {
      const res = await window.escriba.vault.create(name.trim(), pass)
      setPass('')
      setPass2('')
      setRecovery(res.recoveryCode)
    } catch (err) {
      setError(errorMessage(err))
    } finally {
      setBusy(false)
    }
  }

  async function handleUnlock(e: React.FormEvent) {
    e.preventDefault()
    if (!pass || busy) return
    setBusy(true)
    setError('')
    try {
      await window.escriba.vault.unlock(pass)
      setPass('')
      onUnlocked()
    } catch (err) {
      setError(errorMessage(err))
      setPass('')
      passRef.current?.focus()
    } finally {
      setBusy(false)
    }
  }

  async function handleRecover(e: React.FormEvent) {
    e.preventDefault()
    if (!code.trim() || passphraseStrength(pass) < 1 || busy) return
    setBusy(true)
    setError('')
    try {
      await window.escriba.vault.recover(code.trim(), pass)
      setCode('')
      setPass('')
      onUnlocked()
    } catch (err) {
      setError(errorMessage(err))
    } finally {
      setBusy(false)
    }
  }

  return (
    <div className="escriba-gate" data-testid="escriba-vault-gate">
      <div className="drag fixed inset-x-0 top-0 h-10" />
      <div className="escriba-gate-card">
        <div className="escriba-gate-brand">
          <LogoMark />
          <span>Escriba</span>
        </div>

        {recovery ? (
          <div className="escriba-stack">
            <h1>Tu código de recuperación</h1>
            <p className="escriba-muted">
              Guardá este código en un lugar seguro. Lo vas a necesitar si olvidás tu contraseña o cambiás de equipo.
            </p>
            <div className="escriba-recovery-code" data-testid="escriba-recovery-code">{recovery}</div>
            <button
              type="button"
              className="escriba-btn escriba-btn-ghost"
              onClick={() => {
                void navigator.clipboard?.writeText(recovery).then(() => setCopied(true)).catch(() => {})
              }}
            >
              {copied ? 'Código copiado' : 'Copiar código'}
            </button>
            <label className="escriba-check">
              <input type="checkbox" checked={savedCode} onChange={(e) => setSavedCode(e.target.checked)} />
              <span>Lo guardé en un lugar seguro</span>
            </label>
            <button
              type="button"
              className="escriba-btn escriba-btn-primary"
              disabled={!savedCode}
              data-testid="escriba-recovery-continue"
              onClick={onUnlocked}
            >
              Empezar
            </button>
          </div>
        ) : mode === 'create' ? (
          <form onSubmit={handleCreate} className="escriba-stack">
            <h1>Creá tu bóveda privada</h1>
            <p className="escriba-muted">
              Tus transcripciones, notas y grabaciones quedan cifradas en tu equipo con tu contraseña.
            </p>
            <label className="escriba-field">
              <span>Tu nombre</span>
              <input
                autoFocus
                value={name}
                onChange={(e) => setName(e.target.value)}
                placeholder="Ej.: Laura Ruiz"
                data-testid="escriba-create-name"
              />
            </label>
            <label className="escriba-field">
              <span>Contraseña</span>
              <input
                type="password"
                aria-describedby={reqsId}
                value={pass}
                onChange={(e) => setPass(e.target.value)}
                autoComplete="new-password"
                data-testid="escriba-create-pass"
              />
              <ul className="escriba-reqs" id={reqsId}>
                <li className={pass.length >= 10 ? 'met' : ''}>Al menos 10 caracteres</li>
                <li className={passphraseStrength(pass) >= 2 ? 'met' : ''}>Recomendado: frase larga difícil de adivinar</li>
              </ul>
            </label>
            <label className="escriba-field">
              <span>Repetir contraseña</span>
              <input
                type="password"
                value={pass2}
                onChange={(e) => setPass2(e.target.value)}
                autoComplete="new-password"
                data-testid="escriba-create-pass2"
              />
              {pass2 && pass2 !== pass && <small className="escriba-error-inline">Las contraseñas no coinciden</small>}
            </label>
            {error && <div className="escriba-alert" role="alert">{error}</div>}
            <button
              type="submit"
              className="escriba-btn escriba-btn-primary"
              disabled={!name.trim() || passphraseStrength(pass) < 1 || pass !== pass2 || busy}
              data-testid="escriba-create-submit"
            >
              {busy ? 'Protegiendo la bóveda…' : 'Crear bóveda'}
            </button>
          </form>
        ) : mode === 'unlock' ? (
          <form onSubmit={handleUnlock} className="escriba-stack">
            <h1>Desbloquear bóveda</h1>
            {status.hasLegacy && (
              <div className="escriba-notice" role="status">
                Encontramos tu bóveda anterior de Escriba. Ingresá tu contraseña para continuar con todas tus sesiones intactas.
              </div>
            )}
            <label className="escriba-field">
              <span>Contraseña</span>
              <input
                ref={passRef}
                type="password"
                autoFocus
                value={pass}
                onChange={(e) => { setPass(e.target.value); setError('') }}
                autoComplete="current-password"
                data-testid="escriba-unlock-pass"
              />
            </label>
            {error && <div className="escriba-alert" role="alert">{error}</div>}
            <button
              type="submit"
              className="escriba-btn escriba-btn-primary"
              disabled={!pass || busy}
              data-testid="escriba-unlock-submit"
            >
              {busy ? 'Verificando…' : 'Desbloquear'}
            </button>
            <button
              type="button"
              className="escriba-link"
              onClick={() => { setMode('recover'); setError(''); setPass('') }}
            >
              Usar el código de recuperación
            </button>
          </form>
        ) : (
          <form onSubmit={handleRecover} className="escriba-stack">
            <h1>Recuperar acceso</h1>
            <label className="escriba-field">
              <span>Código de recuperación</span>
              <input
                className="escriba-mono"
                autoFocus
                spellCheck={false}
                autoComplete="off"
                value={code}
                onChange={(e) => { setCode(e.target.value); setError('') }}
                placeholder="XXXXX-XXXXX-XXXXX-XXXXX-XXXXX-XXXXX"
              />
            </label>
            <label className="escriba-field">
              <span>Contraseña nueva</span>
              <input
                type="password"
                aria-describedby={reqsId}
                value={pass}
                onChange={(e) => { setPass(e.target.value); setError('') }}
                autoComplete="new-password"
              />
              <ul className="escriba-reqs" id={reqsId}>
                <li className={pass.length >= 10 ? 'met' : ''}>Al menos 10 caracteres</li>
              </ul>
            </label>
            {error && <div className="escriba-alert" role="alert">{error}</div>}
            <button
              type="submit"
              className="escriba-btn escriba-btn-primary"
              disabled={!code.trim() || passphraseStrength(pass) < 1 || busy}
            >
              {busy ? 'Recuperando…' : 'Recuperar'}
            </button>
            <button
              type="button"
              className="escriba-link"
              onClick={() => { setMode('unlock'); setError(''); setPass('') }}
            >
              Volver
            </button>
          </form>
        )}
      </div>
    </div>
  )
}
