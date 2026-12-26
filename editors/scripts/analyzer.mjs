import { spawnSync } from 'node:child_process';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const repository = fileURLToPath(new URL('../../', import.meta.url));
export const platform = `${process.platform}-${process.arch}`;
export const executable = process.platform === 'win32' ? 'kagari-analyzer.exe' : 'kagari-analyzer';

// Package the Cargo product for this extension host, never a possibly stale PATH binary.
export function buildAnalyzer() {
  const arch = { x64: 'x86_64', arm64: 'aarch64' }[process.arch];
  const system = { win32: 'pc-windows-msvc', linux: 'unknown-linux-gnu', darwin: 'apple-darwin' }[process.platform];
  if (!arch || !system) throw new Error(`Unsupported analyzer package platform: ${platform}`);
  const target = `${arch}-${system}`;
  const env = { ...process.env };
  // Recipients may not have the MSVC redistributable. --target keeps this off host tools.
  if (process.platform === 'win32') {
    const flag = '-Ctarget-feature=+crt-static';
    if (env.CARGO_ENCODED_RUSTFLAGS !== undefined) {
      env.CARGO_ENCODED_RUSTFLAGS = [env.CARGO_ENCODED_RUSTFLAGS, flag].filter(Boolean).join('\x1f');
    } else {
      env.RUSTFLAGS = [env.RUSTFLAGS, flag].filter(Boolean).join(' ');
    }
  }
  const result = spawnSync('cargo', ['build', '--locked', '--release', '--target', target,
    '-p', 'kagari-analyzer', '--bin', 'kagari-analyzer', '--message-format=json-render-diagnostics'], {
    cwd: repository, env, stdio: ['ignore', 'pipe', 'inherit'], encoding: 'utf8', timeout: 600000, maxBuffer: 16 * 1024 * 1024,
  });
  if (result.error) throw result.error;
  if (result.status !== 0) throw new Error(`Analyzer build failed (${result.signal ?? result.status})`);
  for (const line of result.stdout.trim().split('\n')) {
    const message = JSON.parse(line);
    if (message.reason === 'compiler-artifact' && message.target.name === 'kagari-analyzer'
      && message.executable && path.basename(message.executable) === executable) return message.executable;
  }
  throw new Error(`Cargo did not produce ${executable} for ${target}`);
}
