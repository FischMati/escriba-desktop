import type { EscribaApi } from '../../../escriba/preload'

declare global {
  interface Window {
    escriba: EscribaApi
  }
}

export {}
