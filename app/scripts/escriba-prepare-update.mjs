// Prepara los artefactos de actualización compatibles tanto con Escriba v0.1.x (Tauri updater:
// latest.json firmado con la clave minisign ~/.tauri/escriba-updater.key) como con Escriba v0.2.0+
// (Electron electron-updater: latest.yml / latest-mac.yml) sobre FischMati/escriba-descargas.
//
// Uso:
//   node app/scripts/escriba-prepare-update.mjs <Escriba.app> <Escriba_X.Y.Z_x64-setup.exe> <outDir>
import { execFileSync } from 'node:child_process'
import { createHash, createPublicKey, verify } from 'node:crypto'
import { copyFileSync, existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { homedir } from 'node:os'
import path from 'node:path'
import { fileURLToPath } from 'node:url'

// Clave pública minisign embebida en Escriba v0.1.x (`app/src-tauri/tauri.conf.json`).
const TAURI_UPDATER_PUBKEY =
  'dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDgxMjE2MTcyNzRFOEYwNDEKUldSQjhPaDBjbUVoZ2E0OGRJbzk0Wi9CME1CS0ZZYW9HTkR6ZmFGOFZHVnN1VmU3Q0R0cmRtTmEK'

const here = path.dirname(fileURLToPath(import.meta.url))
const appDir = path.resolve(here, '..')
const pkg = JSON.parse(readFileSync(path.join(appDir, 'package.json'), 'utf8'))
const version = pkg.version

const [macAppArg, winExeArg, outDirArg] = process.argv.slice(2)
if (!macAppArg || !winExeArg || !outDirArg) {
  throw new Error('Uso: node app/scripts/escriba-prepare-update.mjs <Escriba.app> <Escriba_X.Y.Z_x64-setup.exe> <outDir>')
}
const macApp = path.resolve(macAppArg)
const winExe = path.resolve(winExeArg)
const outDir = path.resolve(outDirArg)
mkdirSync(outDir, { recursive: true })

const expectedWinName = `Escriba_${version}_x64-setup.exe`
if (path.basename(winExe) !== expectedWinName) {
  throw new Error(`Se esperaba ${expectedWinName} y se recibió ${path.basename(winExe)}`)
}

// Verificar firma y versión de Escriba.app antes de empaquetar.
execFileSync('codesign', ['--verify', '--deep', '--strict', macApp], { stdio: 'inherit' })
const macVersion = execFileSync(
  '/usr/libexec/PlistBuddy',
  ['-c', 'Print CFBundleShortVersionString', path.join(macApp, 'Contents/Info.plist')],
  { encoding: 'utf8' },
).trim()
if (macVersion !== version) {
  throw new Error(`Escriba.app tiene versión ${macVersion}, se esperaba ${version}`)
}

// Empaquetar Escriba_<ver>_aarch64.app.tar.gz para el actualizador Tauri macOS.
const macTarName = `Escriba_${version}_aarch64.app.tar.gz`
const macTarPath = path.join(outDir, macTarName)
execFileSync('/usr/bin/tar', ['-czf', macTarPath, '-C', path.dirname(macApp), path.basename(macApp)], {
  env: { ...process.env, COPYFILE_DISABLE: '1' },
})

const outExePath = path.join(outDir, expectedWinName)
if (winExe !== outExePath) copyFileSync(winExe, outExePath)

// Localizar CLI de firma minisign compatible con Tauri updater.
const tauriCliCandidates = [
  process.env.TAURI_CLI_JS,
  path.resolve(appDir, '../../escriba/app/node_modules/@tauri-apps/cli/tauri.js'),
].filter(Boolean)
const tauriCli = tauriCliCandidates.find((p) => existsSync(p))
if (!tauriCli) {
  throw new Error('No se encontró @tauri-apps/cli/tauri.js para firmar latest.json (definí TAURI_CLI_JS)')
}

const keyPath = process.env.TAURI_SIGNING_PRIVATE_KEY_PATH ?? path.join(homedir(), '.tauri', 'escriba-updater.key')
if (!existsSync(keyPath)) {
  throw new Error(`No se encontró la clave de firma del actualizador en ${keyPath}`)
}

const base = `https://github.com/FischMati/escriba-descargas/releases/download/v${version}/`

function signMinisign(file) {
  execFileSync(process.execPath, [tauriCli, 'signer', 'sign', '--app-version', version, file], {
    stdio: ['ignore', 'ignore', 'inherit'],
    env: {
      ...process.env,
      TAURI_SIGNING_PRIVATE_KEY_PATH: keyPath,
      TAURI_SIGNING_PRIVATE_KEY_PASSWORD: process.env.TAURI_SIGNING_PRIVATE_KEY_PASSWORD ?? '',
    },
  })
  const signature = readFileSync(`${file}.sig`, 'utf8').trim()
  // Verificación criptográfica independiente contra la clave pública embebida en Escriba v0.1.x.
  const pub = Buffer.from(TAURI_UPDATER_PUBKEY, 'base64').toString().split('\n')[1]
  const raw = Buffer.from(pub, 'base64').subarray(10)
  const key = createPublicKey({
    key: Buffer.concat([Buffer.from('302a300506032b6570032100', 'hex'), raw]),
    format: 'der',
    type: 'spki',
  })
  const [, encoded, trusted, global] = Buffer.from(signature, 'base64').toString().trimEnd().split('\n')
  const packet = Buffer.from(encoded, 'base64')
  const signed = packet.subarray(10)
  const comment = trusted.slice('trusted comment: '.length)
  const digest = createHash('blake2b512').update(readFileSync(file)).digest()
  const ok =
    packet.toString('ascii', 0, 2) === 'ED' &&
    verify(null, digest, key, signed) &&
    verify(null, Buffer.concat([signed, Buffer.from(comment)]), key, Buffer.from(global, 'base64')) &&
    comment.split('\t').includes(`version:${version}`)
  if (!ok) throw new Error(`La firma minisign de ${path.basename(file)} no coincide con la clave pública de Escriba`)
  return { signature, url: base + path.basename(file) }
}

const platforms = {
  'darwin-aarch64': signMinisign(macTarPath),
  'windows-x86_64': signMinisign(outExePath),
}

writeFileSync(path.join(outDir, 'latest.json'), JSON.stringify({ version, platforms }, null, 2) + '\n')

const exeHash = createHash('sha256').update(readFileSync(outExePath)).digest('hex')
const macHash = createHash('sha256').update(readFileSync(macTarPath)).digest('hex')
writeFileSync(
  path.join(outDir, 'SHA256SUMS.txt'),
  `${exeHash}  ${expectedWinName}\n${macHash}  ${macTarName}\n`,
)

console.log(`✓ latest.json firmado y verificado para Escriba v${version}`)
console.log(`  Windows: ${expectedWinName} (sha256 ${exeHash})`)
console.log(`  macOS:   ${macTarName} (sha256 ${macHash})`)
