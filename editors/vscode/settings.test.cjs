const assert = require('node:assert/strict');
const { mkdir, mkdtemp, rm, writeFile } = require('node:fs/promises');
const Module = require('node:module');
const path = require('node:path');
const { mock, test } = require('node:test');
const { setImmediate: nextTurn } = require('node:timers/promises');
const { AbstractMessageReader, AbstractMessageWriter, Emitter } = require('vscode-languageserver-protocol/node');
const transport = require('./transport.cjs');

const configuration = 'workspace/didChangeConfiguration';
const listeners = new Set();
const settings = { 'checkOnSave.mode': 'off' };
const diagnostics = new Set();
const log = [];
const noop = () => {};
const disposable = { dispose: noop };
let provider, factory;
const vscode = {
  version: '1.142.0', env: { appName: 'Code', language: 'en' },
  CancellationError: Error, EventEmitter: Emitter, CodeActionKind: {},
  CallHierarchyItem: class {}, CodeAction: class {}, CodeLens: class {}, CompletionItem: class {},
  Diagnostic: class {}, DocumentLink: class {}, InlayHint: class {}, TypeHierarchyItem: class {},
  SymbolInformation: class {},
  commands: { registerCommand: () => disposable },
  debug: {
    registerDebugConfigurationProvider(type, value) {
      assert.equal(type, 'kagari');
      provider = value;
      return { dispose() { provider = undefined; } };
    },
    registerDebugAdapterDescriptorFactory(type, value) {
      assert.equal(type, 'kagari');
      factory = value;
      return { dispose() { factory = undefined; } };
    },
  },
  DebugAdapterExecutable: class {
    constructor(command, args, options) { Object.assign(this, { command, args, options }); }
  },
  DebugAdapterServer: class {
    constructor(port, host) { Object.assign(this, { port, host }); }
  },
  languages: {
    createDiagnosticCollection() {
      const collection = { dispose: () => diagnostics.delete(collection) };
      diagnostics.add(collection);
      return collection;
    },
  },
  window: {
    createOutputChannel: () => ({ appendLine: line => log.push(line), dispose: noop }),
    showErrorMessage: async () => {},
  },
  workspace: {
    isTrusted: true,
    textDocuments: [], onDidOpenTextDocument: noop, onDidChangeTextDocument: noop, onDidCloseTextDocument: noop,
    createFileSystemWatcher: () => ({ onDidCreate: noop, onDidChange: noop, onDidDelete: noop, dispose: noop }),
    getConfiguration: () => ({ get: (key, fallback) => settings[key] ?? fallback }),
    onDidChangeConfiguration(listener) {
      listeners.add(listener);
      return { dispose: () => listeners.delete(listener) };
    },
  },
};

function change(key, value) {
  settings[key] = value;
  const path = `kagari.${key}`;
  for (const listener of [...listeners]) {
    listener({ affectsConfiguration: section => path === section || path.startsWith(`${section}.`) });
  }
}

// Substitute only the host API and server transport. The installed language client
// owns initialization, automatic recovery and every message written below.
let connect;
const load = Module._load;
const host = mock.method(Module, '_load', function (id, ...args) {
  return id === 'vscode' ? vscode : load.call(this, id, ...args);
});
const options = mock.method(transport, 'serverOptions', () => () => connect());
const extension = require('./extension.cjs');
host.mock.restore();
options.mock.restore();

function connection() {
  const messages = [];
  let settingsWrite;
  const initialize = Promise.withResolvers();
  const initialized = Promise.withResolvers();
  const written = Promise.withResolvers();
  const reader = new AbstractMessageReader();
  reader.listen = receive => {
    reader.receive = receive;
    return disposable;
  };
  const writer = new AbstractMessageWriter();
  writer.end = noop;
  writer.write = async message => {
    // The client's trace listener also runs for every configuration change.
    if (message.method !== '$/setTrace') messages.push(message);
    const reply = result => reader.receive({ jsonrpc: '2.0', id: message.id, result });
    if (message.method === 'initialize') initialize.resolve(() => reply({ capabilities: {} }));
    if (message.method === 'initialized') {
      initialized.resolve();
      await written.promise;
    }
    if (message.method === configuration) await settingsWrite;
    if (message.method === 'shutdown') reply(null);
  };
  connect = async () => ({ reader, writer });
  return {
    close: () => reader.fireClose(),
    holdSettingsUntil(promise) { settingsWrite = promise; },
    async start(beforeReply = noop, whileWriting = noop) {
      const accept = await initialize.promise;
      beforeReply();
      accept();
      await initialized.promise;
      await whileWriting();
      written.resolve();
      await nextTurn();
    },
    assertSettings(snippets, stopped = false) {
      const methods = messages.map(message => message.method);
      assert.deepEqual(methods, ['initialize', 'initialized', ...snippets.map(() => configuration),
        ...(stopped ? ['shutdown', 'exit'] : [])]);
      assert.deepEqual(messages.filter(message => message.method === configuration).map(({ params }) => {
        const { completion, checkOnSave } = params.settings.kagari;
        return [completion.callableSnippets, checkOnSave.mode];
      }), snippets.map(value => [value, 'off']));
    },
  };
}

