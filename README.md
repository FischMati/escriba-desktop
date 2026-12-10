# Escriba Desktop

Transcripción privada de conversaciones 1:1 con IA local (**Qwen3-ASR 1.7B** + **Gemma 4**), bóveda cifrada **SQLCipher 4** y sincronización **cifrada de extremo a extremo poscuántica (HPKE + X-Wing)** a través de un relay ciego.

Basado en un fork de [FrigadeHQ/yogurt](https://github.com/FrigadeHQ/yogurt) (licencia MIT), aislando el código propio de Escriba en `app/src/escriba/`, `app/src/renderer/src/escriba/` y `rust/`.

> **Estado (`v0.2.1`):** funcional en **macOS (Apple Silicon, macOS 14.4+)** y **Windows 10/11 (x64)**. **No usar todavía con datos clínicos o sensibles reales**: faltan endurecimientos internos de seguridad, firma/notarización de binarios y auditoría criptográfica externa.

## Descargas y documentación

- **Releases oficiales (macOS y Windows):** [FischMati/escriba-descargas](https://github.com/FischMati/escriba-descargas/releases/latest)
- **Guía técnica del repositorio:** [docs/ESCRIBA.md](docs/ESCRIBA.md)
- **Base de conocimiento (Notion):** [Escriba — Base de Conocimiento](https://app.notion.com/p/4282b6e285ac81e8a7eafd2469488433)
- **Seguimiento de tareas y hoja de ruta (Linear):** [Escriba (`P-MAT-3`)](https://linear.app/rama-matias/project/escriba-2f99c5cb265a)

## Qué incluye Escriba `v0.2.x`

- **Transcripción local sin red:** `Qwen3-ASR 1.7B Q8_0` corriendo en el sidecar aislado `escriba-llm-worker` (Metal en macOS, Vulkan en Windows) con liberación de memoria al terminar la grabación.
- **Resúmenes y Preguntar locales:** `Gemma 4 E4B` vía `node-llama-cpp` usando el prompt verbatim de Yogurt (sin selector de plantillas).
- **Audio dual-track en videollamadas:** captura separada de micrófono (`me`) y llamada (`them`) con cancelación de eco AEC3, detección automática de llamadas y lectura de nombres (Zoom, Meet, Teams).
- **Bóveda cifrada en reposo:** compuerta `VaultGate` al arrancar (`Argon2id` 256 MiB + secreto en llavero del SO + código de recuperación de 150 bits), base `yogurt.db` cifrada con **SQLCipher 4** (clave derivada en Rust que nunca cruza a JS) y audio cifrado por bloques `XChaCha20-Poly1305` (`64 KiB`).
- **Sincronización E2EE poscuántica:** sobres `HPKE + X-Wing` (X25519 + ML-KEM-768) con firmas `Ed25519` por segmento, contactos verificados por número de seguridad y división certificada de sesiones.
- **Continuidad con `v0.1.x`:** migración automática no destructiva de `com.fischmati.escriba/vault.db` (`%LOCALAPPDATA%` prioritario en Windows), reutilización de los modelos Qwen3-ASR y actualización directa desde `v0.1.x` vía `latest.json` firmado con Minisign.
- **Superficies externas desactivadas por defecto:** Calendario, Granola, MCP local, Auto-Export en texto plano y Companion LAN quedan apagados para proteger la bóveda.

## Desarrollo rápido

```bash
pnpm install --frozen-lockfile
pnpm --filter @yogurt/app build
pnpm --filter @yogurt/app typecheck
pnpm --filter @yogurt/app exec vitest run test/escriba/
pnpm --filter @yogurt/app exec vitest run -c test/escriba/vitest.sqlcipher.config.ts \
  test/store.test.ts test/libraryStore.test.ts test/backup.test.ts
```

Más detalles de arquitectura, crates Rust, CI/CD (`escriba-release.yml`) y actualizador dual en [docs/ESCRIBA.md](docs/ESCRIBA.md).
