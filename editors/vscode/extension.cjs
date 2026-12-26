const { availableParallelism } = require('node:os');
const vscode = require('vscode');
const { LanguageClient, RevealOutputChannelOn } = require('vscode-languageclient/node');
const { serverOptions } = require('./transport.cjs');

// vscode-languageclient advertises only the built-in modifiers. Include
// the additional one registered for Kagari themes in the extension manifest.
class KagariLanguageClient extends LanguageClient {
  fillInitializeParams(params) {
    super.fillInitializeParams(params);
    const tokens = params.capabilities.textDocument?.semanticTokens;
    if (tokens && !tokens.tokenModifiers.includes('mutable')) {
      tokens.tokenModifiers = [...tokens.tokenModifiers, 'mutable'];
    }
  }
}

let client;
let pending = Promise.resolve();

function schedulerSettings(settings) {
  const mode = settings.get('checkOnSave.mode', 'inProcess');
  const checkOnSave = mode === 'external'
    ? { mode, command: settings.get('checkOnSave.command') }
    : { mode };
  return {
    lintEnabled: settings.get('lint.enabled'),
    completion: {
      callableSnippets: settings.get('completion.callableSnippets', 'addParentheses'),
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
    },
    checkOnSave,
    maxCheckThreads: settings.get('checkOnSave.maxThreads') ?? Math.max(1, Math.floor(availableParallelism() / 2)),
  };
}

async function sendSettings() {
  if (!client?.isRunning()) return;
  const settings = schedulerSettings(vscode.workspace.getConfiguration('kagari'));
  await client.sendNotification('workspace/didChangeConfiguration', { settings: { kagari: settings } });
}

async function stopClient() {
  const active = client;
  client = undefined;
  await active?.dispose();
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

async function startClient(output, files) {
  await stopClient();
  const options = serverOptions(vscode.workspace.getConfiguration('kagari'));
  const next = new KagariLanguageClient('kagari', 'Kagari', options, {
    documentSelector: [{ scheme: 'file', language: 'kagari' }, { scheme: 'untitled', language: 'kagari' }],
    synchronize: { fileEvents: files },
    middleware: { provideCompletionItem, resolveCompletionItem },
    outputChannel: output,
    revealOutputChannelOn: RevealOutputChannelOn.Never,
  });
  try {
    await next.start();
  } catch (error) {
    // A failed spawn creates diagnostics but has no connection to stop.
    next.diagnostics?.dispose();
    throw error;
  }
  client = next;
  await sendSettings();
}

async function request(method) {
  await pending;
  if (!client?.isRunning()) {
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
  const output = vscode.window.createOutputChannel('Kagari Language Server');
  const files = vscode.workspace.createFileSystemWatcher('**/{*.kgr,Kagari.toml,Kagari.lock}');
  const update = (restart) => {
    pending = pending.then(() => restart ? startClient(output, files) : sendSettings()).catch((error) => {
      output.appendLine(`Kagari language server: ${error?.message ?? error}`);
    });
    return pending;
  };
  context.subscriptions.push(output, files,
    vscode.workspace.onDidChangeConfiguration((change) => {
      if (change.affectsConfiguration('kagari')) void update(change.affectsConfiguration('kagari.server'));
    }),
    vscode.commands.registerCommand('kagari.refreshDeclarations', () => request('kagari/refreshDeclarations')),
    vscode.commands.registerCommand('kagari.runCheck', () => request('kagari/runCheck')),
    vscode.commands.registerCommand('kagari.peekReferences', peekReferences));
  return update(true);
}

async function deactivate() {
  await pending;
  await stopClient();
}

module.exports = { activate, deactivate };
