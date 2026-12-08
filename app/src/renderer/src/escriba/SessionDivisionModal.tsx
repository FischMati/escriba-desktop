import { useCallback, useEffect, useState } from 'react'
import type { EscribaDivisionInfo } from '../../../escriba/preload'

function fmtTs(ms: number): string {
  const s = Math.floor(ms / 1000)
  const h = Math.floor(s / 3600)
  const m = Math.floor((s % 3600) / 60)
  const sec = s % 60
  return h > 0
    ? `${h}:${String(m).padStart(2, '0')}:${String(sec).padStart(2, '0')}`
    : `${String(m).padStart(2, '0')}:${String(sec).padStart(2, '0')}`
}

function fmtGap(ms: number): string {
  const mins = Math.floor(ms / 60_000)
  const hours = Math.floor(mins / 60)
  if (hours >= 24) return `${Math.floor(hours / 24)} día(s)`
  if (hours > 0) return `${hours} h ${mins % 60} min`
  return `${mins} min`
}

function cleanError(err: unknown): string {
  const raw = err instanceof Error ? err.message : String(err)
  return raw.replace(/^Error invoking remote method '[^']+':\s*(Error:\s*)?/i, '')
}

export function SessionDivisionModal({
  meetingId,
  onClose,
  onSplitDone,
}: {
  meetingId: string
  onClose: () => void
  onSplitDone: (childId: string) => void
}) {
  const [info, setInfo] = useState<EscribaDivisionInfo | null>(null)
  const [selectedSeq, setSelectedSeq] = useState<number | null>(null)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState('')
  const [notice, setNotice] = useState('')

  const load = useCallback(async () => {
    try {
      const data = await window.escriba.division.info(meetingId)
      setInfo(data)
    } catch (err) {
      setError(cleanError(err))
    }
  }, [meetingId])

  useEffect(() => {
    void load()
  }, [load])

  const suggested = new Map<number, number>()
  if (info) {
    const dismissed = new Set(info.dismissed)
    for (let i = 1; i < info.segments.length; i++) {
      const next = info.segments[i]
      const prev = info.segments[i - 1]
      const gap = Math.max(next.startMs - prev.endMs, info.resumes[next.seq] ?? 0)
      if (gap >= info.thresholdMs && !dismissed.has(next.seq)) {
        suggested.set(next.seq, gap)
      }
    }
  }

  async function confirmSplit() {
    if (selectedSeq === null || !info || busy) return
    setBusy(true)
    setError('')
    try {
      if (!info.mine) {
        await window.escriba.division.requestSplit(meetingId, selectedSeq)
        setNotice('Solicitud de división enviada. Se aplicará cuando ambos equipos sincronicen.')
        setSelectedSeq(null)
        await load()
      } else {
        const childId = await window.escriba.division.split(meetingId, selectedSeq, false)
        onSplitDone(childId)
      }
    } catch (err) {
      setError(cleanError(err))
    } finally {
      setBusy(false)
    }
  }

  async function dismiss(seq: number) {
    try {
      await window.escriba.division.dismissSplit(meetingId, seq)
      await load()
    } catch (err) {
      setError(cleanError(err))
    }
  }

  return (
    <div className="escriba-modal-backdrop" onClick={onClose}>
      <div className="escriba-modal escriba-stack" data-testid="escriba-division-modal" onClick={(e) => e.stopPropagation()}>
        <div className="escriba-row between">
          <h2>Dividir sesión</h2>
          <button type="button" className="escriba-btn escriba-btn-ghost escriba-btn-sm" onClick={onClose}>Cerrar</button>
        </div>

        <p className="escriba-muted">
          Elegí el fragmento donde empieza la segunda sesión. Las notas anteriores quedan en la primera sesión y el corte queda firmado criptográficamente (Ed25519).
        </p>

        {info?.pendingSplitRequest && (
          <div className="escriba-notice" role="status">
            Solicitud pendiente en #{info.pendingSplitRequest.seq} ({info.pendingSplitRequest.status}).
          </div>
        )}

        {error && <div className="escriba-alert" role="alert">{error}</div>}
        {notice && <div className="escriba-notice" role="status">{notice}</div>}

        {!info ? (
          <p className="escriba-muted">Cargando transcripción…</p>
        ) : info.segments.length < 2 ? (
          <p className="escriba-muted">Hacen falta al menos 2 fragmentos para dividir la sesión.</p>
        ) : (
          <div className="escriba-stack" style={{ maxHeight: '46vh', overflowY: 'auto' }}>
            {info.segments.map((seg, idx) => {
              const gap = suggested.get(seg.seq)
              const isSelected = selectedSeq === seg.seq
              return (
                <div key={seg.seq} className="escriba-stack" style={{ gap: 6 }}>
                  {gap !== undefined && (
                    <div className="escriba-notice escriba-row between">
                      <span>Pausa de {fmtGap(gap)}. ¿Es otra sesión?</span>
                      <div className="escriba-row">
                        <button type="button" className="escriba-btn escriba-btn-primary escriba-btn-sm" onClick={() => setSelectedSeq(seg.seq)}>
                          Elegir este corte
                        </button>
                        <button type="button" className="escriba-btn escriba-btn-ghost escriba-btn-sm" onClick={() => void dismiss(seg.seq)}>
                          Ignorar
                        </button>
                      </div>
                    </div>
                  )}
                  <div
                    className="escriba-list-item escriba-row between"
                    style={isSelected ? { borderColor: 'var(--escriba-sello)', background: 'var(--escriba-sello-tenue)' } : undefined}
                  >
                    <div style={{ flex: 1 }}>
                      <span className="escriba-mono escriba-muted" style={{ marginRight: 8 }}>[{fmtTs(seg.startMs)}]</span>
                      <span>{seg.text}</span>
                    </div>
                    {idx > 0 && (
                      <button
                        type="button"
                        className={`escriba-btn escriba-btn-sm ${isSelected ? 'escriba-btn-primary' : 'escriba-btn-ghost'}`}
                        onClick={() => setSelectedSeq(seg.seq)}
                      >
                        {isSelected ? 'Corte elegido' : 'Cortar acá'}
                      </button>
                    )}
                  </div>
                </div>
              )
            })}
          </div>
        )}

        {selectedSeq !== null && (
          <div className="escriba-row between">
            <span className="escriba-muted">La nueva sesión empezará en el fragmento #{selectedSeq}.</span>
            <div className="escriba-row">
              <button type="button" className="escriba-btn escriba-btn-ghost escriba-btn-sm" disabled={busy} onClick={() => setSelectedSeq(null)}>
                Cancelar
              </button>
              <button type="button" className="escriba-btn escriba-btn-primary escriba-btn-sm" disabled={busy} onClick={() => void confirmSplit()}>
                {busy ? 'Dividiendo…' : info?.mine ? 'Confirmar división' : 'Solicitar división'}
              </button>
            </div>
          </div>
        )}
      </div>
    </div>
  )
}
