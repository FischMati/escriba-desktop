import { BrowserWindow, ipcMain, Notification, screen, nativeTheme } from 'electron'
import { join } from 'node:path'
import type { Prompt } from './detect'
import type { Meeting } from './store'
import type { CalEvent } from './calendar'
import type { PromptAction, PromptView } from '../shared/types'
import { t } from '../shared/i18n'
import { floatingType, floatOverFullScreen } from './float'
import { activeMeeting, onMeetingStop } from './meeting'

const BACKGROUND = process.env.YOGURT_BACKGROUND === '1'
const ACTIONS: readonly string[] = ['join-record', 'take-notes', 'close', 'stop', 'keep-going'] satisfies PromptAction[]

/** the card at the top right: small, frameless, on top of everything, appears without taking focus from what the person is doing */
function createCard(kind: PromptView['kind'], os = 'darwin'): BrowserWindow {
  const { workArea } = screen.getPrimaryDisplay()
  const width = kind === 'reminder' ? 520 : 381, height = 60
  const background = () => nativeTheme.shouldUseDarkColors ? '#1d2227' : '#fdfdfb'
  // A Mac: the Take notes card is a non-activating panel like the widget, so clicking it (its X included) never makes
  // Yogurt the active app and brings its window forward. The stop card takes keyboard focus, so it stays a plain window.
  const type = floatingType(os, kind !== 'stop' ? 'panel' : undefined, kind === 'stop')
  const w = new BrowserWindow({
    ...(type ? { type } : {}),
    width, height, x: workArea.x + workArea.width - width - 16, y: workArea.y + 12,
    frame: false, resizable: false, movable: false, minimizable: false, maximizable: false, fullscreenable: false,
    skipTaskbar: true, focusable: kind === 'stop', acceptFirstMouse: true, show: false, hasShadow: true, roundedCorners: true,
    backgroundColor: background(),
    webPreferences: { preload: join(__dirname, '../preload/index.cjs'), sandbox: false, backgroundThrottling: false },
  })
  const appearance = () => { if (!w.isDestroyed()) w.setBackgroundColor(background()) }
  nativeTheme.on('updated', appearance)
  w.once('closed', () => nativeTheme.removeListener('updated', appearance))
  floatOverFullScreen(w)
  if (process.env.ELECTRON_RENDERER_URL) void w.loadURL(`${process.env.ELECTRON_RENDERER_URL}#prompt`)
  else void w.loadFile(join(__dirname, '../renderer/index.html'), { hash: 'prompt' })
  return w
}

/**
 * One floating card for reminders, "Take notes?" and "Stop recording?".
 * Main decides what the buttons mean; this only shows the card and passes the click on.
 */
