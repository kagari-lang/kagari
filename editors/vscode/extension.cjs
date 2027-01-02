const { availableParallelism } = require('node:os');
const vscode = require('vscode');
const { LanguageClient, RevealOutputChannelOn } = require('vscode-languageclient/node');
const { registerDebugger } = require('./debugger.cjs');
const { runnableCommands, resolveCodeLens } = require('./runnables.cjs');
const { registerSyntaxCommands } = require('./syntax.cjs');
const { serverOptions } = require('./transport.cjs');

// vscode-languageclient advertises only the built-in modifiers. Include
// the additional one registered for Kagari themes in the extension manifest.
class KagariLanguageClient extends LanguageClient {
  // In the pinned 9.0.1 client, a closed connection's `initialized` write can
  // finish after recovery. These internal hooks still receive its identity;
  // the static features themselves see only the latest server capabilities.
  hookFileEvents(connection) {
    if (connection === this.activeConnection()) super.hookFileEvents(connection);
  }

  hookConfigurationChanged(connection) {
    if (connection === this.activeConnection()) super.hookConfigurationChanged(connection);
  }

  initializeFeatures(connection) {
    if (connection === this.activeConnection()) super.initializeFeatures(connection);
  }

  fillInitializeParams(params) {
    super.fillInitializeParams(params);
    const tokens = params.capabilities.textDocument?.semanticTokens;
    if (tokens && !tokens.tokenModifiers.includes('mutable')) {
      tokens.tokenModifiers = [...tokens.tokenModifiers, 'mutable'];
    }
  }
}

const lensCommands = { 'kagari.peekReferences': peekReferences, ...runnableCommands };

let active;
let restartListener;

function schedulerSettings(settings) {
  const mode = settings.get('checkOnSave.mode', 'inProcess');
  const checkOnSave = mode === 'external'
    ? { mode, command: settings.get('checkOnSave.command') }
    : { mode };
  return {
    lintEnabled: settings.get('lint.enabled'),
    completion: {
      callableSnippets: settings.get('completion.callableSnippets', 'addParentheses'),
      postfix: { enable: settings.get('completion.postfix.enable', true) },
    },
    format: {
      maxWidth: settings.get('format.maxWidth') ?? undefined,
    },
    inlayHints: {
      parameterNames: settings.get('inlayHints.parameterNames'),
      bindingTypes: settings.get('inlayHints.bindingTypes'),
      closureParameterTypes: settings.get('inlayHints.closureParameterTypes'),
      chainedTypes: settings.get('inlayHints.chainedTypes'),
    },
    codeLens: {
      references: settings.get('codeLens.references'),
      implementations: settings.get('codeLens.implementations'),
      runnables: settings.get('codeLens.runnables', false),
    },
    checkOnSave,
    maxCheckThreads: settings.get('checkOnSave.maxThreads') ?? Math.max(1, Math.floor(availableParallelism() / 2)),
  };
}

function settingsFeature(client) {
  let listener;
  let retired = false;
  return {
    fillClientCapabilities(capabilities) {
      const experimental = capabilities.experimental ??= {};
      const kagari = experimental.kagari ??= {};
      kagari.commands = Object.keys(lensCommands);
    },
    getState: () => ({ kind: 'static' }),

    // In vscode-languageclient 9, Running precedes `initialized`. This hook
    // follows its write on every connection, including automatic restarts.
    initialize() {
      if (retired) return;
      let pending = Promise.resolve();
      let queued = false;
      function update() {
        if (queued) return;
        queued = true;
        pending = pending.then(async () => {
          queued = false;
          if (listener !== current) return;
          const kagari = schedulerSettings(vscode.workspace.getConfiguration('kagari'));
          await client.sendNotification('workspace/didChangeConfiguration', { settings: { kagari } });
        }).catch(error => client.error('Sending Kagari settings failed', error, false));
      }
      const current = vscode.workspace.onDidChangeConfiguration(change => {
        if (change.affectsConfiguration('kagari') && !change.affectsConfiguration('kagari.server')) update();
      });
      listener = current;
      update();
    },

    clear() {
      listener?.dispose();
      listener = undefined;
    },

    dispose() {
      retired = true;
      this.clear();
    },
  };
}

async function stopClient(session) {
  if (!session) return;
  session.settings?.dispose();
  const client = await session.ready;
  if (!client) return;
  // Automatic recovery runs outside session.ready. Join an in-progress
  // start before disposal: the client cannot stop a starting connection.
  if (client.needsStop()) {
    try {
      await client.start();
    } catch {
      // The client reports recovery failures; no connection remains to stop.
    }
  }
  if (client.isRunning()) await client.dispose();
  else client.diagnostics?.dispose();
}

