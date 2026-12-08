import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { createElement } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import { describe, expect, it } from 'vitest'
import { capabilities, supportedKinds } from '../../src/shared/platform'
import { firstRunPlan } from '../../src/shared/onboarding'
import { MARK, MARK_TILE } from '../../src/shared/logo'
import { BootScreen, MacLaunch } from '../../src/renderer/src/components/BootScreen'
import { Logo } from '../../src/renderer/src/components/Logo'
import { MeetingReminderSetting } from '../../src/renderer/src/components/MeetingReminderSetting'
import { titleBarOverlay, windowChrome } from '../../src/main/windowChrome'
import { escribaGranolaEnabled } from '../../src/escriba/disabledSurfaces'
import { resolveLegacyEscribaDir, resolveLegacyModelsDir } from '../../src/escriba/legacyPaths'
import { setLanguage, t } from '../../src/shared/i18n'

const ALL_MISSING = {
  mic: 'unknown',
  systemAudio: 'unknown',
  calendar: 'unknown',
  notifications: 'unknown',
  accessibility: 'unknown',
} as const

describe('Escriba disabled surfaces (Calendario y Granola)', () => {
  it('desactiva calendar, calendarLink y granola en macOS y Windows', () => {
    for (const os of ['darwin', 'win32', 'linux']) {
      const caps = capabilities(os)
      expect(caps.calendar).toBe(false)
      expect(caps.calendarLink).toBe(false)
      expect(caps.granola).toBe(false)
      expect(supportedKinds(caps)).not.toContain('calendar')
    }
    expect(escribaGranolaEnabled()).toBe(false)
  })

  it('el onboarding nunca incluye paso de calendario ni de Granola', async () => {
    for (const os of ['darwin', 'win32']) {
      const caps = capabilities(os)
      const plan = await firstRunPlan({
        granola: !!caps.granola,
        ask: true,
        welcomed: false,
        introSeen: false,
        status: ALL_MISSING,
        kinds: supportedKinds(caps),
      })
      expect(plan.granola).toBeUndefined()
      expect(plan.steps.map((s) => s.kind)).not.toContain('calendar')
    }
  })

  it('oculta la opción before-calendar en MeetingReminderSetting cuando calendar está apagado', () => {
    const prev = (globalThis as { window?: unknown }).window
    ;(globalThis as { window?: unknown }).window = { yogurt: { capabilities: capabilities('darwin') } }
    try {
      const html = renderToStaticMarkup(
        createElement(MeetingReminderSetting, {
          value: 'before-calendar',
          onChange: () => {},
          onConnect: () => {},
        }),
      )
      expect(html).not.toContain('before-calendar')
      expect(html).toContain('value="on-call"')
    } finally {
      ;(globalThis as { window?: unknown }).window = prev
    }
  })
})

describe('Escriba paleta dark mode (indice.css) y logo de arranque', () => {
  it('usa los tokens exactos del dark mode de Escriba en theme.css y windowChrome', () => {
    const css = readFileSync(join(import.meta.dirname, '../../src/renderer/src/escriba/theme.css'), 'utf8')
    expect(css).toContain('--bg: #15191d;')
    expect(css).toContain('--card: #1d2227;')
    expect(css).toContain('--control: #252c32;')
    expect(css).toContain('--line: #39434a;')
    expect(css).toContain('--ink: #eaf1f4;')
    expect(css).toContain('--muted: #acbac4;')
    expect(css).toContain('--accent: #b1cfe3;')
    expect(css).toContain('--accent-soft: #2a3b46;')
    expect(css).toContain('--danger: #f2a79c;')
    expect(css).not.toContain('#5fa88f')
    expect(css).not.toContain('#2f6b5a')

    expect(windowChrome('darwin', true).backgroundColor).toBe('#15191d')
    expect(titleBarOverlay(true)).toMatchObject({ color: '#15191d', symbolColor: '#eaf1f4' })
  })

  it('muestra la marca oficial de Escriba (y nunca la de Yogurt) en BootScreen, MacLaunch y Logo', () => {
    const bootHtml = renderToStaticMarkup(createElement(BootScreen))
    expect(bootHtml).toContain('aria-label="Escriba"')
    expect(bootHtml).toContain(MARK_TILE)
    expect(bootHtml).not.toContain('Yogurt')

    const macHtml = renderToStaticMarkup(createElement(MacLaunch, { active: true }))
    expect(macHtml).toContain('aria-label="Escriba"')
    expect(macHtml).not.toContain('Yogurt')

    // MARK no es el blob Glug de Yogurt
    expect(MARK).not.toContain('M61 170')
    const logoHtml = renderToStaticMarkup(createElement(Logo, { size: 28 }))
    expect(logoHtml).toContain('aria-label="Escriba"')
    expect(logoHtml).not.toContain('#bff3e6')
  })

  it('usa textos naturales en español al descargar el modelo de resúmenes y mantiene enhance.ts sin plantillas', () => {
    setLanguage('es')
    const waitCopy = t("Your summary is waiting for Yogurt's AI to download.")
    expect(waitCopy).toBe('Descargando el modelo de resúmenes…')
    expect(waitCopy).not.toContain('espera a que se descargue la IA')
    expect(t('Downloading AI · {percent}', { percent: '21 %' })).toBe('Descargando modelo local · 21 %')

    const enhanceSrc = readFileSync(join(import.meta.dirname, '../../src/main/notes/enhance.ts'), 'utf8')
    expect(enhanceSrc).not.toContain('escriba/templates')
    expect(enhanceSrc).not.toContain('buildEscribaTemplatePrompt')
  })
})

