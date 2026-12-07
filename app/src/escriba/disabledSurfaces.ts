import { ipcMain } from 'electron'
import type { AutoExportState } from '../shared/types'

/**
 * En Escriba, MCP, Auto-Export en texto plano y Companion LAN quedan desactivados por defecto
 * para no exponer la bóveda descifrada a procesos externos ni a la red local.
 * Estos stubs mantienen los canales IPC que consulta la pantalla de Ajustes sin abrir sockets,
 * servidores TCP/Bonjour ni timers de escritura en disco.
 */
export const escribaMcpEnabled = (): boolean => process.env.ESCRIBA_ENABLE_MCP === '1'
export const escribaCompanionEnabled = (): boolean => process.env.ESCRIBA_ENABLE_COMPANION === '1'
export const escribaAutoExportEnabled = (): boolean => process.env.ESCRIBA_ENABLE_AUTO_EXPORT === '1'

const DISABLED_AUTO_EXPORT: AutoExportState = {
  on: false,
  folder: null,
  failed: false,
  offerEarlier: false,
  audio: false,
}

export function registerDisabledMcpIpc(): void {
  const status = () => ({ enabled: false, changes: false, clients: [] as string[], command: '' })
  ipcMain.handle('mcp:status', status)
  ipcMain.handle('mcp:set', status)
  ipcMain.handle('mcp:set-changes', status)
}

export function registerDisabledAutoExportIpc(): void {
  ipcMain.handle('auto-export:get', () => DISABLED_AUTO_EXPORT)
  ipcMain.handle('auto-export:set', () => DISABLED_AUTO_EXPORT)
  ipcMain.handle('auto-export:audio', () => DISABLED_AUTO_EXPORT)
  ipcMain.handle('auto-export:choose', () => DISABLED_AUTO_EXPORT)
  ipcMain.handle('auto-export:open', () => {})
  ipcMain.handle('auto-export:earlier', () => ({ saved: 0, failed: false }))
}
