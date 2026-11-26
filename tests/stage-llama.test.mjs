import { test } from 'node:test';
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { stageLlama, variantsFor } from '../scripts/stage-llama.mjs';

const archive = Buffer.from('pinned archive bytes');
const pinFor = (bytes) => ({ bytes: bytes.length, sha256: createHash('sha256').update(bytes).digest('hex') });
const pins = {
  build: 'b1',
  assets: {
    metal: { file: 'llama-b1-bin-macos-arm64.tar.gz', ...pinFor(archive) },
    cpu: { file: 'llama-b1-bin-win-cpu-x64.zip', ...pinFor(archive) },
    'linux-cpu': { file: 'llama-b1-bin-ubuntu-x64.tar.gz', ...pinFor(archive) },
    'linux-arm64-cpu': { file: 'llama-b1-bin-ubuntu-arm64.tar.gz', ...pinFor(archive) },
  },
};
const response = (bytes) => ({ ok: true, status: 200, body: [bytes] });

function stage(options) {
  const cwd = mkdtempSync(join(tmpdir(), 'rhythm-stage-llama-'));
  const fetched = [];
  const run = options.run ?? ((command, args) => {
    // otool -L output: llama-server needs libllama, which needs libggml.
    const file = args.at(-1);
    const deps = file.endsWith('llama-server') ? ['libllama.0.dylib'] : file.endsWith('libllama.0.dylib') ? ['libggml.0.dylib'] : [];
    return { stdout: `${file}:\n${deps.map((name) => `\t@rpath/${name} (compatibility version 0.0.0)`).join('\n')}\n\t/usr/lib/libSystem.B.dylib\n` };
  });
  const extract = (file, directory) => {
    const root = options.platform === 'win32' ? directory : join(directory, 'llama-b1');
    mkdirSync(root, { recursive: true });
    for (const name of options.archiveFiles) writeFileSync(join(root, name), name);
  };
  const promise = stageLlama({ cwd, pins, run, extract, log: () => {}, arch: options.platform === 'darwin' ? 'arm64' : 'x64',
    fetchImpl: async (url) => { fetched.push(url); return response(options.bytes ?? archive); }, ...options });
  return { cwd, fetched, promise, cleanup: () => rmSync(cwd, { recursive: true, force: true }) };
}

test('only the supported hosts have llama.cpp builds', () => {
  assert.deepEqual(variantsFor('darwin', 'arm64'), ['metal']);
  assert.deepEqual(variantsFor('win32', 'x64'), ['cpu']);
  assert.deepEqual(variantsFor('linux', 'x64'), ['cpu']);
  // The server's build, for the shared embedding (PHASE8-PLAN §2.7).
  assert.deepEqual(variantsFor('linux', 'arm64'), ['cpu']);
  for (const [platform, arch] of [['darwin', 'x64'], ['linux', 'ia32'], ['win32', 'arm64']]) {
    assert.throws(() => variantsFor(platform, arch), /macOS Apple Silicon, Windows 11 x64, Linux x86_64 and Linux arm64/);
  }
});

test('the committed pins name one archive of the same build for each host', () => {
  const committed = JSON.parse(readFileSync(new URL('../scripts/llama-cpp.json', import.meta.url), 'utf8'));
  assert.deepEqual(Object.keys(committed.assets).sort(), ['cpu', 'linux-arm64-cpu', 'linux-cpu', 'metal']);
  assert.equal(committed.assets['linux-cpu'].file, `llama-${committed.build}-bin-ubuntu-x64.tar.gz`);
  assert.equal(committed.assets['linux-arm64-cpu'].file, `llama-${committed.build}-bin-ubuntu-arm64.tar.gz`);
  for (const pin of Object.values(committed.assets)) {
    assert.ok(pin.file.startsWith(`llama-${committed.build}-bin-`), pin.file);
    assert.match(pin.sha256, /^[0-9a-f]{64}$/);
    assert.ok(Number.isInteger(pin.bytes) && pin.bytes > 0);
  }
});

test('macOS stages llama-server and only the libraries it loads, as regular files', async () => {
  const { cwd, fetched, promise, cleanup } = stage({ platform: 'darwin',
    archiveFiles: ['llama-server', 'LICENSE', 'libllama.0.dylib', 'libggml.0.dylib', 'libmtmd.0.dylib', 'llama-cli'] });
  try {
    await promise;
    assert.deepEqual(fetched, ['https://github.com/ggml-org/llama.cpp/releases/download/b1/llama-b1-bin-macos-arm64.tar.gz']);
    const staged = join(cwd, 'src-tauri/binaries/llama/metal');
    assert.deepEqual(readdirSync(staged).sort(), ['LICENSE', 'libggml.0.dylib', 'libllama.0.dylib', 'llama-server']);
    assert.ok(readFileSync(join(cwd, 'target/llama-cache', pins.assets.metal.file)).equals(archive));
  } finally {
    cleanup();
  }
});

