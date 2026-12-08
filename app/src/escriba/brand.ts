/**
 * Reemplaza menciones visibles de la marca upstream ("Yogurt") por "Escriba" en runtime
 * sin modificar los 32 archivos de locales JSON de Yogurt (cero conflictos en merges).
 */
export function brandText(text: string): string {
  return text.replace(/\bYogurt\b/g, 'Escriba')
}
