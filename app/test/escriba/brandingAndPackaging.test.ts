import { existsSync, readFileSync } from 'node:fs'
import { join } from 'node:path'
import { afterEach, describe, expect, it } from 'vitest'
import { brandText } from '../../src/escriba/brand'
import { setLanguage, t } from '../../src/shared/i18n'

afterEach(() => setLanguage('en'))

describe('Fase 4: Rebranding Escriba, español por defecto, limpieza y empaquetado', () => {
  it('reemplaza menciones visibles de Yogurt por Escriba sin tocar los archivos de locales upstream', () => {
    expect(brandText('Abrir Yogurt')).toBe('Abrir Escriba')
    setLanguage('es')
    expect(t('Open Yogurt')).toBe('Abrir Escriba')
    expect(t('Ask Yogurt')).toBe('Preguntar a Escriba')
    expect(t('In Microphone, find Yogurt and turn it on.')).toContain('Escriba')
    expect(t('In Microphone, find Yogurt and turn it on.')).not.toContain('Yogurt')
  })

  it('mantiene atribución MIT de FrigadeHQ/yogurt en LICENSE y Credits.html', () => {
    const license = readFileSync(join(__dirname, '../../../LICENSE'), 'utf8')
    expect(license).toContain('MIT License')
    const credits = readFileSync(join(__dirname, '../../resources/about/Credits.html'), 'utf8')
    expect(credits).toContain('Escriba')
    expect(credits).toContain('FrigadeHQ/yogurt')
    expect(credits).toContain('MIT')
  })

  it('electron-builder.yml y package.json configuran Escriba sin sherpa-onnx y protegen datos del usuario', () => {
    const pkg = JSON.parse(readFileSync(join(__dirname, '../../package.json'), 'utf8'))
    expect(pkg.productName).toBe('Escriba')
    expect(pkg.dependencies['sherpa-onnx-node']).toBeUndefined()

    const builder = readFileSync(join(__dirname, '../../electron-builder.yml'), 'utf8')
    expect(builder).toContain('appId: com.fischmati.escriba')
    expect(builder).toContain('productName: Escriba')
    expect(builder).toContain('deleteAppDataOnUninstall: false')
    expect(builder).toContain('artifactName: Escriba-mac-${arch}.${ext}')
    expect(builder).toContain('artifactName: Escriba_${version}_x64-setup.${ext}')
    expect(builder).not.toContain('sherpa-onnx')
    expect(existsSync(join(__dirname, '../../build/icon.icns'))).toBe(true)
    expect(existsSync(join(__dirname, '../../build/icon.ico'))).toBe(true)
    expect(existsSync(join(__dirname, '../../build/icon.png'))).toBe(true)

    const workflow = readFileSync(join(__dirname, '../../../.github/workflows/escriba-release.yml'), 'utf8')
    expect(workflow).toContain('node-version: 24')
    expect(workflow).not.toContain('node-version: 22')
    expect(workflow).toContain('jakoch/install-vulkan-sdk-action')
    expect(workflow).toContain('ilammy/msvc-dev-cmd')
    expect(workflow).toContain('strawberryperl')
    expect(workflow).toContain('nasm')
    expect(workflow).toContain('LIBCLANG_PATH')
    expect(workflow).toContain('ggml-portable.cmake')
    expect(workflow).toContain('vulkan-1.dll')
    expect(existsSync(join(__dirname, '../../../ci/ggml-portable.cmake'))).toBe(true)
  })
})
