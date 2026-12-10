import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { createWriteStream } from 'node:fs';
import { access, cp, mkdir, readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { parse } from 'smol-toml';
import { buildZed, run } from './test-zed-build.mjs';
import { productDirectory, stageZed } from './stage-zed.mjs';

const mac = process.platform === 'darwin';
const windows = process.platform === 'win32';
const tests = fileURLToPath(new URL('../tests/zed/', import.meta.url));
const repository = fileURLToPath(new URL('../../', import.meta.url));
const server = 'kagari-analyzer';
const analyzerSettings = { checkOnSave: { mode: 'off' } };
const fixturePosition = { line: 3, character: 20 };
const expectedRange = {
  start: { line: 0, character: 7 }, end: { line: 0, character: 13 },
};

async function readOptional(file) {
  try { return await readFile(file, 'utf8'); }
  catch (error) { if (error.code === 'ENOENT') return ''; throw error; }
}

function parseOptions(args) {
  const flags = new Set(['--index-only', '--download-sdk', '--binary-setting', '--manual']);
  const options = ['build-json', 'sdk', 'wsl', 'cli', 'analyzer', 'duration-ms'];
  for (const arg of args) assert.ok(flags.has(arg) || options.some((name) => arg.startsWith(`--${name}=`)),
    `Unknown option ${arg}`);
  const option = (name) => args.find((arg) => arg.startsWith(`--${name}=`))?.slice(name.length + 3);
  const durationMs = Number(option('duration-ms') ?? 30000);
  assert.ok(Number.isSafeInteger(durationMs) && durationMs >= 1000 && durationMs <= 120000);
  assert.ok(!(args.includes('--index-only') && option('build-json')), '--index-only cannot consume a WASM build');
  return { option, durationMs, indexOnly: args.includes('--index-only'),
    useBinarySetting: windows || args.includes('--binary-setting'),
    manual: !mac || args.includes('--manual'), download: args.includes('--download-sdk') };
}

async function zedExecutable(cli) {
  const version = run(cli ?? (windows ? 'zed.exe' : 'zed'), ['--version'], { timeoutMs: 10000 }).trim();
  const reportedPath = version.split('–').at(-1).trim().replace(/^\\\\\?\\/, '');
  assert.ok(path.isAbsolute(reportedPath), `Zed CLI did not report an absolute executable path: ${version}`);
  const executable = mac && reportedPath.endsWith('.app')
    ? path.join(reportedPath, 'Contents', 'MacOS', 'zed') : reportedPath;
  await access(executable);
  return { version, executable };
}

function shellQuote(value) {
  return "'" + value.replaceAll("'", "'\\''") + "'";
}

async function prepareWorkspace(directory, analyzerPath, useBinarySetting) {
  await access(analyzerPath);
  const project = path.join(directory, 'zed-kagari-lsp-smoke');
  await cp(path.join(tests, 'fixtures', 'lsp'), project, { recursive: true });
  const source = path.join(project, 'src', 'main.kgr');
  const expected = { uri: pathToFileURL(path.join(project, 'src', 'helper.kgr')).href, range: expectedRange };
  const transcript = path.join(directory, 'lsp.jsonl');
  const relayArguments = [path.join(tests, 'relay.mjs'), analyzerPath, transcript];
  if (useBinarySetting) {
    return { project, source, expected, transcript, binary: { path: process.execPath, arguments: relayArguments } };
  }
  const bin = path.join(directory, 'bin');
  await mkdir(bin);
  await writeFile(path.join(bin, server),
    '#!/bin/sh\nexec ' + [process.execPath, ...relayArguments].map(shellQuote).join(' ') + ' "$@"\n', { mode: 0o755 });
  return { project, source, expected, transcript, bin };
}

async function prepareHost(stage, directory, workspace, indexOnly) {
  const manifest = parse(await readFile(stage.manifestPath, 'utf8'));
  assert.match(manifest.id, /^[a-z0-9][a-z0-9_-]*$/);
  assert.deepEqual(manifest.language_servers[server].languages, ['Kagari']);
  const userData = path.join(directory, 'user-data');
  const installed = path.join(userData, 'extensions', 'installed', manifest.id);
  const config = path.join(userData, 'config');
  const temporary = path.join(directory, 'tmp');
  await mkdir(installed, { recursive: true });
  await mkdir(config, { recursive: true });
  await mkdir(temporary);
  const entries = ['extension.toml', 'languages'];
  if (!indexOnly) entries.push('grammars/kagari.wasm', 'extension.wasm');
  for (const entry of entries) {
    await cp(path.join(stage.extensionDirectory, entry), path.join(installed, entry), { recursive: true });
  }
  await writeFile(path.join(config, 'settings.json'), JSON.stringify({
    telemetry: { metrics: false, diagnostics: false }, auto_update: false, disable_ai: true,
    auto_install_extensions: { html: false }, auto_update_extensions: { [manifest.id]: false },
    session: { trust_all_worktrees: true }, // Only the checked-in fixture is opened in this disposable profile.
    languages: { Kagari: { enable_language_server: !indexOnly } },
    lsp: { [server]: { binary: workspace?.binary, settings: analyzerSettings } },
    theme: 'One Dark', restore_on_startup: 'none',
  }, null, 2) + '\n');
  await writeFile(path.join(config, 'keymap.json'), JSON.stringify([
    { context: 'Editor', bindings: { f12: 'editor::GoToDefinition' } },
  ]) + '\n');
  return { manifest, userData, installed, temporary };
}

function requestEvidence(frames, workspace) {
  const fromZed = frames.filter(({ direction }) => direction === 'client').map(({ message }) => message);
  const fromAnalyzer = frames.filter(({ direction }) => direction === 'server').map(({ message }) => message);
  const responseTo = request => request && fromAnalyzer.find(({ id, method }) => method === undefined && id === request.id);
  const sourceUri = pathToFileURL(workspace.source).href;
  const initializeRequest = fromZed.find(({ method }) => method === 'initialize');
  const open = (uri) => fromZed.find(({ method, params }) => method === 'textDocument/didOpen'
    && params.textDocument.uri === uri && params.textDocument.languageId === 'kagari');
  const definitionRequest = fromZed.find(({ method, params }) => method === 'textDocument/definition'
    && params.textDocument.uri === sourceUri);
  const definition = responseTo(definitionRequest);
  const targetOpen = open(workspace.expected.uri);
  const settings = fromZed.find(({ method }) => method === 'workspace/didChangeConfiguration')?.params.settings;
  return {
    clientInfo: initializeRequest?.params.clientInfo, initialize: responseTo(initializeRequest), settings,
    didOpen: Boolean(open(sourceUri)), definitionRequest, definition,
    targetOpened: Boolean(definition && targetOpen && frames.findIndex(({ message }) => message === targetOpen)
      > frames.findIndex(({ message }) => message === definition)),
  };
}

async function terminateOwnedTree(child, nativePid) {
  if (!child.pid) return;
  if (windows) {
    if (child.exitCode === null && child.signalCode === null) {
      run('taskkill.exe', ['/PID', String(child.pid), '/T', '/F'], { timeoutMs: 5000 });
    }
    return;
  }
  // macOS script(1) starts its PTY child in a separate process group.
  for (const pid of new Set([nativePid, child.pid])) {
    if (!(pid > 1)) continue;
    try { process.kill(-pid, 'SIGKILL'); }
    catch (error) { if (error.code !== 'ESRCH') throw error; }
  }
}

async function runHost({ executable, launchArgs, directory, temporary, workspace, durationMs, manual }) {
  const output = createWriteStream(path.join(directory, 'host.log'));
  const pidFile = path.join(directory, 'zed.pid');
  // Zed on macOS still uses the normal user's log directory. An owned PTY routes
  // its traces to stdout instead. The shell records its PID, then execs Zed.
  const command = mac ? '/usr/bin/script' : executable;
  const args = mac ? ['-q', '/dev/null', '/bin/sh', '-c',
    'printf "%s" "$$" > "$1"; shift; exec "$@"', 'kagari-zed', pidFile, executable, ...launchArgs] : launchArgs;
  const env = { ...process.env, ZED_STATELESS: '1', TMP: temporary, TEMP: temporary,
    TMPDIR: temporary, ZED_LOG: 'info,language=trace,extension_host=debug' };
  if (workspace?.bin) env.PATH = workspace.bin + path.delimiter + env.PATH;
  const child = spawn(command, args, {
    cwd: directory, env, detached: !windows, stdio: ['ignore', 'pipe', 'pipe'], windowsHide: false,
  });
  let spawnError;
  let nativePid;
  let evidence = {};
  let inputSent = false;
  child.once('error', (error) => { spawnError = error; });
  for (const stream of [child.stdout, child.stderr]) stream.on('data', (bytes) => output.write(bytes));
  try {
    const deadline = Date.now() + durationMs;
    while (Date.now() < deadline && child.exitCode === null && child.signalCode === null && !spawnError) {
      nativePid = mac ? Number(await readOptional(pidFile)) : child.pid;
      if (workspace) {
        const transcript = await readOptional(workspace.transcript);
        const frames = transcript.split('\n').slice(0, -1).map(line => JSON.parse(line));
        evidence = requestEvidence(frames, workspace);
        if (evidence.targetOpened || evidence.definition?.result === null || evidence.definition?.error) break;
        if (evidence.initialize?.result && evidence.didOpen && nativePid > 1 && !inputSent) {
          inputSent = true;
          if (manual) console.log('[zed-host] Press F12 on the answer() call in the isolated Zed window.');
          else {
            await delay(700);
            run('swift', [path.join(tests, 'post-f12.swift'), String(nativePid)], { timeoutMs: 10000 });
          }
        }
      }
      await delay(200);
    }
    if (spawnError) throw spawnError;
  } finally {
    try {
      nativePid ||= mac ? Number(await readOptional(pidFile)) : child.pid;
      await terminateOwnedTree(child, nativePid);
    } finally {
      child.stdout.destroy(); child.stderr.destroy(); child.unref();
      await new Promise((resolve) => output.end(resolve));
    }
  }
  return { ...evidence, nativePid };
}

async function main() {
  const args = process.argv.slice(2);
  if (args.includes('--help')) {
    console.log('node scripts/test-zed-host.mjs [--index-only | --build-json=<build.json>] '
      + '[--sdk=<SDK host root>] [--wsl=<installed distribution>] [--download-sdk] [--cli=<Zed CLI>] '
      + '[--analyzer=<binary>] [--binary-setting] [--manual] [--duration-ms=30000]');
    return;
  }
  const { option, durationMs, indexOnly, download, manual, useBinarySetting } = parseOptions(args);
  const zed = await zedExecutable(option('cli'));
  const stage = option('build-json') ? JSON.parse(await readFile(option('build-json'), 'utf8'))
    : indexOnly ? await stageZed() : await buildZed({ sdkPath: option('sdk'), wsl: option('wsl'), download });
  const directory = await productDirectory(undefined, 'zed-host-');
  const analyzerPath = path.resolve(option('analyzer')
    ?? path.join(repository, 'target', 'release', windows ? server + '.exe' : server));
  const workspace = indexOnly ? undefined : await prepareWorkspace(directory, analyzerPath, useBinarySetting);
  const host = await prepareHost(stage, directory, workspace, indexOnly);
  const sample = workspace?.source ?? path.join(directory, 'standalone-雪.kgr');
  if (!workspace) await writeFile(sample, 'fn main() {\r\n    val answer = 42;\r\n}\r\n');
  const sourcePosition = `${sample}:${fixturePosition.line + 1}:${fixturePosition.character + 1}`;
  const inputs = workspace ? [workspace.project, sourcePosition] : [sample];
  const launchArgs = [...(windows && zed.version.includes('1.24.2') ? ['--foreground'] : []),
    '--user-data-dir', host.userData, ...inputs];
  const launch = { ...zed, launchArgs, directory, ...host, indexOnly, durationMs, manual, useBinarySetting };
  delete launch.manifest;
  console.log(`[zed-host] Logs and transcript under ${directory}`);
  await writeFile(path.join(directory, 'launch.json'), JSON.stringify(launch, null, 2) + '\n');
  const evidence = await runHost({ ...launch, workspace });
  const indexContent = await readOptional(path.join(host.userData, 'extensions', 'index.json'));
  const index = indexContent ? JSON.parse(indexContent) : undefined;
  const language = index?.languages?.Kagari;
  const log = await readOptional(path.join(host.userData, 'logs', 'Zed.log'));
  const combinedLog = `${log}\n${await readOptional(path.join(directory, 'host.log'))}`;
  const result = { ...launch, ...evidence, indexCreated: Boolean(index),
    languageIndexed: language?.extension === host.manifest.id,
    suffixRegistered: language?.matcher?.path_suffixes?.includes('kgr') ?? false,
    grammarLoadFinished: combinedLog.includes('finish loading grammar "kagari"'),
    expectedDefinition: workspace?.expected,
  };
  await writeFile(path.join(directory, 'result.json'), JSON.stringify(result, null, 2) + '\n');
  assert.ok(result.languageIndexed && result.suffixRegistered, `Actual Zed did not register .kgr; inspect ${directory}`);
  if (indexOnly) {
    console.log('[zed-host] Metadata indexed; native grammar and LSP acceptance are pending.');
    process.exitCode = 2;
    return;
  }

  assert.ok(result.grammarLoadFinished, `Actual Zed did not complete grammar load; inspect ${directory}`);
  assert.ok(evidence.clientInfo?.name === 'Zed' && evidence.initialize?.result?.serverInfo?.name === server
    && evidence.initialize.result.capabilities.definitionProvider && evidence.didOpen,
    `Actual Zed did not initialize Kagari and open the fixture; inspect ${directory}`);
  assert.deepEqual(evidence.settings, analyzerSettings,
    `Actual Zed did not forward the Kagari settings; inspect ${directory}`);
  assert.deepEqual(evidence.definitionRequest?.params.position, fixturePosition,
    `Actual Zed did not request definition at the fixture call; inspect ${directory}`);
  assert.deepEqual(evidence.definition?.result, workspace.expected,
    `Actual Zed's definition response must identify the exact declaration; inspect ${directory}`);
  assert.ok(evidence.targetOpened, `Actual Zed did not open the definition file after the response; inspect ${directory}`);
  console.log(`[zed-host] Actual Zed initialized Kagari and jumped to ${JSON.stringify(workspace.expected)}`);
}

main().catch((error) => { console.error(error); process.exitCode = 1; });
