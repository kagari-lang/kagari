const { realpath, stat } = require('node:fs/promises');
const path = require('node:path');
const vscode = require('vscode');
const { debugFile, kgExecutable } = require('./debugger.cjs');

function checkEnabled() {
  if (!vscode.workspace.isTrusted) throw new Error('Kagari runnable commands require a trusted workspace.');
  if (vscode.workspace.getConfiguration('kagari').get('codeLens.runnables', false) !== true) {
    throw new Error('Kagari runnable CodeLens is disabled.');
  }
}

function localPath(value) {
  // Task and debug configurations perform variable substitution even without a shell.
  if (typeof value !== 'string' || !path.isAbsolute(value) || /[\x00-\x1f]|\$\{/.test(value)
    || value.split(/[\\/]/).includes('..')
    || (process.platform === 'win32' && !/^[A-Za-z]:[\\/][^:]*$/.test(value))) {
    throw new Error('Expected an absolute local Kagari path without variables or traversal.');
  }
  return path.normalize(value);
}

function parseTarget(action, args) {
  const [target] = args;
  if (args.length !== 1 || !target || typeof target !== 'object'
    || ![null, Object.prototype].includes(Object.getPrototypeOf(target)) || !Object.hasOwn(target, 'file')) {
    throw new Error('Expected one Kagari target object.');
  }
  const file = localPath(target.file);
  if (path.extname(file) !== '.kgr') throw new Error('Expected a .kgr source file.');
  const count = Reflect.ownKeys(target).length;
  if (count === 1 && action !== 'test') return { file };
  if (action === 'debug') throw new Error('Debug requires a standalone Kagari file.');
  if (count !== 3 || !Object.hasOwn(target, 'manifest') || !Object.hasOwn(target, 'package')) {
    throw new Error('Expected a complete Kagari package target.');
  }
  const manifest = localPath(target.manifest);
  const name = target.package;
  if (path.basename(manifest) !== 'Kagari.toml' || typeof name !== 'string' || name === '_'
    || !/^[A-Za-z_][A-Za-z0-9_-]{0,255}$/.test(name)) throw new Error('Invalid Kagari.toml or package name.');
  return { file, manifest, name };
}

function checkSource(file) {
  const document = vscode.window.activeTextEditor?.document;
  if (document?.languageId !== 'kagari' || document.uri.scheme !== 'file'
    || path.relative(file, document.uri.fsPath) !== '' || document.isDirty) {
    throw new Error('Open and save the target Kagari file before running it.');
  }
  return vscode.workspace.getWorkspaceFolder(document.uri);
}

function checkInside(root, file) {
  const relative = path.relative(root, file);
  if (path.isAbsolute(relative) || relative === '..' || relative.startsWith(`..${path.sep}`)) {
    throw new Error('Kagari target is outside the source workspace folder.');
  }
}

async function checkFiles(folder, files) {
  const root = folder && await realpath(folder.uri.fsPath);
  for (const file of files) {
    if (folder) {
      checkInside(folder.uri.fsPath, file);
      checkInside(root, await realpath(file));
    }
    if (!(await stat(file)).isFile()) throw new Error('Expected a regular Kagari file.');
  }
}

async function execute(action, args) {
  checkEnabled();
  const { file, manifest, name } = parseTarget(action, args);
  const folder = checkSource(file);
  if (manifest && !folder) throw new Error('Open the Kagari package in a trusted workspace folder.');
  await checkFiles(folder, manifest ? [file, manifest] : [file]);
  const kg = action === 'debug' ? undefined : await kgExecutable();
  if (kg && kg !== 'kg') localPath(kg);
  checkEnabled();
  if (checkSource(file)?.uri.fsPath !== folder?.uri.fsPath) throw new Error('Kagari workspace folder changed.');
  if (action === 'debug') return debugFile(folder, file);

  const argv = manifest ? [action, '--manifest-path', manifest, '-p', name] : [action, file];
  const execution = new vscode.ProcessExecution(kg, argv, { cwd: path.dirname(manifest ?? file) });
  const task = new vscode.Task({ type: 'kagari', action, file }, folder ?? vscode.TaskScope.Workspace,
    action === 'test' ? 'Run Tests' : 'Run', 'Kagari', execution);
  await vscode.tasks.executeTask(task);
}

const runnableCommands = {
  'kagari.run': (...args) => execute('run', args),
  'kagari.debug': (...args) => execute('debug', args),
  'kagari.runTests': (...args) => execute('test', args),
};

// Resolve is the first point where the server supplies the package target.
// Only check lexical membership here; disk, trust and editor state are live at click time.
async function resolveCodeLens(lens, token, next) {
  const resolved = await next(lens, token);
  const command = resolved?.command;
  if (!command || !Object.hasOwn(runnableCommands, command.command)) return resolved;
  const target = command.arguments?.[0];
  if (target?.manifest === undefined) return resolved;
  try {
    const file = localPath(target.file);
    const folder = vscode.workspace.getWorkspaceFolder(vscode.Uri.file(file));
    if (!folder) return undefined;
    checkInside(folder.uri.fsPath, localPath(target.manifest));
    return resolved;
  } catch {
    return undefined;
  }
}

module.exports = { runnableCommands, resolveCodeLens };
