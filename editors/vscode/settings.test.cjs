const assert = require('node:assert/strict');
const { mkdir, mkdtemp, rm, writeFile } = require('node:fs/promises');
const Module = require('node:module');
const path = require('node:path');
const { mock, test } = require('node:test');
const { setImmediate: nextTurn } = require('node:timers/promises');
const { AbstractMessageReader, AbstractMessageWriter, CancellationToken, Emitter } = require('vscode-languageserver-protocol/node');
const transport = require('./transport.cjs');

const configuration = 'workspace/didChangeConfiguration';
const listeners = new Set();
const selectionListeners = new Set();
const settings = { 'checkOnSave.mode': 'off' };
const diagnostics = new Set();
const commands = new Map();
const lensCommands = ['kagari.peekReferences', 'kagari.run', 'kagari.debug', 'kagari.runTests'];
const log = [];
const noop = () => {};
const disposable = { dispose: noop };
let provider, factory, completionProvider, lensProvider, onTypeProvider;

class Position {
  constructor(line, character) { Object.assign(this, { line, character }); }
  compareTo(other) { return this.line - other.line || this.character - other.character; }
  isAfter(other) { return this.compareTo(other) > 0; }
  isEqual(other) { return this.compareTo(other) === 0; }
}
const vscode = {
  version: '1.142.0', env: { appName: 'Code', language: 'en' },
  CancellationError: Error, EventEmitter: Emitter, CodeActionKind: {},
  CallHierarchyItem: class {}, CodeAction: class {}, CodeLens: class { constructor(range) { this.range = range; } },
  CompletionItem: class { constructor(label) { this.label = label; } },
  CompletionTriggerKind: { Invoke: 0, TriggerCharacter: 1, TriggerForIncompleteCompletions: 2 },
  SnippetString: class { constructor(value) { this.value = value; } },
  TextEdit: class { constructor(range, newText) { Object.assign(this, { range, newText }); } },
  Position,
  TextEditorSelectionChangeKind: { Keyboard: 1, Mouse: 2, Command: 3 },
  Range: class {
    constructor(line, character, endLine, endCharacter) {
      this.start = new Position(line, character);
      this.end = new Position(endLine, endCharacter);
    }
  },
  Selection: class {
    constructor(anchor, active) {
      Object.assign(this, { anchor, active });
      [this.start, this.end] = anchor.isAfter(active) ? [active, anchor] : [anchor, active];
    }
  },
  Diagnostic: class {}, DocumentLink: class {}, InlayHint: class {}, TypeHierarchyItem: class {},
  SymbolInformation: class {},
  commands: {
    registerCommand(name, handler) {
      assert.ok(!commands.has(name), `Duplicate command ${name}`);
      commands.set(name, handler);
      return { dispose: () => commands.delete(name) };
    },
  },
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
    registerOnTypeFormattingEditProvider(selector, provider, ...triggers) {
      assert.equal(onTypeProvider, undefined);
      onTypeProvider = { selector, provider, triggers };
      return { dispose() { onTypeProvider = undefined; } };
    },
    registerCodeLensProvider(selector, value) {
      lensProvider = value;
      return { dispose() { lensProvider = undefined; } };
    },
    registerCompletionItemProvider(selector, value) {
      completionProvider = value;
      return { dispose() { completionProvider = undefined; } };
    },
    createDiagnosticCollection() {
      const collection = { dispose: () => diagnostics.delete(collection) };
      diagnostics.add(collection);
      return collection;
    },
  },
  Uri: { file: fsPath => ({ scheme: 'file', fsPath }) },
  window: {
    onDidChangeTextEditorSelection(listener) {
      selectionListeners.add(listener);
      return { dispose: () => selectionListeners.delete(listener) };
    },
    createOutputChannel: () => ({ appendLine: line => log.push(line), dispose: noop }),
    showErrorMessage: async () => {},
  },
  workspace: {
    getWorkspaceFolder: () => undefined,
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

function connection({ completion, lens, onType, syntax } = {}) {
  const messages = [];
  let pendingRequest = Promise.withResolvers();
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
    if (message.method === 'initialize') initialize.resolve(() => reply({
      capabilities: {
        ...(completion && { completionProvider: { resolveProvider: true } }),
        ...(lens && { codeLensProvider: { resolveProvider: true } }),
        ...(onType && { documentOnTypeFormattingProvider: onType }),
        ...(syntax && { experimental: { kagari: syntax } }),
      },
    }));
    if (['kagari/joinLines', 'kagari/moveItem', 'textDocument/onTypeFormatting'].includes(message.method)) {
      pendingRequest.resolve({ method: message.method, params: message.params, reply });
    }
    if (message.method === 'textDocument/codeLens') reply([{ range: lens.range, data: lens.data }]);
    if (message.method === 'codeLens/resolve') reply({ ...message.params, command: lens.command });
    if (message.method === 'textDocument/completion') reply([completion]);
    if (message.method === 'completionItem/resolve') reply(message.params);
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
    async nextRequest() {
      const request = await pendingRequest.promise;
      pendingRequest = Promise.withResolvers();
      return request;
    },
    resolvedItem: () => messages.find(message => message.method === 'completionItem/resolve')?.params,
    codeLensSettings: () => messages.filter(message => message.method === configuration)
      .map(message => message.params.settings.kagari.codeLens),
    holdSettingsUntil(promise) { settingsWrite = promise; },
    async start(beforeReply = noop, whileWriting = noop) {
      const accept = await initialize.promise;
      const { capabilities } = messages[0].params;
      assert.deepEqual(capabilities.experimental.kagari.commands, lensCommands);
      assert.equal(capabilities.workspace.codeLens.refreshSupport, true);
      assert.equal(capabilities.textDocument.onTypeFormatting.dynamicRegistration, true);
      for (const name of lensCommands) assert.ok(commands.has(name), name);
      beforeReply();
      accept();
      await initialized.promise;
      await whileWriting();
      written.resolve();
      await nextTurn();
    },
    assertSettings(snippets, stopped = false, postfix = snippets.map(() => true)) {
      const methods = messages.map(message => message.method);
      assert.deepEqual(methods, ['initialize', 'initialized', ...snippets.map(() => configuration),
        ...(stopped ? ['shutdown', 'exit'] : [])]);
      assert.deepEqual(messages.filter(message => message.method === configuration).map(({ params }) => {
        const { completion, checkOnSave } = params.settings.kagari;
        return [completion, checkOnSave.mode];
      }), snippets.map((callableSnippets, i) => [{ callableSnippets, postfix: { enable: postfix[i] } }, 'off']));
    },
  };
}