function activate(t) {
  settings['completion.callableSnippets'] = 'none';
  log.length = 0;
  const subscriptions = [];
  t.after(async () => {
    await extension.deactivate();
    assert.equal(listeners.size, 0);
    assert.equal(diagnostics.size, 0);
    for (const subscription of subscriptions) subscription.dispose();
    assert.equal(provider, undefined);
    assert.equal(factory, undefined);
  });
  return extension.activate({ subscriptions, extension: { packageJSON: require('./package.json') } });
}

test('untrusted activation starts neither analyzer nor debugger', async t => {
  vscode.workspace.isTrusted = false;
  t.after(() => { vscode.workspace.isTrusted = true; });
  await activate(t);
  assert.equal(listeners.size, 0);
  assert.equal(factory, undefined);
});

test('debugger stays available without an analyzer and separates launch, attach and LSP settings', async t => {
  connect = async () => { throw new Error('missing analyzer'); };
  settings['server.debugTcpAddress'] = '127.0.0.1:9257';
  vscode.window.activeTextEditor = { document: { languageId: 'kagari' } };
  t.after(() => {
    delete settings['server.debugTcpAddress'];
    delete settings['debug.kgPath'];
    delete vscode.window.activeTextEditor;
    vscode.workspace.isTrusted = true;
  });
  await activate(t);
  const defaults = provider.resolveDebugConfiguration(undefined, {});
  assert.equal(defaults.program, '${file}');
  const root = path.resolve('workspace');
  const resolve = config => provider.resolveDebugConfigurationWithSubstitutedVariables({ uri: { fsPath: root } }, config);
  const descriptor = configuration => factory.createDebugAdapterDescriptor({ configuration });
  const source = resolve({ ...defaults, program: 'nested/main.kgr' });
  assert.equal(source.program, path.join(root, 'nested', 'main.kgr'));
  let fallback = 'kg';
  if (process.platform === 'win32') {
    const artifacts = path.resolve(__dirname, '../../target/editors');
    await mkdir(artifacts, { recursive: true });
    const tools = await mkdtemp(path.join(artifacts, 'kg tools '));
    const savedPath = process.env.PATH;
    t.after(() => {
      process.env.PATH = savedPath;
      return rm(tools, { recursive: true, force: true });
    });
    process.env.PATH = '.';
    await assert.rejects(descriptor(source), /No kg.exe on PATH/);
    fallback = path.join(tools, 'kg.exe');
    await writeFile(fallback, 'test executable');
    process.env.PATH = `.;"${tools}"`;
  }
  assert.deepEqual(await descriptor(source), new vscode.DebugAdapterExecutable(fallback, ['dap'], { cwd: path.join(root, 'nested') }));
  const kg = path.resolve('my tools', 'kg');
  settings['debug.kgPath'] = kg;
  for (const ext of ['kbc', 'kapp']) {
    const program = path.resolve('outside folder', `app.${ext}`);
    assert.deepEqual(await descriptor(resolve({ ...defaults, program, kgPath: 'ignored' })),
      new vscode.DebugAdapterExecutable(kg, ['dap'], { cwd: path.dirname(program) }));
  }
  settings['debug.kgPath'] = './kg';
  await assert.rejects(descriptor(source), /absolute path/);
  for (const program of ['', undefined, 1, 'app.txt']) await assert.rejects(descriptor(resolve({ ...defaults, program })), /\.kgr/);
  const attach = address => descriptor({ request: 'attach', address });
  assert.deepEqual(await attach('localhost:5555'), new vscode.DebugAdapterServer(5555, '127.0.0.1'));
  assert.deepEqual(await attach('[::1]:65535'), new vscode.DebugAdapterServer(65535, '::1'));
  for (const bad of [undefined, ['127.0.0.1:4711'], 'host:123', '192.0.2.1:4711', '[::]:1', '127.0.0.1:0', '127.0.0.1:65536']) {
    await assert.rejects(attach(bad), /Kagari attach address requires a loopback/);
  }
  assert.throws(() => resolve({ ...source, debugServer: 4711 }), /debugServer/);
  assert.throws(() => resolve({ ...source, noDebug: true }), /Start Debugging/);
  await assert.rejects(descriptor({ request: 'unknown' }), /launch or attach/);
  vscode.workspace.isTrusted = false;
  await assert.rejects(descriptor(source), /trusted workspace/);
  await assert.rejects(attach('127.0.0.1:5555'), /trusted workspace/);
});

