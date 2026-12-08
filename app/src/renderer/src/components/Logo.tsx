import tile from '../../../../build/icons/128x128.png'

/** Marca oficial de Escriba (idéntica a ui.tsx: cuadrado redondeado en acento + 5 barras de onda). */
export function Logo({ size = 28, className = 'text-accent' }: { size?: number; className?: string }) {
  return (
    <svg data-testid="logo" role="img" aria-label="Escriba" width={size} height={size} viewBox="0 0 1024 1024" className={`shrink-0 ${className}`}>
      <rect x="64" y="64" width="896" height="896" rx="200" fill="currentColor" />
      <g fill="var(--escriba-hoja, #1d2227)">
        <rect x="262" y="430" width="64" height="164" rx="32" />
        <rect x="362" y="340" width="64" height="344" rx="32" />
        <rect x="462" y="262" width="64" height="500" rx="32" />
        <rect x="562" y="370" width="64" height="284" rx="32" />
        <rect x="662" y="452" width="64" height="120" rx="32" />
      </g>
    </svg>
  )
}

/** Marca + nombre "Escriba". */
export function Wordmark({ height = 32 }: { height?: number }) {
  return (
    <span data-testid="wordmark" role="img" aria-label="Escriba" style={{ display: 'inline-flex', alignItems: 'center', gap: Math.round(height * 0.3), height }} className="shrink-0">
      <Logo size={height} />
      <span style={{ fontSize: Math.round(height * 0.68), fontWeight: 700, letterSpacing: '-0.02em', lineHeight: 1, color: 'var(--ink)' }}>
        Escriba
      </span>
    </span>
  )
}

/** Ícono de la aplicación para avisos de llamada e ilustraciones. */
export function AppIcon({ className }: { className: string }) {
  return (
    <picture className={className}>
      <source media="(prefers-color-scheme: dark)" srcSet="./prompt-icon-dark.png" />
      <img src={tile} alt="Escriba" className="size-full" />
    </picture>
  )
}