test('a verified cached archive is reused without downloading', async () => {
  const first = stage({ platform: 'darwin', archiveFiles: ['llama-server', 'LICENSE'], run: () => ({ stdout: '' }) });
  try {
    await first.promise;
    // Stale output from an earlier pin must not survive restaging.
    writeFileSync(join(first.cwd, 'src-tauri/binaries/llama/metal/old.dylib'), 'old');
    const fetched = [];
    await stageLlama({ cwd: first.cwd, platform: 'darwin', arch: 'arm64', pins, log: () => {},
      fetchImpl: async (url) => { fetched.push(url); return response(archive); },
      run: () => ({ stdout: '' }),
      extract: (file, directory) => {
        mkdirSync(join(directory, 'llama-b1'));
        for (const name of ['llama-server', 'LICENSE']) writeFileSync(join(directory, 'llama-b1', name), name);
      } });
    assert.deepEqual(fetched, []);
    assert.ok(!existsSync(join(first.cwd, 'src-tauri/binaries/llama/metal/old.dylib')));
  } finally {
    first.cleanup();
  }
});

test('an archive that does not match its pin is rejected and nothing is staged', async () => {
  for (const bytes of [Buffer.from('tampered archive bytes'), Buffer.concat([archive, Buffer.from('x')])]) {
    const { cwd, promise, cleanup } = stage({ platform: 'darwin', bytes, archiveFiles: ['llama-server'] });
    try {
      await assert.rejects(promise, /pinned/);
      assert.deepEqual(readdirSync(join(cwd, 'target/llama-cache')), []);
      assert.ok(!existsSync(join(cwd, 'src-tauri/binaries/llama/metal')));
    } finally {
      cleanup();
    }
  }
});

test('server errors and network failures are retried with backoff', async () => {
  const replies = [{ ok: false, status: 504 }, new TypeError('fetch failed'), { ok: false, status: 429 }, response(archive)];
  const waits = [];
  const fetched = [];
  const { cwd, promise, cleanup } = stage({ platform: 'darwin', archiveFiles: ['llama-server', 'LICENSE'],
    run: () => ({ stdout: '' }), wait: async (ms) => { waits.push(ms); },
    fetchImpl: async (url) => {
      fetched.push(url);
      const reply = replies.shift();
      if (reply instanceof Error) throw reply;
      return reply;
    } });
  try {
    await promise;
    assert.equal(fetched.length, 4);
    assert.deepEqual(waits, [5000, 10000, 20000]);
    assert.ok(existsSync(join(cwd, 'src-tauri/binaries/llama/metal/llama-server')));
  } finally {
    cleanup();
  }
});

test('downloads stop after five attempts, and client errors are not retried', async () => {
  for (const [status, attempts] of [[504, 5], [404, 1]]) {
    const waits = [];
    const fetched = [];
    const { promise, cleanup } = stage({ platform: 'darwin', archiveFiles: ['llama-server'],
      wait: async (ms) => { waits.push(ms); },
      fetchImpl: async (url) => { fetched.push(url); return { ok: false, status }; } });
    try {
      await assert.rejects(promise, new RegExp(`Download failed \\(${status}\\)`));
      assert.equal(fetched.length, attempts);
      assert.equal(waits.length, attempts - 1);
    } finally {
      cleanup();
    }
  }
});

test('Windows stages the CPU build with every DLL except other tools, and the VC runtime beside it', async () => {
  const { cwd, fetched, promise, cleanup } = stage({ platform: 'win32', readdir: (directory) => readdirSync(directory),
    archiveFiles: ['llama-server.exe', 'LICENSE-LLVM-OpenMP', 'llama-server-impl.dll', 'llama-cli-impl.dll',
      'llama-bench-impl.dll', 'ggml.dll', 'ggml-cpu-haswell.dll', 'llama-cli.exe'] });
  mkdirSync(join(cwd, 'src-tauri/binaries/vc-runtime'), { recursive: true });
  for (const name of ['msvcp140.dll', 'vcruntime140.dll', 'vcruntime140_1.dll']) {
    writeFileSync(join(cwd, 'src-tauri/binaries/vc-runtime', name), name);
  }
  try {
    await promise;
    assert.deepEqual(fetched, ['https://github.com/ggml-org/llama.cpp/releases/download/b1/llama-b1-bin-win-cpu-x64.zip']);
    assert.deepEqual(readdirSync(join(cwd, 'src-tauri/binaries/llama')), ['cpu']);
    assert.deepEqual(readdirSync(join(cwd, 'src-tauri/binaries/llama/cpu')).sort(), [
      'LICENSE-LLVM-OpenMP', 'ggml-cpu-haswell.dll', 'ggml.dll', 'llama-server-impl.dll',
      'llama-server.exe', 'msvcp140.dll', 'vcruntime140.dll', 'vcruntime140_1.dll',
    ]);
  } finally {
    cleanup();
  }
});