// Snippet acceptance bypasses the typing trigger for "(". Install the
// command on the initial list, even if Tab wins the race with documentation.
const parameterHints = { command: 'editor.action.triggerParameterHints', title: 'Trigger Parameter Hints' };

async function provideCompletionItem(document, position, context, token, next) {
  const list = await next(document, position, context, token);
  if (list && vscode.workspace.getConfiguration('editor.parameterHints', document).get('enabled', true)) {
    for (const item of list.items ?? list) {
      if (!item.command && item.insertText instanceof vscode.SnippetString
          && /\(\$(?:1\b|\{1:)/.test(item.insertText.value)) {
        item.command = parameterHints;
      }
    }
  }
  return list;
}

async function resolveCompletionItem(item, token, next) {
  if (item.command !== parameterHints) return next(item, token);
  // Keep the protocol item's prototype and data, excluding only our command.
  const issued = Object.assign(Object.create(Object.getPrototypeOf(item)), item, { command: undefined });
  const resolved = await next(issued, token);
  if (resolved && !resolved.command) resolved.command = parameterHints;
  return resolved;
}

async function startClient(session, previous, output, files) {
  await stopClient(previous);
  if (session !== active) return;
  const options = serverOptions(vscode.workspace.getConfiguration('kagari'));
  const next = new KagariLanguageClient('kagari', 'Kagari', options, {
    documentSelector: [{ scheme: 'file', language: 'kagari' }, { scheme: 'untitled', language: 'kagari' }],
    synchronize: { fileEvents: files },
    middleware: { provideCompletionItem, resolveCompletionItem, resolveCodeLens },
    outputChannel: output,
    revealOutputChannelOn: RevealOutputChannelOn.Never,
  });
  session.settings = settingsFeature(next);
  next.registerFeature(session.settings);
  try {
    await next.start();
  } catch (error) {
    session.settings.dispose();
    session.settings = undefined;
    // A failed spawn creates diagnostics but has no connection to stop.
    next.diagnostics?.dispose();
    throw error;
  }
  return next;
}

async function request(method) {
  const session = active;
  const client = await session?.ready;
  if (session !== active || !client?.isRunning()) {
    await vscode.window.showWarningMessage('Kagari analyzer is unavailable. See the Kagari Language Server output.');
    return;
  }
  try {
    await client.sendRequest(method);
  } catch (error) {
    await vscode.window.showErrorMessage(`Kagari: ${error.message}`);
  }
}

function peekReferences(uri, position, locations) {
  const fromPosition = ({ line, character }) => new vscode.Position(line, character);
  return vscode.commands.executeCommand('editor.action.peekLocations', vscode.Uri.parse(uri),
    fromPosition(position), locations.map(({ uri: target, range }) => new vscode.Location(
      vscode.Uri.parse(target), new vscode.Range(fromPosition(range.start), fromPosition(range.end)))), 'peek');
}

function activate(context) {
  if (!vscode.workspace.isTrusted) return;
  registerDebugger(context);
  registerSyntaxCommands(context, () => active);
  const output = vscode.window.createOutputChannel('Kagari Language Server');
  const files = vscode.workspace.createFileSystemWatcher('**/{*.kgr,Kagari.toml,Kagari.lock}');
  const restart = async () => {
    const previous = active;
    const session = {};
    active = session;
    session.ready = startClient(session, previous, output, files).catch((error) => {
      output.appendLine(`Kagari language server: ${error?.message ?? error}`);
    });
    await session.ready;
  };
  restartListener = vscode.workspace.onDidChangeConfiguration(change => {
    if (change.affectsConfiguration('kagari.server')) void restart();
  });
  context.subscriptions.push(output, files, restartListener,
    vscode.commands.registerCommand('kagari.refreshDeclarations', () => request('kagari/refreshDeclarations')),
    vscode.commands.registerCommand('kagari.runCheck', () => request('kagari/runCheck')));
  for (const [name, handler] of Object.entries(lensCommands)) {
    context.subscriptions.push(vscode.commands.registerCommand(name, handler));
  }
  return restart();
}

async function deactivate() {
  restartListener?.dispose();
  restartListener = undefined;
  const previous = active;
  active = undefined;
  await stopClient(previous);
}

module.exports = { activate, deactivate };