describe('Escriba rutas legacy v0.1.x (Windows LocalAppData vs Roaming)', () => {
  it('en Windows prioriza LOCALAPPDATA\\com.fischmati.escriba sobre APPDATA (Roaming) para bóveda y modelos', () => {
    const localBase = '/fake-win/Users/Farid/AppData/Local'
    const roamingBase = '/fake-win/Users/Farid/AppData/Roaming'
    const env = { LOCALAPPDATA: localBase, APPDATA: roamingBase }
    const existing = new Set([
      join(localBase, 'com.fischmati.escriba', 'vault.db'),
      join(localBase, 'com.fischmati.escriba', 'models'),
      join(roamingBase, 'com.fischmati.escriba', 'vault.db'),
    ])
    const exists = (p: string) => existing.has(p)

    expect(
      resolveLegacyEscribaDir({ platform: 'win32', env, appData: roamingBase, marker: 'vault.db', exists }),
    ).toBe(join(localBase, 'com.fischmati.escriba'))

    expect(
      resolveLegacyModelsDir({ platform: 'win32', env, appData: roamingBase, exists }),
    ).toBe(join(localBase, 'com.fischmati.escriba', 'models'))
  })

  it('en Windows usa APPDATA (Roaming) solo como fallback si vault.db o models existen ahí y no en Local', () => {
    const localBase = '/fake-win/Users/Farid/AppData/Local'
    const roamingBase = '/fake-win/Users/Farid/AppData/Roaming'
    const env = { LOCALAPPDATA: localBase, APPDATA: roamingBase }
    const existing = new Set([
      join(roamingBase, 'com.fischmati.escriba', 'vault.db'),
      join(roamingBase, 'com.fischmati.escriba', 'models'),
    ])
    const exists = (p: string) => existing.has(p)

    expect(
      resolveLegacyEscribaDir({ platform: 'win32', env, appData: roamingBase, marker: 'vault.db', exists }),
    ).toBe(join(roamingBase, 'com.fischmati.escriba'))

    expect(
      resolveLegacyModelsDir({ platform: 'win32', env, appData: roamingBase, exists }),
    ).toBe(join(roamingBase, 'com.fischmati.escriba', 'models'))
  })

  it('en Windows sin archivos previos devuelve LOCALAPPDATA como destino preferido y en macOS mantiene Application Support', () => {
    const localBase = '/fake-win/Users/Farid/AppData/Local'
    const roamingBase = '/fake-win/Users/Farid/AppData/Roaming'
    const env = { LOCALAPPDATA: localBase, APPDATA: roamingBase }
    const never = () => false

    expect(
      resolveLegacyEscribaDir({ platform: 'win32', env, appData: roamingBase, marker: 'vault.db', exists: never }),
    ).toBe(join(localBase, 'com.fischmati.escriba'))

    expect(
      resolveLegacyEscribaDir({ platform: 'darwin', env: {}, home: '/Users/matias', exists: never }),
    ).toBe('/Users/matias/Library/Application Support/com.fischmati.escriba')
  })
})