function activate(t) {
  settings['completion.callableSnippets'] = 'none';
  delete settings['completion.postfix.enable'];
  log.length = 0;
  const subscriptions = [];
  t.after(async () => {
    await extension.deactivate();
    assert.equal(listeners.size, 0);
    assert.equal(selectionListeners.size, 0);
    assert.equal(diagnostics.size, 0);
    for (const subscription of subscriptions) subscription.dispose();
    assert.equal(provider, undefined);
    assert.equal(factory, undefined);
    assert.equal(completionProvider, undefined);
    assert.equal(lensProvider, undefined);
    assert.equal(onTypeProvider, undefined);
    assert.equal(commands.size, 0);
  });
  return extension.activate({ subscriptions, extension: { packageJSON: require('./package.json') } });
}

test('untrusted activation starts neither analyzer nor debugger', async t => {
  vscode.workspace.isTrusted = false;
  t.after(() => { vscode.workspace.isTrusted = true; });
  await activate(t);
  assert.equal(listeners.size, 0);
  assert.equal(commands.size, 0);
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

test('package CodeLens resolution filters manifests outside the source folder', { timeout: 5000 }, async t => {
  const root = path.resolve('project');
  const target = { file: path.join(root, 'main.kgr'), manifest: path.join(root, 'Kagari.toml'), package: 'app' };
  const lens = {
    range: { start: { line: 0, character: 3 }, end: { line: 0, character: 7 } },
    data: { id: 1 }, command: { command: 'kagari.runTests', title: 'Run Tests', arguments: [target] },
  };
  const server = connection({ lens });
  const activation = activate(t);
  await server.start();
  await activation;
  const [initial] = await lensProvider.provideCodeLenses({ uri: 'file:///main.kgr' }, CancellationToken.None);
  const resolve = () => lensProvider.resolveCodeLens(initial, CancellationToken.None);
  assert.equal(await resolve(), undefined);
  t.mock.method(vscode.workspace, 'getWorkspaceFolder', uri => {
    assert.equal(uri.fsPath, target.file);
    return { uri: vscode.Uri.file(root) };
  });
  assert.deepEqual((await resolve()).command, lens.command);
  target.manifest = path.resolve('project-other', 'Kagari.toml');
  assert.equal(await resolve(), undefined);
  lens.command = { command: 'kagari.peekReferences', title: '1 reference', arguments: [] };
  assert.deepEqual((await resolve()).command, lens.command);
});

test('CodeLens capabilities survive recovery independently of live runnable settings', { timeout: 5000 }, async t => {
  const file = path.resolve('stand alone.kgr');
  const lens = {
    range: { start: { line: 0, character: 3 }, end: { line: 0, character: 7 } },
    data: { id: 1 }, command: { command: 'kagari.run', title: 'Run', arguments: [{ file }] },
  };
  const first = connection();
  const activation = activate(t);
  await first.start();
  await activation;
  assert.equal(first.codeLensSettings()[0].runnables, false);
  change('codeLens.references', true);
  change('codeLens.implementations', false);
  change('codeLens.runnables', true);
  await nextTurn();
  const enabled = { references: true, implementations: false, runnables: true };
  assert.deepEqual(first.codeLensSettings().at(-1), enabled);
  const recovered = connection({ lens });
  first.close();
  await recovered.start();
  assert.deepEqual(recovered.codeLensSettings(), [enabled]);
  const [initial] = await lensProvider.provideCodeLenses({ uri: 'file:///main.kgr' }, CancellationToken.None);
  assert.deepEqual(initial.data, lens.data);
  const resolved = await lensProvider.resolveCodeLens(initial, CancellationToken.None);
  assert.deepEqual(resolved.command, lens.command);
  change('codeLens.runnables', undefined);
  await nextTurn();
  assert.deepEqual(recovered.codeLensSettings().at(-1), { ...enabled, runnables: false });
  await assert.rejects(commands.get(resolved.command.command)(...resolved.command.arguments), /disabled/);
  delete settings['codeLens.references'];
  delete settings['codeLens.implementations'];
});

test('postfix opt-out survives callable changes and recovery until reset', { timeout: 5000 }, async t => {
  const first = connection();
  const activation = activate(t);
  await first.start();
  await activation;
  change('completion.postfix.enable', false);
  await nextTurn();
  change('completion.callableSnippets', 'fillArguments');
  await nextTurn();
  first.assertSettings(['none', 'none', 'fillArguments'], false, [true, false, false]);

  const recovered = connection();
  first.close();
  await recovered.start();
  change('completion.postfix.enable', undefined);
  await nextTurn();
  recovered.assertSettings(['fillArguments', 'fillArguments'], false, [false, true]);
});

test('postfix lookup and split edits round-trip through the language client and middleware', { timeout: 5000 }, async t => {
  const point = character => ({ line: 2, character });
  const issued = {
    label: 'if', kind: 15, filterText: 'if', sortText: '9_if', insertTextFormat: 2,
    textEdit: { range: { start: point(8), end: point(10) }, newText: 'if ifx {\n    $0\n}' },
    additionalTextEdits: [{ range: { start: point(4), end: point(8) }, newText: '' }],
    data: { stamp: 'postfix' },
  };
  const server = connection({ completion: issued });
  const activation = activate(t);
  await server.start();
  await activation;
  const [item] = await completionProvider.provideCompletionItems(
    { uri: 'file:///postfix.kgr' }, point(10), CancellationToken.None, { triggerKind: vscode.CompletionTriggerKind.Invoke });
  assert.equal(item.filterText, 'if');
  assert.deepEqual(item.range, new vscode.Range(2, 8, 2, 10));
  assert.deepEqual(item.insertText, new vscode.SnippetString(issued.textEdit.newText));
  assert.deepEqual(item.additionalTextEdits, [new vscode.TextEdit(new vscode.Range(2, 4, 2, 8), '')]);
  assert.equal(item.command, undefined);
  const resolved = await completionProvider.resolveCompletionItem(item, CancellationToken.None);
  assert.deepEqual(server.resolvedItem(), issued);
  assert.deepEqual(resolved, item);
});

test('language client registers only semicolon and closing brace for on-type formatting', { timeout: 5000 }, async t => {
  const server = connection({ onType: { firstTriggerCharacter: ';', moreTriggerCharacter: ['}'] } });
  const activation = activate(t);
  await server.start();
  await activation;
  const { triggers, selector, provider } = onTypeProvider;
  assert.deepEqual(triggers, [';', '}']);
  assert.deepEqual(selector.map(({ language, scheme }) => [language, scheme]), [['kagari', 'file'], ['kagari', 'untitled']]);
  const uri = 'file:///main.kgr';
  const options = { insertSpaces: false, tabSize: 3 };
  for (const ch of triggers) {
    const result = provider.provideOnTypeFormattingEdits({ uri }, new Position(2, 9), ch, options, CancellationToken.None);
    const { method, params, reply } = await server.nextRequest();
    assert.equal(method, 'textDocument/onTypeFormatting');
    assert.deepEqual(params, { textDocument: { uri }, position: { line: 2, character: 9 }, ch, options });
    reply([{ range: wireRange(2, 3, 2, 4), newText: ' = ' }]);
    assert.deepEqual(await result, [new vscode.TextEdit(new vscode.Range(2, 3, 2, 4), ' = ')]);
  }
  const recovered = connection();
  server.close();
  await recovered.start();
  assert.equal(onTypeProvider, undefined, 'No local triggers when a server omits the provider');
});

function wireRange(line, character, endLine, endCharacter) {
  return { start: { line, character }, end: { line: endLine, character: endCharacter } };
}

function syntaxEditor(t) {
  const document = {
    uri: { scheme: 'untitled', toString: () => 'untitled:probe.kgr' },
    languageId: 'kagari', version: 7, isClosed: false, lines: ['🔥a', '    b', 'c'],
    get lineCount() { return this.lines.length; },
    lineAt(line) { return { text: this.lines[line] }; },
  };
  const editor = {
    document, transactions: [], accept: true,
    selections: [new vscode.Selection(new Position(1, 5), new Position(0, 2))],
    get selection() { return this.selections[0]; },
    set selection(value) { this.selections = [value]; },
    notifySelection(kind) {
      for (const notify of selectionListeners) notify({ textEditor: this, selections: this.selections, kind });
    },
    async edit(build, options) {
      const edits = [];
      build({ replace: (range, text) => edits.push({ range, text }) });
      this.transactions.push({ edits, options });
      if (!this.accept) return false;
      this.beforeApply?.();
      const offset = ({ line, character }) => document.lines.slice(0, line).reduce((n, s) => n + s.length + 2, character);
      let text = document.lines.join('\r\n');
      for (const edit of edits.toReversed()) {
        text = text.slice(0, offset(edit.range.start)) + edit.text + text.slice(offset(edit.range.end));
      }
      document.lines = text.split('\r\n');
      document.version++;
      this.notifySelection();
      await this.afterApply?.();
      return true;
    },
  };
  vscode.window.activeTextEditor = editor;
  t.after(() => { delete vscode.window.activeTextEditor; });
  return editor;
}

test('Join Lines sends a normalized UTF-16 range and commits one CRLF transaction before selecting', { timeout: 5000 }, async t => {
  const server = connection({ syntax: { joinLines: true } });
  const activation = activate(t);
  await server.start();
  await activation;
  const editor = syntaxEditor(t);
  // Code can acknowledge the original reversed selection after the edit starts.
  editor.beforeApply = () => editor.notifySelection(vscode.TextEditorSelectionChangeKind.Command);
  const done = commands.get('kagari.joinLines')();
  const { method, params, reply } = await server.nextRequest();
  assert.equal(method, 'kagari/joinLines');
  const textDocument = { uri: 'untitled:probe.kgr', version: 7 };
  assert.deepEqual(params, { textDocument, range: wireRange(0, 2, 1, 5) });
  reply({ textDocument, edits: [
    { range: wireRange(1, 5, 2, 0), newText: ' ' }, { range: wireRange(0, 3, 1, 4), newText: ' ' },
  ], selection: wireRange(0, 6, 0, 7) });
  await done;
  assert.equal(editor.transactions.length, 1);
  assert.equal(editor.transactions[0].edits.length, 2);
  assert.deepEqual(editor.transactions[0].options, { undoStopBefore: true, undoStopAfter: true });
  assert.deepEqual(editor.document.lines, ['🔥a b c']);
  assert.deepEqual(editor.selection, new vscode.Selection(new Position(0, 6), new Position(0, 7)));
});

test('Move Item supplies only its fixed direction and never selects after a rejected edit', { timeout: 5000 }, async t => {
  const server = connection({ syntax: { moveItem: true } });
  const activation = activate(t);
  await server.start();
  await activation;
  const editor = syntaxEditor(t);
  const cursor = new Position(1, 4);
  editor.selection = new vscode.Selection(cursor, cursor);
  editor.accept = false;
  for (const [command, direction] of [['kagari.moveItemUp', 'up'], ['kagari.moveItemDown', 'down']]) {
    const done = commands.get(command)('ignored');
    const { method, params, reply } = await server.nextRequest();
    assert.equal(method, 'kagari/moveItem');
    assert.deepEqual(params, { textDocument: { uri: 'untitled:probe.kgr', version: 7 }, range: wireRange(1, 4, 1, 4), direction });
    reply(direction === 'up' ? null : { textDocument: params.textDocument,
      edits: [{ range: wireRange(1, 0, 2, 1), newText: 'c\r\n    b' }], selection: wireRange(2, 4, 2, 4) });
    await done;
    assert.equal(editor.transactions.length, direction === 'up' ? 0 : 1);
    assert.deepEqual(editor.selection.active, cursor);
  }
});

test('syntax responses cannot cross document, editor, selection or connection lifetimes', { timeout: 5000 }, async t => {
  const server = connection({ syntax: { joinLines: true } });
  const activation = activate(t);
  const join = commands.get('kagari.joinLines');
  const initial = syntaxEditor(t);
  const waiting = join();
  initial.document.version++;
  await server.start();
  await activation;
  await waiting;
  server.assertSettings(['none']);
  for (const invalidate of [
    editor => { editor.document.version++; },
    editor => { editor.document.isClosed = true; },
    editor => { editor.document = { ...editor.document }; },
    editor => { vscode.window.activeTextEditor = { ...editor }; },
    editor => { editor.selection = new vscode.Selection(editor.selection.active, editor.selection.anchor); },
    editor => { editor.selections.push(editor.selection); },
  ]) {
    const editor = syntaxEditor(t);
    const done = join();
    const { params, reply } = await server.nextRequest();
    invalidate(editor);
    reply({ textDocument: params.textDocument, edits: [{ range: wireRange(0, 3, 1, 4), newText: ' ' }] });
    await done;
    assert.deepEqual(editor.transactions, []);
  }
  const editor = syntaxEditor(t);
  const done = join();
  const { params, reply } = await server.nextRequest();
  const replacement = connection();
  change('server.path', 'new-analyzer');
  reply({ textDocument: params.textDocument, edits: [{ range: wireRange(0, 3, 1, 4), newText: ' ' }] });
  await replacement.start();
  await done;
  assert.deepEqual(editor.transactions, []);
});

test('invalid targets or malformed batches never reach editor.edit', { timeout: 5000 }, async t => {
  const server = connection({ syntax: { joinLines: true } });
  const activation = activate(t);
  await server.start();
  await activation;
  const editor = syntaxEditor(t);
  const join = commands.get('kagari.joinLines');
  const edit = { range: wireRange(0, 3, 1, 4), newText: ' ' };
  for (const invalid of [
    { textDocument: { uri: 'untitled:other.kgr', version: 7 } },
    { textDocument: { uri: 'untitled:probe.kgr', version: 8 } },
    { edits: [] }, { edits: [edit, edit] }, { edits: [edit, { range: wireRange(2, 0, 2, 1) }] },
    ...[wireRange(0, 1, 0, 2), wireRange(1, 3, 1, 2), wireRange(0, -1, 0, 1), wireRange(2, 1, 2, 2)]
      .map(range => ({ edits: [edit, { range, newText: '' }] })),
  ]) {
    const done = join();
    const { params, reply } = await server.nextRequest();
    reply({ textDocument: params.textDocument, edits: [edit], ...invalid });
    await done;
  }
  assert.deepEqual(editor.transactions, []);
});

test('a successful move does not steal the cursor after a gesture or automatic restart', { timeout: 5000 }, async t => {
  const server = connection({ syntax: { moveItem: true } });
  const activation = activate(t);
  await server.start();
  await activation;
  const move = commands.get('kagari.moveItemUp');
  for (const interrupt of ['reverse', 'gesture', 'restart']) {
    const editor = syntaxEditor(t);
    const before = editor.selection;
    const done = move();
    const { params, reply } = await server.nextRequest();
    if (interrupt === 'reverse') {
      editor.beforeApply = () => {
        editor.selection = new vscode.Selection(before.active, before.anchor);
        editor.notifySelection(vscode.TextEditorSelectionChangeKind.Command);
      };
    } else if (interrupt === 'gesture') {
      editor.afterApply = () => {
        editor.selection = new vscode.Selection(new Position(0, 0), new Position(0, 0));
        editor.notifySelection(vscode.TextEditorSelectionChangeKind.Mouse);
      };
    } else {
      editor.afterApply = async () => {
        const recovered = connection({ syntax: { joinLines: true } });
        server.close();
        await recovered.start();
        await move();
        recovered.assertSettings(['none']);
      };
    }
    reply({ textDocument: params.textDocument, edits: [{ range: wireRange(0, 0, 1, 5), newText: '    b\r\n🔥a' }],
      selection: wireRange(0, 4, 0, 5) });
    await done;
    assert.deepEqual(editor.document.lines, ['    b', '🔥a', 'c']);
    const expected = { reverse: before.anchor, gesture: new Position(0, 0), restart: before.active };
    assert.deepEqual(editor.selection.active, expected[interrupt]);
    assert.equal(selectionListeners.size, 0);
  }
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
