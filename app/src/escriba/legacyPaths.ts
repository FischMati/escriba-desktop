import { existsSync } from 'node:fs'
import { homedir } from 'node:os'
import { join } from 'node:path'

const LEGACY_APP_ID = 'com.fischmati.escriba'

export type LegacyPathOptions = {
  platform?: NodeJS.Platform
  env?: NodeJS.ProcessEnv
  /** Valor de `app.getPath('appData')` cuando corre dentro de Electron. */
  appData?: string
  home?: string
  /** Archivo o subcarpeta esperada dentro de `com.fischmati.escriba` (p. ej. `vault.db` o `models`). */
  marker?: string
  exists?: (path: string) => boolean
}

/**
 * Resuelve la carpeta de datos de Escriba v0.1.x (`com.fischmati.escriba`).
 *
 * En Tauri v0.1.x (`state.rs::init_paths`), la bóveda y los modelos se guardaban explícitamente
 * en `app.path().app_local_data_dir()` → `%LOCALAPPDATA%\com.fischmati.escriba` en Windows
 * (Local, NO Roaming). En Windows se prioriza `%LOCALAPPDATA%` y se usa `%APPDATA%` (Roaming)
 * únicamente como fallback si el marcador buscado existiera allí.
 */
export function resolveLegacyEscribaDir(opts: LegacyPathOptions = {}): string | undefined {
  const env = opts.env ?? process.env
  if (env.ESCRIBA_LEGACY_DIR) return env.ESCRIBA_LEGACY_DIR

  const platform = opts.platform ?? process.platform
  const exists = opts.exists ?? existsSync
  const marker = opts.marker ?? 'vault.db'
  const home = opts.home ?? homedir()

  if (platform === 'win32') {
    const local = env.LOCALAPPDATA ? join(env.LOCALAPPDATA, LEGACY_APP_ID) : undefined
    const roamingBase = env.APPDATA || opts.appData
    const roaming = roamingBase ? join(roamingBase, LEGACY_APP_ID) : undefined
    if (local && exists(join(local, marker))) return local
    if (roaming && exists(join(roaming, marker))) return roaming
    return local ?? roaming
  }

  if (platform === 'darwin') {
    const base = opts.appData || join(home, 'Library', 'Application Support')
    return join(base, LEGACY_APP_ID)
  }

  const xdgLocal = join(env.XDG_DATA_HOME || join(home, '.local', 'share'), LEGACY_APP_ID)
  if (exists(join(xdgLocal, marker))) return xdgLocal
  const fallback = opts.appData ? join(opts.appData, LEGACY_APP_ID) : undefined
  if (fallback && exists(join(fallback, marker))) return fallback
  return xdgLocal
}

/** Resuelve la carpeta `models/` de Escriba v0.1.x para reutilizar Qwen3-ASR 1.7B sin redescargar ~2.5 GB. */
export function resolveLegacyModelsDir(opts: Omit<LegacyPathOptions, 'marker'> = {}): string | undefined {
  const env = opts.env ?? process.env
  if (env.ESCRIBA_MODELS_DIR) return env.ESCRIBA_MODELS_DIR
  const dir = resolveLegacyEscribaDir({ ...opts, marker: 'models' })
  return dir ? join(dir, 'models') : undefined
}