export function createPrompts(d: {
  /** Call prompts and call-ended notices can also notify while Yogurt is away; reminders use only the card. */
  windowVisible(): boolean
  takeNotes(p: Prompt): void
  stop(meetingId: string): void
  dismissed(key: string): void
  keepGoing(): void
  dismissStop(): void
  /** show a meeting's note (clicking "Call ended") */
  open(meetingId: string): void
  /** the computer the card is made for (a tool window off a Mac) */
  os?: string
}) {
  let card: BrowserWindow | undefined
  let view: PromptView | null = null
  let prompt: Prompt | null = null
  let joinRecord: (() => void) | null = null
  /** the system notification said with the card, while nothing of Yogurt is on screen; kept so its click still arrives */
  let notice: { title: string; body: string; click: () => void; n?: Notification } | null = null

  const close = () => {
    view = null; prompt = null; joinRecord = null
    if (card && !card.isDestroyed()) card.destroy()
    card = undefined
    notice?.n?.close(); notice = null
  }
  onMeetingStop((m) => {
    if (view?.kind === 'stop' && view.meetingId === m.id) close()
  })
  /** a button on the card, or a click on its notification (the card's yes: take notes, or stop) */
  const act = (action: PromptAction) => {
    const v = view, p = prompt, join = joinRecord
    if (!v || action !== 'close' && !(v.kind === 'reminder' ? action === 'join-record'
      : v.kind === 'start' ? action === 'take-notes' : action === 'stop' || action === 'keep-going')) return
    close()
    if (v.kind === 'reminder') {
      if (action === 'join-record') join?.()
    } else if (v.kind === 'start') {
      if (action === 'take-notes' && p) d.takeNotes(p)
      else d.dismissed(v.key)
    } else if (activeMeeting()?.id === v.meetingId) {
      if (action === 'stop') d.stop(v.meetingId)
      else if (action === 'close') d.dismissStop()
      else if (action === 'keep-going') d.keepGoing()
    }
  }
  const show = (v: PromptView) => {
    const handoff = view?.kind === 'reminder' && v.kind === 'start' && card && !card.isDestroyed()
    view = v
    if (handoff) card!.webContents.send('prompt:state', v)
    else {
      if (card && !card.isDestroyed()) card.destroy()
      const next = card = createCard(v.kind, d.os)
      next.on('closed', () => { if (card === next) card = undefined })
      // hidden in tests so no window pops up; the page still runs
      if (!BACKGROUND) next.once('ready-to-show', () => { if (!next.isDestroyed()) next.showInactive() })
    }
    notice?.n?.close(); notice = null
    if (v.kind !== 'reminder' && !handoff && !d.windowVisible()) {
      const title = v.kind === 'start' ? t('Take notes?') : t('Stop recording?')
      const body = v.title || (v.kind === 'start' && v.app ? t('{app} call', { app: v.app }) : '')
      // clicking it says yes, for this card only (a newer card has its own)
      const mine = v
      const click = () => { if (view === mine) act(mine.kind === 'start' ? 'take-notes' : 'stop') }
      notice = { title, body, click }
      // test runs show none: the click is made through the fake hooks
      if (!BACKGROUND && Notification.isSupported()) {
        const n = new Notification({ title, body, silent: true })
        n.on('click', click)
        n.show()
        notice.n = n
      }
    }
  }

  ipcMain.handle('prompt:state', () => view)
  ipcMain.handle('prompt:act', (_e, action: unknown) => { if (ACTIONS.includes(action as PromptAction)) act(action as PromptAction) })

  const offer = (p: Prompt) => {
    if (view?.kind === 'start' && view.key === p.key) return
    prompt = p; joinRecord = null
    show({ kind: 'start', key: p.key, app: p.app, title: p.title })
  }
  return {
    remind(event: CalEvent, accept: () => void) {
      const reminder: PromptView = { kind: 'reminder', key: `${event.id}:${event.start}`, title: event.title, start: event.start, end: event.end }
      prompt = null; joinRecord = accept; show(reminder)
      return (call?: Prompt) => {
        if (view !== reminder) return
        if (call) offer(call)
        else close()
      }
    },
    offer,
    askStop(m: Meeting) { prompt = null; show({ kind: 'stop', meetingId: m.id, title: m.title }) },
    hide: close,
    /** the recording stopped by itself because the call ended: no card, a notification while Yogurt is away; clicking it opens the note to resume */
    stopped(m: Meeting) {
      close()
      if (d.windowVisible()) return
      const title = t('Recording stopped when the call ended.'), body = m.title
      const click = () => {
        if (notice?.click !== click) return
        close()
        d.open(m.id)
      }
      notice = { title, body, click }
      if (!BACKGROUND && Notification.isSupported()) {
        const n = new Notification({ title, body, silent: true })
        n.on('click', click)
        n.show()
        notice.n = n
      }
    },
    /** for tests: the notification shown with the card (null: none), and a click on it */
    notice: () => (notice ? { title: notice.title, body: notice.body } : null),
    clickNotice: () => notice?.click(),
  }
}