test('Linux stages the CPU build with the archive libraries it loads and every CPU variant, as regular files', async () => {
  // readelf -d output: llama-server needs its server library, which needs
  // libllama; the system libraries are not in the archive and stay the system's.
  const needs = {
    'llama-server': ['libllama-server-impl.so', 'libstdc++.so.6', 'libc.so.6'],
    'libllama-server-impl.so': ['libllama.so.0', 'libggml-base.so.0', 'libssl.so.3', 'libgomp.so.1'],
    'libllama.so.0': ['libggml-base.so.0', 'libm.so.6'],
  };
  const commands = [];
  const run = (command, args) => {
    commands.push(command);
    const file = args.at(-1);
    const name = file.slice(file.lastIndexOf('/') + 1);
    const lines = (needs[name] ?? []).map((dep) => ` 0x0000000000000001 (NEEDED)             Shared library: [${dep}]`);
    return { stdout: `\nDynamic section at offset 0x1 contains 2 entries:\n${lines.join('\n')}\n 0x000000000000001d (RUNPATH)            Library runpath: [$ORIGIN]\n` };
  };
  const { cwd, fetched, promise, cleanup } = stage({ platform: 'linux', run, readdir: (directory) => readdirSync(directory),
    archiveFiles: ['llama-server', 'LICENSE', 'libllama-server-impl.so', 'libllama.so.0', 'libggml-base.so.0',
      'libggml-cpu-haswell.so', 'libggml-cpu-alderlake.so', 'libggml-cpu-x64.so', 'libggml-rpc.so',
      'libllama-cli-impl.so', 'libmtmd.so', 'llama-cli'] });
  try {
    await promise;
    assert.deepEqual(fetched, ['https://github.com/ggml-org/llama.cpp/releases/download/b1/llama-b1-bin-ubuntu-x64.tar.gz']);
    assert.ok(commands.every((command) => command === 'readelf'));
    assert.deepEqual(readdirSync(join(cwd, 'src-tauri/binaries/llama')), ['cpu']);
    assert.deepEqual(readdirSync(join(cwd, 'src-tauri/binaries/llama/cpu')).sort(), [
      'LICENSE', 'libggml-base.so.0', 'libggml-cpu-alderlake.so', 'libggml-cpu-haswell.so', 'libggml-cpu-x64.so',
      'libllama-server-impl.so', 'libllama.so.0', 'llama-server',
    ]);
    assert.ok(readFileSync(join(cwd, 'target/llama-cache', pins.assets['linux-cpu'].file)).equals(archive));
  } finally {
    cleanup();
  }
});

test('Linux arm64 stages the server\'s CPU build, with CPU variants named by ISA level', async () => {
  const needs = {
    'llama-server': ['libllama-server-impl.so', 'libc.so.6'],
    'libllama-server-impl.so': ['libllama.so.0', 'libggml-base.so.0', 'libgomp.so.1'],
  };
  const run = (command, args) => {
    const file = args.at(-1);
    const name = file.slice(file.lastIndexOf('/') + 1);
    const lines = (needs[name] ?? []).map((dep) => ` 0x0000000000000001 (NEEDED)             Shared library: [${dep}]`);
    return { stdout: `${lines.join('\n')}\n` };
  };
  const { cwd, fetched, promise, cleanup } = stage({ platform: 'linux', arch: 'arm64', run, readdir: (directory) => readdirSync(directory),
    archiveFiles: ['llama-server', 'LICENSE', 'libllama-server-impl.so', 'libllama.so.0', 'libggml-base.so.0',
      'libggml-cpu-armv8.0_1.so', 'libggml-cpu-armv8.2_2.so', 'libggml-cpu-armv9.2_1.so', 'libggml-cpu-armv8.2_2.so.0',
      'libmtmd.so', 'llama-cli'] });
  try {
    await promise;
    assert.deepEqual(fetched, ['https://github.com/ggml-org/llama.cpp/releases/download/b1/llama-b1-bin-ubuntu-arm64.tar.gz']);
    assert.deepEqual(readdirSync(join(cwd, 'src-tauri/binaries/llama')), ['cpu']);
    assert.deepEqual(readdirSync(join(cwd, 'src-tauri/binaries/llama/cpu')).sort(), [
      'LICENSE', 'libggml-base.so.0', 'libggml-cpu-armv8.0_1.so', 'libggml-cpu-armv8.2_2.so', 'libggml-cpu-armv9.2_1.so',
      'libllama-server-impl.so', 'libllama.so.0', 'llama-server',
    ]);
    assert.ok(readFileSync(join(cwd, 'target/llama-cache', pins.assets['linux-arm64-cpu'].file)).equals(archive));
  } finally {
    cleanup();
  }
});
