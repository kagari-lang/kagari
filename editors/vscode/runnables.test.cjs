const assert = require('node:assert/strict');
const { mkdir, mkdtemp, rm, symlink, writeFile } = require('node:fs/promises');
const Module = require('node:module');
const path = require('node:path');
const { mock, test } = require('node:test');

const settings = {};
const tasks = [];
const sessions = [];
let folder;
const vscode = {
  window: {},
  workspace: {
    getWorkspaceFolder: () => folder,
    getConfiguration: () => ({ get: (key, fallback) => settings[key] ?? fallback }),
  },
  TaskScope: { Workspace: 2 },
  ProcessExecution: class {
    constructor(process, args, options) { Object.assign(this, { process, args, options }); }
  },
  Task: class {
    constructor(definition, scope, name, source, execution) { Object.assign(this, { definition, scope, name, source, execution }); }
  },
  tasks: { executeTask: async task => { tasks.push(task); } },
  debug: { startDebugging: async (...args) => { sessions.push(args); return true; } },
};
const load = Module._load;
const host = mock.method(Module, '_load', function (id, ...args) {
  return id === 'vscode' ? vscode : load.call(this, id, ...args);
});
const { runnableCommands } = require('./runnables.cjs');
host.mock.restore();
const { 'kagari.run': run, 'kagari.debug': debug, 'kagari.runTests': runTests } = runnableCommands;

async function fixture(t) {
  const artifacts = path.resolve(__dirname, '../../target/editors');
  await mkdir(artifacts, { recursive: true });
  const scratch = await mkdtemp(path.join(artifacts, 'lens & 雪 '));
  t.after(() => rm(scratch, { recursive: true, force: true }));
  const root = path.join(scratch, 'project');
  const file = path.join(root, 'src', '-main & more.kgr');
  const manifest = path.join(root, 'Kagari.toml');
  await mkdir(path.dirname(file), { recursive: true });
  await writeFile(file, '');
  await writeFile(manifest, '');
  folder = { uri: { scheme: 'file', fsPath: root } };
  vscode.window.activeTextEditor = { document: { uri: { scheme: 'file', fsPath: file }, languageId: 'kagari', isDirty: false } };
  vscode.workspace.isTrusted = true;
  settings['codeLens.runnables'] = true;
  settings['debug.kgPath'] = path.join(scratch, 'tools', 'kg');
  tasks.length = sessions.length = 0;
  return { file, manifest, package: 'my_app-2' };
}

test('standalone Run keeps one literal path argument; Debug uses only a local Kagari launch', async t => {
  const { file } = await fixture(t);
  folder = undefined;
  await run({ file });
  assert.equal(tasks.length, 1);
  assert.equal(tasks[0].scope, vscode.TaskScope.Workspace);
  assert.deepEqual(tasks[0].execution, new vscode.ProcessExecution(settings['debug.kgPath'], ['run', file], { cwd: path.dirname(file) }));
  assert.equal(await debug({ file }), true);
  assert.deepEqual(sessions, [[undefined, { type: 'kagari', request: 'launch', name: 'Kagari: Debug', program: file, stopOnEntry: false }]]);
  assert.equal(tasks.length, 1);
});

test('package Run and Run Tests select the exact manifest and package without a test filter', async t => {
  const target = await fixture(t);
  await run(target);
  await runTests(target);
  assert.equal(tasks.length, 2);
  for (const [index, action] of ['run', 'test'].entries()) {
    assert.equal(tasks[index].scope, folder);
    assert.deepEqual(tasks[index].execution, new vscode.ProcessExecution(settings['debug.kgPath'],
      [action, '--manifest-path', target.manifest, '-p', target.package], { cwd: path.dirname(target.manifest) }));
  }
  assert.deepEqual(sessions, []);
});

test('only a single complete target is admitted, with no command, option, filter or variable injection', async t => {
  const target = await fixture(t);
  const { file, manifest } = target;
  await assert.rejects(debug(target), /standalone/);
  await assert.rejects(runTests({ file }), /package target/);
  for (const args of [[], [null], [file], [[file]], [{ file }, '--jit=eager'], [Object.create({ file })],
    [{ file, manifest }], [{ file, package: 'pkg' }], [{ file, args: [] }], [{ ...target, command: 'other' }]]) {
    await assert.rejects(run(...args), /target/);
  }
  for (const name of [undefined, [], '', '_', '2app', '--workspace', 'a b', 'a;b', 'a\n', 'a'.repeat(257)]) {
    await assert.rejects(runTests({ ...target, package: name }), /package name/);
  }
  for (const bad of ['file.kgr', '--help', file + '.kbc', file + '\0.kgr', file + '\n.kgr',
    file + '${command:example}.kgr', file + path.sep + '..' + path.sep + 'main.kgr']) {
    await assert.rejects(debug({ file: bad }), /absolute local|source file/);
  }
  for (const bad of ['Kagari.toml', file, manifest + '.bak', path.join(folder.uri.fsPath, '${input:dir}', 'Kagari.toml')]) {
    await assert.rejects(run({ ...target, manifest: bad }), /absolute local|Kagari.toml/);
  }
  assert.deepEqual([tasks, sessions], [[], []]);
});

test('stale clicks fail closed on trust, setting, active file and disk changes', async t => {
  const target = await fixture(t);
  const { file, manifest } = target;
  vscode.workspace.isTrusted = false;
  for (const command of [run, runTests, debug]) await assert.rejects(command({ file }), /trusted workspace/);
  vscode.workspace.isTrusted = true;
  const pending = run(target);
  settings['codeLens.runnables'] = false;
  await assert.rejects(pending, /disabled/);
  settings['codeLens.runnables'] = true;
  await assert.rejects(run({ file: file + '.kgr' }), /Open and save/);
  const document = vscode.window.activeTextEditor.document;
  document.isDirty = true;
  await assert.rejects(debug({ file }), /Open and save/);
  document.isDirty = false;
  await rm(manifest);
  await assert.rejects(runTests(target), { code: 'ENOENT' });
  await mkdir(manifest);
  await assert.rejects(run(target), /regular Kagari file/);
  await rm(file);
  await assert.rejects(debug({ file }), { code: 'ENOENT' });
  assert.deepEqual([tasks, sessions], [[], []]);
});

test('package manifests cannot escape the source workspace, including through directory links', async t => {
  const target = await fixture(t);
  const root = folder.uri.fsPath;
  const outside = path.join(path.dirname(root), 'project-other');
  await mkdir(outside);
  const manifest = path.join(outside, 'Kagari.toml');
  await writeFile(manifest, '');
  await assert.rejects(run({ ...target, manifest }), /outside/);
  const link = path.join(root, 'linked');
  await symlink(outside, link, process.platform === 'win32' ? 'junction' : 'dir');
  await assert.rejects(runTests({ ...target, manifest: path.join(link, 'Kagari.toml') }), /outside/);
  folder = undefined;
  await assert.rejects(run(target), /workspace folder/);
  assert.deepEqual([tasks, sessions], [[], []]);
});
