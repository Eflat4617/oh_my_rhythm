// Stages the pinned upstream llama.cpp build for the host (macOS arm64, Windows
// x64, Linux x86_64) into src-tauri/binaries/llama/<variant>/, which Tauri
// bundles as resources. On Linux arm64 it stages the server's build: the
// shared embedding of a server with accounts runs it (PHASE8-PLAN §2.7).
// Archives are downloaded once into target/llama-cache/ and must match the
// size and SHA-256 recorded in scripts/llama-cpp.json before anything is used.
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { closeSync, copyFileSync, existsSync, mkdirSync, openSync, readFileSync, readdirSync, renameSync, rmSync, writeSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { sha256Hex } from './release-common.mjs';

const pinned = JSON.parse(readFileSync(new URL('./llama-cpp.json', import.meta.url), 'utf8'));
// macOS ships one build (Metal with CPU fallback); Windows and Linux ship the
// CPU build. A variant names the folder under src-tauri/binaries/llama/.
const hostVariants = { 'darwin-arm64': ['metal'], 'win32-x64': ['cpu'], 'linux-x64': ['cpu'], 'linux-arm64': ['cpu'] };
// The pin of a host's variant in llama-cpp.json: Linux's CPU builds are their
// own archives beside the Windows one, x86_64 (`linux-cpu`) and arm64
// (`linux-arm64-cpu`, the server's).
const pinName = (platform, arch, variant) => {
  if (platform !== 'linux') return variant;
  return arch === 'arm64' ? `linux-arm64-${variant}` : `linux-${variant}`;
};
// Windows llama.cpp DLLs import the VC runtime, which is not in the archives.
const vcRuntime = ['msvcp140.dll', 'vcruntime140.dll', 'vcruntime140_1.dll'];

export function variantsFor(platform, arch) {
  const variants = hostVariants[`${platform}-${arch}`];
  if (!variants) throw new Error('llama.cpp staging supports macOS Apple Silicon, Windows 11 x64, Linux x86_64 and Linux arm64 (the server).');
  return variants;
}

const sha256 = (file) => sha256Hex(readFileSync(file));

// GitHub's release CDN intermittently answers CI runners with 5xx; retry those
// and network errors with backoff, but fail at once on any other status.
const DOWNLOAD_ATTEMPTS = 5;
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

async function fetchWithRetry(url, fetchImpl, wait, log) {
  for (let attempt = 1; ; attempt += 1) {
    let failure;
    try {
      const response = await fetchImpl(url);
      if (response.ok) return response;
      failure = new Error(`Download failed (${response.status}): ${url}`);
      if (response.status !== 429 && response.status < 500) throw failure;
    } catch (error) {
      if (error === failure) throw error;
      failure = error;
    }
    if (attempt === DOWNLOAD_ATTEMPTS) throw failure;
    const delay = 5000 * 2 ** (attempt - 1);
    log(`${failure.message}; retrying in ${delay / 1000} s (${attempt}/${DOWNLOAD_ATTEMPTS - 1}).`);
    await wait(delay);
  }
}

async function download(url, destination, { bytes, sha256: expected }, fetchImpl, wait, log) {
  const response = await fetchWithRetry(url, fetchImpl, wait, log);
  const partial = `${destination}.part`;
  const hash = createHash('sha256');
  let received = 0;
  const file = openSync(partial, 'w');
  let complete = false;
  try {
    for await (const chunk of response.body) {
      received += chunk.length;
      if (received > bytes) throw new Error(`Download is larger than the pinned ${bytes} bytes: ${url}`);
      hash.update(chunk);
      writeSync(file, chunk);
    }
    if (received !== bytes || hash.digest('hex') !== expected) {
      throw new Error(`Downloaded archive does not match its pinned size and SHA-256: ${url}`);
    }
    complete = true;
  } finally {
    closeSync(file);
    if (complete) renameSync(partial, destination);
    else rmSync(partial, { force: true });
  }
}

// System tar: bsdtar on macOS and in System32 on Windows reads both formats;
// Linux's archive is a tar.gz, which GNU tar reads.
// On Windows, PATH may put Git's GNU tar first, which cannot read zip files.
function systemExtract(archive, directory, platform, run) {
  const tar = platform === 'win32' ? join(process.env.SystemRoot ?? 'C:\\Windows', 'System32', 'tar.exe') : 'tar';
  run(tar, ['-xf', archive, '-C', directory]);
}

// The libraries llama-server loads through @rpath, followed transitively.
// Archive symlinks (libX.0.dylib -> libX.0.Y.dylib) become regular files
// under the name the loader asks for.
function macLibraries(directory, run) {
  const needed = new Set();
  const pending = ['llama-server'];
  while (pending.length) {
    const output = run('otool', ['-L', join(directory, pending.pop())], true).stdout;
    for (const [, name] of output.matchAll(/^\s+@rpath\/(\S+)/gm)) {
      if (!needed.has(name)) {
        needed.add(name);
        pending.push(name);
      }
    }
  }
  return [...needed].sort();
}

// The archive's shared libraries llama-server loads (ELF NEEDED entries, found
// through its $ORIGIN runpath), followed transitively; system libraries are not
// in the archive and stay the system's. Symlinks (libX.so.0 -> libX.so.0.Y.Z)
// become regular files under the name the loader asks for. ggml also loads the
// CPU-variant libraries at runtime, picking the best one for the processor
// (x86_64 names them by microarchitecture, arm64 by ISA level: armv8.2_2).
function linuxLibraries(directory, run, readdir) {
  const needed = new Set();
  const pending = ['llama-server'];
  while (pending.length) {
    const output = run('readelf', ['-d', join(directory, pending.pop())], true).stdout;
    for (const [, name] of output.matchAll(/\(NEEDED\)\s+Shared library: \[([^\]]+)\]/g)) {
      if (!needed.has(name) && existsSync(join(directory, name))) {
        needed.add(name);
        pending.push(name);
      }
    }
  }
  const cpu = readdir(directory).filter((name) => /^libggml-cpu-[\w.-]+\.so$/.test(name));
  return [...new Set([...needed, ...cpu])].sort();
}

