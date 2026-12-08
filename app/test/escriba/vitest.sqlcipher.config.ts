import { defineConfig } from 'vitest/config'

export default defineConfig({
  test: {
    setupFiles: ['./test/escriba/sqlcipher.setup.ts'],
  },
})
