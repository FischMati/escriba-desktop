// Compila los helpers nativos estrictamente necesarios para Escriba Desktop en app/resources/bin:
// - macOS: yogurt-notifications.node, yogurt-mac, yogurt-audio + escriba-bridge.node + escriba-llm-worker
// - Windows: yogurt-audio.exe, yogurt-system.exe, diccionario words + escriba-bridge.node + escriba-llm-worker.exe
// Omite whisper-server, parakeet-server, Silero VAD y yogurt-mcp (Escriba usa Qwen3-ASR 1.7B).
import { spawnSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { chmodSync, copyFileSync, existsSync, mkdirSync, readdirSync, readFileSync, renameSync, rmSync, statSync, writeFileSync } from 'node:fs'
import { homedir } from 'node:os'
import { delimiter, dirname, join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const here = dirname(fileURLToPath(import.meta.url))
const appDir = resolve(here, '..')
const repoRoot = resolve(appDir, '..')
const rustDir = join(repoRoot, 'rust')
const binDir = join(appDir, 'resources', 'bin')
const win = process.platform === 'win32'
const mac = process.platform === 'darwin'
const exe = (name) => (win ? `${name}.exe` : name)

function buildEnv() {
  const extra = []
  const cargoHomeBin = join(homedir(), '.cargo', 'bin')
  if (existsSync(cargoHomeBin)) extra.push(cargoHomeBin)
  // Fallback a toolchains locales de rustup cuando los shims no están en PATH.
  const toolchainsDir = join(homedir(), '.rustup', 'toolchains')
  if (existsSync(toolchainsDir)) {
    for (const entry of readdirSync(toolchainsDir).sort().reverse()) {
      const candidate = join(toolchainsDir, entry, 'bin')
      if (existsSync(join(candidate, exe('cargo')))) {
        extra.push(candidate)
        break
      }
    }
  }
  const siblingCmake = resolve(repoRoot, '../escriba/.toolchain/py/lib/python3.15/site-packages/cmake/data/bin')
  if (existsSync(join(siblingCmake, exe('cmake')))) extra.push(siblingCmake)
  // Quitar `node_modules/.bin` del PATH al compilar Rust/CMake: en Windows el paquete npm `rc`
  // ensombrece `rc.exe` (Windows SDK Resource Compiler) y rompe la detección de compilador de CMake.
  const cleanPath = (process.env.PATH ?? '')
    .split(delimiter)
    .filter((entry) => entry && !/[\\/]node_modules[\\/]\.bin$/i.test(entry))
  return {
    ...process.env,
    PATH: [...extra, ...cleanPath].filter(Boolean).join(delimiter),
  }
}

const env = buildEnv()

function run(cmd, args, opts = {}) {
  const r = spawnSync(cmd, args, { stdio: 'inherit', env, ...opts })
  if (r.status !== 0) {
    console.error(`${cmd} ${args.join(' ')} failed${r.error ? `: ${r.error.message}` : ''}`)
    process.exit(r.status ?? 1)
  }
}

function newest(dir) {
  let t = 0
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    if (e.name === 'target' || e.name === 'smoke' || e.name.startsWith('.git')) continue
    const p = join(dir, e.name)
    t = Math.max(t, e.isDirectory() ? newest(p) : statSync(p).mtimeMs)
  }
  return t
}

mkdirSync(binDir, { recursive: true })

// 1. Helpers de captura y sistema de Yogurt (sin whisper-server, parakeet-server ni yogurt-mcp).
if (mac) {
  run(process.execPath, [join(here, 'notification-native.mjs')])
  for (const name of ['yogurt-mac', 'yogurt-audio']) {
    const src = join(appDir, 'native', name, 'main.swift')
    const plist = join(appDir, 'native', name, 'Info.plist')
    const out = join(binDir, name)
    if (existsSync(out) && statSync(out).mtimeMs >= statSync(src).mtimeMs && statSync(out).mtimeMs >= statSync(plist).mtimeMs) {
      console.log(`${name} is up to date`)
      continue
    }
    run('xcrun', [
      'swiftc', '-O', '-target', 'arm64-apple-macos14.4', src, '-o', out,
      '-Xlinker', '-sectcreate', '-Xlinker', '__TEXT', '-Xlinker', '__info_plist', '-Xlinker', plist,
    ])
    console.log(`built ${out}`)
  }
} else if (win) {
  for (const [crate, name] of [['yogurt-audio-win', 'yogurt-audio'], ['yogurt-system', 'yogurt-system']]) {
    const dir = join(appDir, 'native', crate)
    const out = join(binDir, exe(name))
    if (existsSync(out) && statSync(out).mtimeMs > newest(dir)) {
      console.log(`${exe(name)} is up to date`)
      continue
    }
    run('cargo', ['build', '--release', '--locked'], {
      cwd: dir,
      env: { ...env, CMAKE_POLICY_VERSION_MINIMUM: '3.5' },
    })
    copyFileSync(join(dir, 'target', 'release', exe(name)), out)
    console.log(`built ${out}`)
  }
  const WORDS_URL = 'https://raw.githubusercontent.com/freebsd/freebsd-src/72f0bc868bf00586cba1e50057d8f1998b4abe80/share/dict/web2'
  const WORDS_SHA256 = 'bf16d6eb0f1bc85915004bcb727aeb2f651b9dfa910ec7aa3dbf43fe9aefb87d'
  const words = join(appDir, 'resources', 'dict', 'words')
  const sha = (f) => createHash('sha256').update(readFileSync(f)).digest('hex')
  if (!existsSync(words) || sha(words) !== WORDS_SHA256) {
    mkdirSync(dirname(words), { recursive: true })
    let res
    for (let i = 0; i < 3 && !res?.ok; i++) res = await fetch(WORDS_URL).catch(() => undefined)
    if (!res?.ok) { console.error('the word list could not be fetched'); process.exit(1) }
    writeFileSync(words + '.part', Buffer.from(await res.arrayBuffer()))
    if (sha(words + '.part') !== WORDS_SHA256) { rmSync(words + '.part'); console.error("the word list's checksum is wrong"); process.exit(1) }
    renameSync(words + '.part', words)
    console.log(`fetched ${words}`)
  }
} else {
  console.log(`skipping platform capture helpers on ${process.platform}`)
}

// 2. Addon napi-rs de Escriba (`escriba-bridge.node`).
const bridgeOut = join(binDir, 'escriba-bridge.node')
const bridgeArtifact = join(
  rustDir, 'target', 'release',
  mac ? 'libescriba_bridge.dylib' : win ? 'escriba_bridge.dll' : 'libescriba_bridge.so',
)
const forceBridge = !!process.env.ESCRIBA_LICENSE_PUBKEY || !!process.env.ESCRIBA_DEFAULT_RELAY
if (!forceBridge && existsSync(bridgeOut) && statSync(bridgeOut).mtimeMs > newest(join(rustDir, 'crates'))) {
  console.log('escriba-bridge.node is up to date')
} else {
  run('cargo', ['build', '--release', '-p', 'escriba-bridge'], { cwd: rustDir })
  copyFileSync(bridgeArtifact, bridgeOut)
  if (!win) chmodSync(bridgeOut, 0o755)
  console.log(`built ${bridgeOut}`)
}

// 3. Sidecar aislado Qwen3-ASR (`escriba-llm-worker`).
if (process.env.ESCRIBA_NO_WORKER === '1') {
  console.log('escriba-llm-worker left out (ESCRIBA_NO_WORKER=1)')
} else {
  const workerOut = join(binDir, exe('escriba-llm-worker'))
  const workerArtifact = join(rustDir, 'target', 'release', exe('escriba-llm-worker'))
  const workerCrateDirs = ['llm-worker', 'ipc', 'core'].map((d) => join(rustDir, 'crates', d))
  const workerNewest = Math.max(...workerCrateDirs.map(newest))
  if (existsSync(workerOut) && statSync(workerOut).mtimeMs > workerNewest) {
    console.log(`${exe('escriba-llm-worker')} is up to date`)
  } else {
    const cargoArgs = ['build', '--release', '-p', 'escriba-llm-worker']
    if (win && process.env.VULKAN_SDK) cargoArgs.push('--features', 'vulkan')
    run('cargo', cargoArgs, { cwd: rustDir })
    copyFileSync(workerArtifact, workerOut)
    if (!win) chmodSync(workerOut, 0o755)
    console.log(`built ${workerOut}`)
  }
}