// ggml loads its CPU-variant DLLs at runtime, so keep every DLL except the
// implementation libraries of the other llama.cpp tools.
function windowsFiles(directory, readdir) {
  return readdir(directory).filter((name) => /\.dll$/i.test(name) && !/^llama-(?!server-).*-impl\.dll$/i.test(name))
    .concat('llama-server.exe', 'LICENSE-LLVM-OpenMP').sort();
}

function defaultRun(command, args, capture = false) {
  const result = spawnSync(command, args, { windowsHide: true, ...(capture ? { encoding: 'utf8' } : { stdio: 'inherit' }) });
  if (result.error) throw result.error;
  if (result.status !== 0) throw new Error(`${command} failed (${result.status ?? 'signal'}).`);
  return result;
}

export async function stageLlama({ cwd = process.cwd(), platform = process.platform, arch = process.arch,
  pins = pinned, fetchImpl = fetch, run = defaultRun, extract = systemExtract, readdir = readdirSync,
  copy = copyFileSync, log = console.log, wait = sleep } = {}) {
  const variants = variantsFor(platform, arch);
  const cache = resolve(cwd, 'target', 'llama-cache');
  const output = resolve(cwd, 'src-tauri', 'binaries', 'llama');
  mkdirSync(cache, { recursive: true });
  // Remove earlier variants and builds so the bundle holds exactly this pin.
  rmSync(output, { recursive: true, force: true });
  for (const variant of variants) {
    const pin = pins.assets[pinName(platform, arch, variant)];
    const archive = join(cache, pin.file);
    if (existsSync(archive) && sha256(archive) !== pin.sha256) rmSync(archive);
    if (!existsSync(archive)) {
      log(`Downloading llama.cpp ${pins.build} (${variant}).`);
      await download(`https://github.com/ggml-org/llama.cpp/releases/download/${pins.build}/${pin.file}`, archive, pin, fetchImpl, wait, log);
    }
    const unpacked = join(cache, `${pins.build}-${variant}`);
    rmSync(unpacked, { recursive: true, force: true });
    mkdirSync(unpacked);
    extract(archive, unpacked, platform, run);
    // The macOS and Linux archives have one top-level folder; the Windows ones are flat.
    const root = platform === 'win32' ? unpacked : join(unpacked, `llama-${pins.build}`);
    const names = platform === 'darwin' ? ['llama-server', 'LICENSE', ...macLibraries(root, run)]
      : platform === 'linux' ? ['llama-server', 'LICENSE', ...linuxLibraries(root, run, readdir)]
        : windowsFiles(root, readdir);
    const destination = join(output, variant);
    mkdirSync(destination, { recursive: true });
    for (const name of names) copy(join(root, name), join(destination, name));
    if (platform === 'win32') {
      for (const name of vcRuntime) copy(join(cwd, 'src-tauri', 'binaries', 'vc-runtime', name), join(destination, name));
    }
    rmSync(unpacked, { recursive: true, force: true });
    log(`Staged llama.cpp ${pins.build} (${variant}) in ${destination}.`);
  }
  return { build: pins.build, variants, output };
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? '').href) await stageLlama();
