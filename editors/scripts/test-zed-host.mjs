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
const fixturePosition = { line: 3, character: 20 };
const expectedRange = {
  start: { line: 1, character: 7 }, end: { line: 1, character: 13 },
};

async function readOptional(file) {
  try { return await readFile(file, 'utf8'); }
  catch (error) { if (error.code === 'ENOENT') return ''; throw error; }
}

function parseOptions(args) {
  const flags = new Set(['--index-only', '--download-sdk', '--binary-setting', '--manual', '--indent']);
  const options = ['build-json', 'sdk', 'wsl', 'cli', 'analyzer', 'duration-ms', 'completion'];
  for (const arg of args) assert.ok(flags.has(arg) || options.some((name) => arg.startsWith(`--${name}=`)),
    `Unknown option ${arg}`);
  const option = (name) => args.find((arg) => arg.startsWith(`--${name}=`))?.slice(name.length + 3);
  const durationMs = Number(option('duration-ms') ?? 30000);
  assert.ok(Number.isSafeInteger(durationMs) && durationMs >= 1000 && durationMs <= 120000);
  assert.ok(!(args.includes('--index-only') && option('build-json')), '--index-only cannot consume a WASM build');
  const indent = args.includes('--indent');
  const completion = option('completion');
  assert.ok(completion === undefined || ['addParentheses', 'fillArguments', 'none'].includes(completion), 'Expected --completion=addParentheses, fillArguments or none');
  assert.ok(!(args.includes('--index-only') && (completion || indent)), '--completion and --indent require the WASM build');
  assert.ok(!(completion && indent), 'Choose either --completion or --indent');
  return { option, durationMs, indexOnly: args.includes('--index-only'),
    useBinarySetting: windows || args.includes('--binary-setting'),
    completion, indent, manual: Boolean(completion) || indent || !mac || args.includes('--manual'),
    download: args.includes('--download-sdk') };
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

async function prepareCompletion(source, mode) {
  if (!mode) return undefined;
  const original = await readFile(source, 'utf8');
  const call = 'answer()';
  const mark = original.lastIndexOf(call);
  assert.ok(mark > original.indexOf(call), 'Expected a separate completion probe call');
  const prefix = 'answ';
  const before = original.slice(0, mark);
  const after = original.slice(mark + call.length);
  const endOfPrefix = before + prefix;
  const line = before.split('\n').length - 1;
  const start = before.slice(before.lastIndexOf('\n') + 1).length;
  const position = { line, character: start + prefix.length };
  const range = { start: { line, character: start }, end: position };
  await writeFile(source, endOfPrefix + after);
  const snippets = mode !== 'none';
  return { position, range, snippets, expected: before + (snippets ? call : 'answer') + after };
}

async function prepareIndentation(project, source) {
  const original = await readFile(path.join(project, 'src', 'indent.kgr'), 'utf8');
  const array = '[1, 2]';
  const offset = original.indexOf(array);
  assert.ok(offset >= 0, 'Indentation fixture must include the inline array');
  const before = original.slice(0, offset + 1);
  const position = { line: before.split('\n').length - 1, character: before.split('\n').at(-1).length };
  await writeFile(source, original);
  return { position, expected: original.replace(array, '[\n        1, 2\n    ]') };
}

async function prepareWorkspace(directory, analyzerPath, useBinarySetting, mode, checkIndentation) {
  await access(analyzerPath);
  const project = path.join(directory, 'zed-kagari-lsp-smoke');
  await cp(path.join(tests, 'fixtures', 'lsp'), project, { recursive: true });
  const source = path.join(project, 'src', 'main.kgr');
  const completion = await prepareCompletion(source, mode);
  const indentation = checkIndentation ? await prepareIndentation(project, source) : undefined;
  const settings = { checkOnSave: { mode: 'off' }, ...(mode && { completion: { callableSnippets: mode } }) };
  const expected = { uri: pathToFileURL(path.join(project, 'src', 'helper.kgr')).href, range: expectedRange };
  const transcript = path.join(directory, 'lsp.jsonl');
  const relayArguments = [path.join(tests, 'relay.mjs'), analyzerPath, transcript];
  const workspace = { project, source, expected, completion, indentation, settings, transcript };
  if (useBinarySetting) return { ...workspace, binary: { path: process.execPath, arguments: relayArguments } };
  const bin = path.join(directory, 'bin');
  await mkdir(bin);
  await writeFile(path.join(bin, server),
    '#!/bin/sh\nexec ' + [process.execPath, ...relayArguments].map(shellQuote).join(' ') + ' "$@"\n', { mode: 0o755 });
  return { ...workspace, bin };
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
  const entries = ['extension.toml', 'languages', 'icon_themes', 'icons'];
  if (!indexOnly) entries.push('grammars/kagari.wasm', 'extension.wasm');
  for (const entry of entries) {
    await cp(path.join(stage.extensionDirectory, entry), path.join(installed, entry), { recursive: true });
  }
  await writeFile(path.join(config, 'settings.json'), JSON.stringify({
    telemetry: { metrics: false, diagnostics: false }, auto_update: false, disable_ai: true,
    auto_install_extensions: { html: false }, auto_update_extensions: { [manifest.id]: false },
    session: { trust_all_worktrees: true }, // Only the checked-in fixture is opened in this disposable profile.
    languages: { Kagari: { enable_language_server: !indexOnly, format_on_save: 'off' } },
    lsp: { [server]: { binary: workspace?.binary, settings: workspace?.settings } },
    theme: 'One Dark', restore_on_startup: 'none',
  }, null, 2) + '\n');
  await writeFile(path.join(config, 'keymap.json'), JSON.stringify([
    { context: 'Editor', bindings: { f12: 'editor::GoToDefinition' } },
  ]) + '\n');
  return { manifest, userData, installed, temporary };
}

function fileUriKey(uri) {
  return windows ? uri?.replace(/^file:\/\/\/([A-Z]):/, (_, drive) => `file:///${drive.toLowerCase()}:`) : uri;
}

function completionEvidence(frames, client, respond, sourceUri, position) {
  const requests = client.filter(({ method, params }) => method === 'textDocument/completion'
    && fileUriKey(params.textDocument.uri) === sourceUri && params.position.line === position.line
    && params.position.character === position.character);
  for (const request of requests) {
    const reply = respond(request);
    const items = Array.isArray(reply?.result) ? reply.result : reply?.result?.items;
    const item = items?.find(({ label }) => label === 'answer');
    if (!item) continue;
    const resolve = client.find(({ method, params }) => method === 'completionItem/resolve'
      && params.data?.stamp === item.data?.stamp);
    const changed = frames.slice(frames.findIndex(({ message }) => message === reply) + 1)
      .some(({ direction, message }) => direction === 'client' && message.method === 'textDocument/didChange'
        && fileUriKey(message.params.textDocument.uri) === sourceUri);
    return { completionItem: item, completionResolve: respond(resolve), completionChanged: changed };
  }
  return {};
}

function requestEvidence(frames, workspace) {
  const fromZed = frames.filter(({ direction }) => direction === 'client').map(({ message }) => message);
  const fromAnalyzer = frames.filter(({ direction }) => direction === 'server').map(({ message }) => message);
  const responseTo = request => request && fromAnalyzer.find(({ id, method }) => method === undefined && id === request.id);
  const sourceUri = fileUriKey(pathToFileURL(workspace.source).href);
  const initializeRequest = fromZed.find(({ method }) => method === 'initialize');
  const open = (uri) => fromZed.find(({ method, params }) => method === 'textDocument/didOpen'
    && fileUriKey(params.textDocument.uri) === fileUriKey(uri) && params.textDocument.languageId === 'kagari');
  const definitionRequest = fromZed.find(({ method, params }) => method === 'textDocument/definition'
    && fileUriKey(params.textDocument.uri) === sourceUri);
  const definition = responseTo(definitionRequest);
  const targetOpen = open(workspace.expected.uri);
  const settings = fromZed.find(({ method }) => method === 'workspace/didChangeConfiguration')?.params.settings;
  return {
    clientInfo: initializeRequest?.params.clientInfo, initialize: responseTo(initializeRequest), settings,
    snippetSupport: initializeRequest?.params.capabilities?.textDocument?.completion?.completionItem?.snippetSupport,
    didOpen: Boolean(open(sourceUri)), definitionRequest, definition,
    targetOpened: Boolean(definition && targetOpen && frames.findIndex(({ message }) => message === targetOpen)
      > frames.findIndex(({ message }) => message === definition)),
    ...(workspace.completion && completionEvidence(frames, fromZed, responseTo, sourceUri, workspace.completion.position)),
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
        if (workspace.completion) {
          if (evidence.completionChanged && evidence.completionResolve?.result
            && await readOptional(workspace.source) === workspace.completion.expected) {
            evidence.completionApplied = true;
            break;
          }
        } else if (workspace.indentation) {
          if (evidence.didOpen && frames.some(({ direction, message }) => direction === 'client'
            && message.method === 'textDocument/didChange'
            && fileUriKey(message.params.textDocument.uri) === fileUriKey(pathToFileURL(workspace.source).href))
            && await readOptional(workspace.source) === workspace.indentation.expected) {
            evidence.indentationApplied = true;
            break;
          }
        } else if (evidence.targetOpened || evidence.definition?.result === null || evidence.definition?.error) break;
        if (evidence.initialize?.result && evidence.didOpen && nativePid > 1 && !inputSent) {
          inputSent = true;
          if (workspace.completion) console.log('[zed-host] Show completions at the probe cursor, accept answer, then save the isolated file.');
          else if (workspace.indentation) console.log('[zed-host] Press Enter at the probe cursor, move to the end of the line and left twice, then press Enter and save.');
          else if (manual) console.log('[zed-host] Press F12 on the answer() call in the isolated Zed window.');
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
      + '[--analyzer=<binary>] [--binary-setting] [--manual] [--completion=addParentheses|fillArguments|none | --indent] [--duration-ms=30000]');
    return;
  }
  const { option, durationMs, indexOnly, download, manual, useBinarySetting, completion, indent } = parseOptions(args);
  const zed = await zedExecutable(option('cli'));
  const stage = option('build-json') ? JSON.parse(await readFile(option('build-json'), 'utf8'))
    : indexOnly ? await stageZed() : await buildZed({ sdkPath: option('sdk'), wsl: option('wsl'), download });
  const directory = await productDirectory(undefined, 'zed-host-');
  const analyzerPath = path.resolve(option('analyzer')
    ?? path.join(repository, 'target', 'release', windows ? server + '.exe' : server));
  const workspace = indexOnly ? undefined : await prepareWorkspace(directory, analyzerPath, useBinarySetting, completion, indent);
  const host = await prepareHost(stage, directory, workspace, indexOnly);
  const sample = workspace?.source ?? path.join(directory, 'standalone-雪.kgr');
  if (!workspace) await writeFile(sample, 'fn main() {\r\n    val answer = 42;\r\n}\r\n');
  const position = workspace?.completion?.position ?? workspace?.indentation?.position ?? fixturePosition;
  const sourcePosition = `${sample}:${position.line + 1}:${position.character + 1}`;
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
  for (const name of ['Kagari Light', 'Kagari Dark']) {
    assert.equal(index.icon_themes?.[name]?.extension, host.manifest.id,
      `Actual Zed did not register ${name}; inspect ${directory}`);
  }
  if (indexOnly) {
    console.log('[zed-host] Metadata indexed; native grammar and LSP acceptance are pending.');
    process.exitCode = 2;
    return;
  }

  assert.ok(result.grammarLoadFinished, `Actual Zed did not complete grammar load; inspect ${directory}`);
  assert.ok(evidence.clientInfo?.name === 'Zed' && evidence.initialize?.result?.serverInfo?.name === server
    && evidence.initialize.result.capabilities.definitionProvider && evidence.didOpen,
    `Actual Zed did not initialize Kagari and open the fixture; inspect ${directory}`);
  assert.deepEqual(evidence.settings, workspace.settings,
    `Actual Zed did not forward the Kagari settings; inspect ${directory}`);
  if (workspace.indentation) {
    assert.ok(evidence.indentationApplied, `Zed did not indent the array item and dedent the closer; inspect ${directory}`);
    console.log('[zed-host] Actual Zed placed the array item and closer at their syntax-derived indentation');
    return;
  }
  if (workspace.completion) {
    const { snippets, range } = workspace.completion;
    const item = evidence.completionItem;
    assert.equal(evidence.snippetSupport, true);
    assert.equal(evidence.initialize.result.capabilities.completionProvider?.resolveProvider, true);
    assert.equal(item?.insertTextFormat ?? 1, snippets ? 2 : 1);
    assert.deepEqual(item?.textEdit, { range, newText: snippets ? 'answer()$0' : 'answer' });
    assert.match(item.detail, /fn.*i32/);
    assert.equal(item.documentation, undefined);
    const resolved = evidence.completionResolve?.result;
    assert.equal(resolved?.documentation?.value, 'Provides the answer for the editor smoke test.');
    assert.deepEqual(resolved.textEdit, item.textEdit);
    assert.ok(evidence.completionApplied, `Zed did not insert and save the selected completion; inspect ${directory}`);
    console.log(`[zed-host] Actual Zed completed answer with callableSnippets=${completion}`);
    return;
  }
  assert.deepEqual(evidence.definitionRequest?.params.position, fixturePosition,
    `Actual Zed did not request definition at the fixture call; inspect ${directory}`);
  assert.deepEqual({ ...evidence.definition?.result, uri: fileUriKey(evidence.definition?.result?.uri) },
    { ...workspace.expected, uri: fileUriKey(workspace.expected.uri) },
    `Actual Zed's definition response must identify the exact declaration; inspect ${directory}`);
  assert.ok(evidence.targetOpened, `Actual Zed did not open the definition file after the response; inspect ${directory}`);
  console.log(`[zed-host] Actual Zed initialized Kagari and jumped to ${JSON.stringify(workspace.expected)}`);
}

main().catch((error) => { console.error(error); process.exitCode = 1; });
