import { app, BrowserWindow, ipcMain } from 'electron'
import { join } from 'node:path'
import { isFake, userDataDir } from '../main/paths'
import { relaunchOptions, stripAppImageEnv } from '../main/relaunch'
import { loadEscribaBridge, type EscribaNativeBridge, type VaultProfile, type VaultStatusInfo } from './bridge'
import { openVaultDatabase } from './encryptedDb'
import { resolveLegacyEscribaDir } from './legacyPaths'
import type { DbFactory } from '../main/store'

const DEFAULT_AUTOLOCK_MS = 15 * 60_000

export type GateStatus = VaultStatusInfo & {
  gateBypassed: boolean
  ready: boolean
}

export function legacyEscribaDir(): string {
  return (
    resolveLegacyEscribaDir({ appData: app.getPath('appData'), marker: 'vault.db' }) ??
    join(app.getPath('appData'), 'com.fischmati.escriba')
  )
}

export function isVaultGateBypassed(): boolean {
  return isFake() && process.env.ESCRIBA_TEST_VAULT_GATE !== '1'
}

export type VaultGateController = {
  /** Bloquea el arranque antes de `openStore(...)` hasta que el usuario cree/desbloquee la bóveda. */
  waitForUnlock(opts: { ensureWindow: () => void }): Promise<void>
  /** Marca que `store` y los handlers de Yogurt ya están listos y avisa a la UI. */
  markReady(): void
  /** Factory SQLCipher (clave derivada en Rust) o `undefined` solo en modo fake sin gate. */
  dbFactory(): DbFactory | undefined
  /** Registra el cierre ordenado al bloquear (detener grabación, cifrar audio, cerrar DB, zeroize). */
  setLockTeardown(fn: () => Promise<void>, isRecording: () => boolean): void
  /** Ejecuta bloqueo inmediato (manual o por inactividad). */
  lockNow(): Promise<boolean>
  /** Reinicia el contador de auto-bloqueo por actividad del usuario. */
  touch(): void
  /** Indica si la bóveda real está abierta (false en fake mode sin gate). */
  isVaultActive(): boolean
}

