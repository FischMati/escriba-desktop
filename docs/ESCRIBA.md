# Escriba Desktop (`v0.2.x`)

**Escriba Desktop** es la aplicación de escritorio activa de **Escriba**: transcripción privada de conversaciones 1:1 con IA local (**Qwen3-ASR 1.7B** + **Gemma 4**), bóveda cifrada **SQLCipher 4**, audio cifrado por bloques y sincronización **E2EE poscuántica (HPKE + X-Wing)** a través de un relay ciego.

Esta base es un fork de [FrigadeHQ/yogurt](https://github.com/FrigadeHQ/yogurt) (licencia MIT, base `40361166`) diseñado para absorber actualizaciones upstream con mínimos conflictos aislando la lógica propia bajo `app/src/escriba/`, `app/src/renderer/src/escriba/` y `rust/`.

> **Advertencia de seguridad:** aunque Escriba implementa criptografía moderna en reposo y tránsito, **todavía no debe usarse con datos clínicos o sensibles reales** hasta completar los hallazgos internos de seguridad (`MAT-30`, `MAT-34`–`MAT-37`), firma/notarización de binarios (`MAT-38`) y una auditoría criptográfica externa.

---

## Arquitectura

- **Electron 44 + React 19 + TypeScript 5.9 + Vite 8** (base Yogurt sin modificar el schema de `yogurt.db`).
- **Puente nativo Rust (`napi-rs`, Node-API v9):** `rust/` contiene 5 crates edición 2024:
  - `rust/crates/bridge`: `escriba-bridge.node` (`vault_state`, `sqlcipher`, `audio_crypto`, `sync_bridge`, `qwen3`, `licensing`, `keystore`).
  - `rust/crates/core`: `Argon2id` (256 MiB), `HKDF-SHA256`, `XChaCha20-Poly1305`, `HPKE + X-Wing`, firmas `Ed25519`, `vault.db`, división certificada de sesiones y licencias offline.
  - `rust/crates/ipc`: protocolo binario `postcard` por `stdin`/`stdout` + sandbox (`sandbox-exec` en macOS, `AppContainer` en Windows).
  - `rust/crates/llm-worker`: sidecar `escriba-llm-worker` (`llama.cpp` + `mtmd`, Metal/Vulkan) dedicado en `v0.2.x` a **Qwen3-ASR 1.7B Q8_0**.
  - `rust/crates/relay`: cliente HTTPS (`RelayClient`) y servidor autoalojable opcional (Axum + SQLite).
- **Doble capa en reposo:** `vault.db` (identidad, contactos, protocolo E2EE, firmas) + `yogurt.db` cifrada con **SQLCipher 4** (clave raw hex 256 bits derivada por HKDF en Rust, nunca cruza a JS) + audio cifrado chunked AEAD `64 KiB` (`escriba/v2/audio-chunk`).
- **IA local:**
  - **Transcripción:** `Qwen3-ASR-1.7B.Q8_0.gguf` (`2,17 GB`) + `mmproj` (`0,36 GB`) en `escriba-llm-worker` sin red (con reutilización automática de archivos descargados en `v0.1.x` y descarga explícita `unload()` al terminar la grabación).
  - **Resúmenes y Preguntar:** catálogo local de Yogurt vía `node-llama-cpp` (`gemma-4-e4b` Q4_0 `5,15 GB` o `compact` `3,86 GB`) con el **prompt verbatim de Yogurt** (sin selector de plantillas propias).
  - **Hablantes en llamadas:** captura dual-track (`me`/`them`) + cancelación de eco AEC3 + lectores de nombres (Zoom, Meet, Teams). Whisper, Parakeet, `sherpa-onnx` y diarización presencial fueron retirados.
- **Superficies upstream desactivadas por defecto:** Calendario, Granola, MCP local, Auto-Export en texto plano y Companion LAN (`app/src/escriba/disabledSurfaces.ts` y `app/src/shared/platform.ts`).

---

## Continuidad desde `v0.1.x` (Tauri)

- **Bóveda y modelos:** al abrir `v0.2.1` sobre un equipo con `v0.1.x`, adopta `com.fischmati.escriba/vault.db` de forma no destructiva (priorizando `%LOCALAPPDATA%` sobre `%APPDATA%` en Windows, `app/src/escriba/legacyPaths.ts`), importa sesiones a `yogurt.db` cifrada y enlaza/copia los modelos Qwen3-ASR ya descargados.
- **Actualizador dual (`FischMati/escriba-descargas`):** `app/scripts/escriba-prepare-update.mjs` firma `latest.json` con la clave Minisign de `v0.1.x` (para actualizar instalaciones Tauri directo a Electron) además de publicar `latest.yml` y `latest-mac.yml` (`electron-updater`).

---

## Desarrollo, compilación y pruebas

```bash
# Dependencias (Node 24 + pnpm 10.7)
pnpm install --frozen-lockfile

# Compilar helpers nativos, escriba-bridge, escriba-llm-worker y bundle Electron
pnpm --filter @yogurt/app build

# Ejecutar en desarrollo
pnpm --filter @yogurt/app dev

# Verificación de tipos y tests de Escriba + SQLCipher
pnpm --filter @yogurt/app typecheck
pnpm --filter @yogurt/app exec vitest run test/escriba/
pnpm --filter @yogurt/app exec vitest run -c test/escriba/vitest.sqlcipher.config.ts \
  test/store.test.ts test/libraryStore.test.ts test/backup.test.ts

# Tests Rust (workspace excluyendo llm-worker)
cargo test --manifest-path rust/Cargo.toml -p escriba-bridge --lib
cargo test --manifest-path rust/Cargo.toml -p escriba-core -p escriba-ipc -p escriba-relay
```

---

## Referencias y gestión

- **Releases públicos (macOS arm64 y Windows x64):** [FischMati/escriba-descargas](https://github.com/FischMati/escriba-descargas)
- **Workflow de release CI:** [`.github/workflows/escriba-release.yml`](../.github/workflows/escriba-release.yml)
- **Documentación viva y especificaciones (Notion):** [Escriba — Base de Conocimiento](https://app.notion.com/p/4282b6e285ac81e8a7eafd2469488433)
- **Tareas, bugs y hoja de ruta (Linear):** [Escriba (`P-MAT-3`)](https://linear.app/rama-matias/project/escriba-2f99c5cb265a)
- **Repo legado Tauri (`v0.1.x`, `relay-cf/`, `site/`, móvil):** `FischMati/escriba` (privado)
