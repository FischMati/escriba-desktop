import { _electron as electron, expect, test } from '@playwright/test'
import { existsSync, mkdtempSync, readFileSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'

const main = join(import.meta.dirname, '../out/main/index.js')

test('Vault Gate bloquea arranque antes de abrir SQLCipher, cifra yogurt.db y permite bloquear', async () => {
  const userData = mkdtempSync(join(tmpdir(), 'escriba-gate-e2e-'))
  const legacyDir = mkdtempSync(join(tmpdir(), 'escriba-legacy-empty-'))
  const app = await electron.launch({
    args: [main],
    env: {
      ...process.env,
      YOGURT_FAKE: '1',
      YOGURT_USER_DATA: userData,
      ESCRIBA_TEST_VAULT_GATE: '1',
      ESCRIBA_TEST_DEVICE_SECRET: 'e2e-vault-gate-secret',
      ESCRIBA_FAST_KDF_FOR_TESTS: '1',
      ESCRIBA_LEGACY_DIR: legacyDir,
    },
  })
  try {
    const page = await app.firstWindow()
    await expect(page.getByTestId('escriba-vault-gate')).toBeVisible()
    // Antes de desbloquear, yogurt.db NO debe haberse abierto ni creado todavía.
    expect(existsSync(join(userData, 'yogurt.db'))).toBe(false)

    await page.getByTestId('escriba-create-name').fill('Farid')
    await page.getByTestId('escriba-create-pass').fill('frase-clinica-segura-2026')
    await page.getByTestId('escriba-create-pass2').fill('frase-clinica-segura-2026')
    await page.getByTestId('escriba-create-submit').click()

    // Muestra el código de recuperación de 30 símbolos y exige confirmación antes de entrar.
    await expect(page.getByTestId('escriba-recovery-code')).toBeVisible()
    await expect(page.getByTestId('escriba-recovery-continue')).toBeDisabled()
    await page.locator('.escriba-check input[type=checkbox]').check()
    await page.getByTestId('escriba-recovery-continue').click()

    // Una vez desbloqueada, carga el workspace de Yogurt sobre yogurt.db cifrado con SQLCipher.
    await expect(page.getByTestId('home')).toBeVisible({ timeout: 15_000 })
    const dbPath = join(userData, 'yogurt.db')
    expect(existsSync(dbPath)).toBe(true)
    const header = readFileSync(dbPath).subarray(0, 16).toString('latin1')
    expect(header).not.toBe('SQLite format 3\0')

    // Barra flotante Escriba: Contactos E2EE y modal de Plantillas/Licencia/Bóveda.
    await expect(page.getByTestId('escriba-toolbar')).toBeVisible()
    await page.getByTestId('escriba-toolbar').getByRole('button', { name: 'Contactos' }).click()
    await expect(page.getByTestId('escriba-contacts-modal')).toBeVisible()
    await page.getByTestId('escriba-contacts-modal').getByRole('button', { name: 'Cerrar' }).click()

    await page.getByTestId('escriba-toolbar').getByRole('button', { name: 'Escriba' }).click()
    await expect(page.getByTestId('escriba-settings-modal')).toBeVisible()
    await page.getByTestId('escriba-settings-modal').getByText('Nota clínica / sesión').click()
    await expect(page.getByTestId('escriba-settings-modal').getByText('Plantilla de resumen actualizada.')).toBeVisible()
    await page.getByTestId('escriba-settings-modal').getByRole('button', { name: 'Cerrar' }).click()

    // Bloquear mediante botón en barra vuelve a la compuerta de bóveda.
    await page.getByTestId('escriba-lock-btn').click()
    await expect(page.getByTestId('escriba-vault-gate')).toBeVisible()
  } finally {
    await app.close()
    rmSync(userData, { recursive: true, force: true })
    rmSync(legacyDir, { recursive: true, force: true })
  }
})
