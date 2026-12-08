import { vi } from 'vitest'
import { openSqlCipherDatabase } from '../../src/escriba/encryptedDb'

const TEST_SQLCIPHER_KEY = '4f8e1a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d5e6f708192a3b4c5d6e7'

vi.mock('node:sqlite', () => {
  class MockEncryptedDatabaseSync {
    constructor(file: string, opts?: { readOnly?: boolean }) {
      return openSqlCipherDatabase(file, TEST_SQLCIPHER_KEY, opts)
    }
  }
  return { DatabaseSync: MockEncryptedDatabaseSync }
})