test('settings follow initialized on startup, automatic recovery and explicit replacement', { timeout: 5000 }, async t => {
  const first = connection();
  const activation = activate(t);
  await first.start();
  await activation;
  first.assertSettings(['none']);
  const activeListeners = listeners.size;

  const recovered = connection();
  first.close();
  await recovered.start();
  first.assertSettings(['none']);
  recovered.assertSettings(['none']);
  assert.equal(listeners.size, activeListeners);
  change('completion.callableSnippets', 'fillArguments');
  await nextTurn();
  recovered.assertSettings(['none', 'fillArguments']);

  const replacement = connection();
  change('completion.callableSnippets', 'none'); // Queued on the retiring connection.
  change('server.path', 'replacement');
  await replacement.start(
    () => change('completion.callableSnippets', 'fillArguments'),
    () => change('completion.callableSnippets', 'addParentheses'));
  recovered.assertSettings(['none', 'fillArguments'], true);
  replacement.assertSettings(['addParentheses']);
  assert.equal(listeners.size, activeListeners);
  change('completion.callableSnippets', 'none');
  await nextTurn();
  replacement.assertSettings(['addParentheses', 'none']);
});

test('automatic recovery coalesces changes and cannot revive a disposed client', { timeout: 5000 }, async t => {
  const first = connection();
  const activation = activate(t);
  await first.start();
  await activation;
  const blocked = Promise.withResolvers();
  first.holdSettingsUntil(blocked.promise);
  change('completion.callableSnippets', 'fillArguments');
  await nextTurn();
  change('completion.callableSnippets', 'none');
  await nextTurn();
  first.assertSettings(['none', 'fillArguments']);

  const recovered = connection();
  first.close();
  await recovered.start(
    () => change('completion.callableSnippets', 'addParentheses'),
    () => change('completion.callableSnippets', 'fillArguments'));
  // Releasing the old queue must not send another snapshot on the new connection.
  blocked.resolve();
  await nextTurn();
  recovered.assertSettings(['fillArguments']);

  const retiring = connection();
  recovered.close();
  let stopped;
  await retiring.start(() => { stopped = extension.deactivate(); });
  await stopped;
  retiring.assertSettings([], true);
});

test('a late initialized write cannot register hooks on the next recovery', { timeout: 5000 }, async t => {
  const first = connection();
  const activation = activate(t);
  await first.start();
  await activation;
  const activeListeners = listeners.size;

  const stale = connection();
  first.close();
  let survivor, survivingListeners;
  await stale.start(noop, async () => {
    survivor = connection();
    stale.close();
    await survivor.start(() => change('completion.callableSnippets', 'fillArguments'));
    survivor.assertSettings(['fillArguments']);
    assert.equal(listeners.size, activeListeners);
    survivingListeners = new Set(listeners);
  });
  stale.assertSettings([]);
  survivor.assertSettings(['fillArguments']);
  assert.deepEqual(listeners, survivingListeners);
  change('completion.callableSnippets', 'none');
  await nextTurn();
  survivor.assertSettings(['fillArguments', 'none']);
});

test('failed start releases diagnostics and only server settings retry it', { timeout: 5000 }, async t => {
  connect = async () => { throw new Error('failed spawn'); };
  await activate(t);
  assert.ok(log.includes('Kagari language server: failed spawn'));
  assert.equal(diagnostics.size, 0);
  assert.equal(listeners.size, 1);
  const retry = connection();
  change('completion.callableSnippets', 'fillArguments');
  await nextTurn();
  assert.equal(diagnostics.size, 0);
  change('server.path', 'retry');
  await retry.start();
  retry.assertSettings(['fillArguments']);
});
