const { stat } = require('node:fs/promises');
const path = require('node:path');
const vscode = require('vscode');
const { loopbackEndpoint } = require('./transport.cjs');

function checkSession(config) {
  if (!vscode.workspace.isTrusted) throw new Error('Kagari debugging requires a trusted workspace.');
  // VS Code can use debugServer instead of invoking the descriptor factory.
  if (config.debugServer !== undefined) throw new Error('Use Kagari attach with a loopback address, not debugServer.');
  if (config.noDebug) throw new Error('Use Start Debugging (F5) or run the program with kg run.');
}

async function kgExecutable() {
  const kg = vscode.workspace.getConfiguration('kagari').get('debug.kgPath', '').trim();
  if (kg) {
    if (!path.isAbsolute(kg)) throw new Error('kagari.debug.kgPath must be an absolute path to kg.');
    return kg;
  }
  if (process.platform !== 'win32') return 'kg';
  // Windows spawn may search the debuggee directory before PATH. Resolve the CLI first.
  for (const entry of (process.env.PATH ?? '').split(path.delimiter)) {
    const directory = entry.replace(/^"(.*)"$/, '$1');
    if (!path.isAbsolute(directory)) continue;
    const candidate = path.join(directory, 'kg.exe');
    const info = await stat(candidate).catch(() => undefined);
    if (info?.isFile()) return candidate;
  }
  throw new Error('No kg.exe on PATH. Set kagari.debug.kgPath to the kg executable.');
}

function registerDebugger(context) {
  const provider = {
    resolveDebugConfiguration(folder, config) {
      if (!config.type && !config.request && !config.name && vscode.window.activeTextEditor?.document.languageId === 'kagari') {
        return { ...context.extension.packageJSON.contributes.debuggers[0].initialConfigurations[0] };
      }
      return config;
    },

    resolveDebugConfigurationWithSubstitutedVariables(folder, config) {
      checkSession(config);
      if (config.request === 'launch' && typeof config.program === 'string' && config.program && folder) {
        // DAP receives this same absolute path, not a path relative to the new adapter cwd.
        return { ...config, program: path.resolve(folder.uri.fsPath, config.program) };
      }
      return config;
    },
  };
  const factory = {
    async createDebugAdapterDescriptor({ configuration: config }) {
      checkSession(config);
      if (config.request === 'attach') {
        const { host, port } = loopbackEndpoint(config.address, 'Kagari attach address');
        return new vscode.DebugAdapterServer(port, host);
      }
      if (config.request !== 'launch') throw new Error('Expected Kagari launch or attach.');
      const { program } = config;
      if (typeof program !== 'string' || !path.isAbsolute(program) || !['.kgr', '.kbc', '.kapp'].includes(path.extname(program))) {
        throw new Error('Choose a .kgr, .kbc or .kapp file (absolute path or relative to the workspace folder).');
      }
      return new vscode.DebugAdapterExecutable(await kgExecutable(), ['dap'], { cwd: path.dirname(program) });
    },
  };
  context.subscriptions.push(
    vscode.debug.registerDebugConfigurationProvider('kagari', provider),
    vscode.debug.registerDebugAdapterDescriptorFactory('kagari', factory));
}

function debugFile(folder, program) {
  return vscode.debug.startDebugging(folder, {
    type: 'kagari', request: 'launch', name: 'Kagari: Debug', program, stopOnEntry: false,
  });
}

module.exports = { registerDebugger, kgExecutable, debugFile };
