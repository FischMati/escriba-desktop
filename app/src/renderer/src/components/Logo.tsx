import tile from '../../../../build/icons/128x128.png'

/** Marca de Escriba (ondas de voz + candado de bóveda). */
export function Logo({ size = 28, className = 'text-accent' }: { size?: number; className?: string }) {
  return (
    <svg data-testid="logo" role="img" aria-label="Escriba" width={size} height={size} viewBox="0 0 1024 1024" className={`shrink-0 ${className}`}>
      <rect x="64" y="64" width="896" height="896" rx="200" fill="currentColor" />
      <g fill="#f4fbf9">
        <rect x="262" y="430" width="64" height="164" rx="32" />
        <rect x="362" y="340" width="64" height="344" rx="32" />
        <rect x="462" y="262" width="64" height="500" rx="32" opacity=".95" />
        <rect x="562" y="370" width="64" height="284" rx="32" />
        <rect x="662" y="452" width="64" height="120" rx="32" />
      </g>
      <path d="M694 690h64a26 26 0 0 1 26 26v84a26 26 0 0 1-26 26h-64a26 26 0 0 1-26-26v-84a26 26 0 0 1 26-26zm32-74a52 52 0 0 1 52 52v22h-26v-22a26 26 0 0 0-52 0v22h-26v-22a52 52 0 0 1 52-52z" fill="#bff3e6" />
    </svg>
  )
}

/** Marca + nombre "Escriba". */
export function Wordmark({ height = 32 }: { height?: number }) {
  return (
    <span data-testid="wordmark" role="img" aria-label="Escriba" style={{ display: 'inline-flex', alignItems: 'center', gap: Math.round(height * 0.3), height }} className="shrink-0">
      <Logo size={height} />
      <span style={{ fontSize: Math.round(height * 0.68), fontWeight: 700, letterSpacing: '-0.02em', lineHeight: 1 }} className="text-[#1a1f1d] dark:text-[#e8ecea]">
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
