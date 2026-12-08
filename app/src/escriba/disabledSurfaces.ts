import { ipcMain } from 'electron'
import type { GranolaStatus } from '../shared/granola'
import type { AutoExportState } from '../shared/types'

/**
 * En Escriba, MCP, Auto-Export en texto plano, Companion LAN y Granola quedan desactivados por defecto
 * para no exponer la bóveda descifrada a procesos externos/red local ni ofrecer importaciones externas.
 * Estos stubs mantienen los canales IPC sin abrir sockets, servidores TCP/Bonjour ni flujos OAuth.
 */
export const escribaMcpEnabled = (): boolean => process.env.ESCRIBA_ENABLE_MCP === '1'
export const escribaCompanionEnabled = (): boolean => process.env.ESCRIBA_ENABLE_COMPANION === '1'
export const escribaAutoExportEnabled = (): boolean => process.env.ESCRIBA_ENABLE_AUTO_EXPORT === '1'
export const escribaGranolaEnabled = (): boolean => process.env.ESCRIBA_ENABLE_GRANOLA === '1'

const DISABLED_AUTO_EXPORT: AutoExportState = {
  on: false,
  folder: null,
  failed: false,
  offerEarlier: false,
  audio: false,
}

const DISABLED_GRANOLA_STATUS: GranolaStatus = {
  source: null,
  connected: false,
  notice: null,
  hasKey: false,
  phase: 'idle',
  recent: [],
  cancelled: false,
  retryAt: null,
  available: null,
  result: null,
  error: null,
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

export function registerDisabledGranolaIpc(): void {
  const status = () => DISABLED_GRANOLA_STATUS
  ipcMain.handle('granola:offer', () => false)
  ipcMain.handle('granola:dismiss', () => {})
  ipcMain.handle('granola:status', status)
  ipcMain.handle('granola:connect', status)
  ipcMain.handle('granola:cancel-connect', status)
  ipcMain.handle('granola:disconnect', status)
  ipcMain.handle('granola:import-connected', status)
  ipcMain.handle('granola:import-csv', status)
  ipcMain.handle('granola:import-api', status)
  ipcMain.handle('granola:preview-api', () => 0)
  ipcMain.handle('granola:remove', status)
  ipcMain.handle('granola:cancel', status)
}