export function createVaultGate(
  bridgeLoader: () => EscribaNativeBridge = loadEscribaBridge,
): VaultGateController {
  const bypassed = isVaultGateBypassed()
  let ready = bypassed
  let unlocked = bypassed
  let resolveUnlock: (() => void) | undefined
  let lockTeardown: (() => Promise<void>) | undefined
  let recordingCheck: () => boolean = () => false
  let locking = false
  let lastActivity = Date.now()
  let autoLockTimer: NodeJS.Timeout | undefined

  const autoLockMs = (): number => {
    const raw = Number(process.env.ESCRIBA_AUTOLOCK_MS)
    return Number.isFinite(raw) && raw > 0 ? raw : DEFAULT_AUTOLOCK_MS
  }

  const broadcast = (channel: string, payload?: unknown) => {
    for (const w of BrowserWindow.getAllWindows()) {
      if (!w.isDestroyed()) w.webContents.send(channel, payload)
    }
  }

  const getStatus = (): GateStatus => {
    if (bypassed) {
      return {
        exists: true,
        unlocked: true,
        hasLegacy: false,
        legacyPath: null,
        displayName: 'Escriba',
        identityFingerprint: null,
        gateBypassed: true,
        ready: true,
      }
    }
    const st = bridgeLoader().vaultStatus(userDataDir(), legacyEscribaDir())
    return {
      ...st,
      gateBypassed: false,
      ready,
    }
  }

  const startAutoLockWatch = () => {
    if (bypassed || autoLockTimer) return
    autoLockTimer = setInterval(() => {
      if (!unlocked || locking) return
      if (recordingCheck()) {
        lastActivity = Date.now()
        return
      }
      if (Date.now() - lastActivity >= autoLockMs()) {
        console.info('ESCRIBA VAULT', 'auto-bloqueo por inactividad')
        void lockNow()
      }
    }, 15_000)
    autoLockTimer.unref?.()
  }

  const lockNow = async (): Promise<boolean> => {
    if (bypassed || !unlocked || locking) return false
    locking = true
    if (autoLockTimer) {
      clearInterval(autoLockTimer)
      autoLockTimer = undefined
    }
    try {
      await lockTeardown?.()
    } catch (err) {
      console.error('ESCRIBA VAULT teardown al bloquear falló', err)
    }
    try {
      bridgeLoader().vaultLock()
    } catch (err) {
      console.error('ESCRIBA VAULT vaultLock falló', err)
    }
    unlocked = false
    ready = false
    broadcast('escriba:vault:locked', getStatus())
    if (process.env.ESCRIBA_TEST_VAULT_GATE !== '1') {
      stripAppImageEnv()
      app.relaunch(relaunchOptions(process.platform, app.isPackaged, process.execPath, process.env.APPIMAGE))
      app.exit(0)
    }
    locking = false
    return true
  }

  const registerIpc = () => {
    ipcMain.handle('escriba:vault:status', () => getStatus())
    ipcMain.handle('escriba:vault:touch', () => {
      lastActivity = Date.now()
    })
    ipcMain.handle('escriba:vault:create', async (_e, args: { displayName: string; passphrase: string }) => {
      const bridge = bridgeLoader()
      const res = await bridge.vaultCreate(userDataDir(), args.displayName, args.passphrase)
      unlocked = true
      lastActivity = Date.now()
      startAutoLockWatch()
      resolveUnlock?.()
      resolveUnlock = undefined
      return res
    })
    ipcMain.handle('escriba:vault:unlock', async (_e, args: { passphrase: string }): Promise<{ profile: VaultProfile; adoptedLegacy: boolean }> => {
      const bridge = bridgeLoader()
      const res = await bridge.vaultUnlock(userDataDir(), args.passphrase, legacyEscribaDir())
      unlocked = true
      lastActivity = Date.now()
      startAutoLockWatch()
      resolveUnlock?.()
      resolveUnlock = undefined
      return res
    })
    ipcMain.handle('escriba:vault:recover', async (_e, args: { recoveryCode: string; newPassphrase: string }): Promise<VaultProfile> => {
      const bridge = bridgeLoader()
      const profile = await bridge.vaultRecover(userDataDir(), args.recoveryCode, args.newPassphrase, legacyEscribaDir())
      unlocked = true
      lastActivity = Date.now()
      startAutoLockWatch()
      resolveUnlock?.()
      resolveUnlock = undefined
      return profile
    })
    ipcMain.handle('escriba:vault:change-passphrase', async (_e, args: { currentPassphrase: string; newPassphrase: string }) => {
      await bridgeLoader().vaultChangePassphrase(args.currentPassphrase, args.newPassphrase)
      lastActivity = Date.now()
      return true
    })
    ipcMain.handle('escriba:vault:lock', () => lockNow())
  }

  registerIpc()

  return {
    async waitForUnlock({ ensureWindow }) {
      if (bypassed) return
      const st = getStatus()
      if (st.unlocked) {
        unlocked = true
        startAutoLockWatch()
        return
      }
      const gatePromise = new Promise<void>((resolve) => {
        resolveUnlock = resolve
      })
      ensureWindow()
      await gatePromise
    },
    markReady() {
      ready = true
      broadcast('escriba:vault:ready', getStatus())
    },
    dbFactory() {
      if (bypassed) return undefined
      return (file: string) => openVaultDatabase(file)
    },
    setLockTeardown(fn, isRecording) {
      lockTeardown = fn
      recordingCheck = isRecording
    },
    lockNow,
    touch() {
      lastActivity = Date.now()
    },
    isVaultActive() {
      return !bypassed && unlocked
    },
  }
}
