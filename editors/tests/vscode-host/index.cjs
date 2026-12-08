const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const path = require('node:path');
const vscode = require('vscode');

const extensionId = 'kagari-lang.kagari-language';
const delay = (milliseconds) => new Promise((resolve) => setTimeout(resolve, milliseconds));

async function record(message) {
  console.log(message);
  await fs.appendFile(path.join(process.env.KAGARI_HOST_RUN_DIRECTORY, 'assertions.log'), message + '\n');
}

async function waitFor(description, predicate) {
  const deadline = Date.now() + 10000;
  while (Date.now() < deadline) {
    const result = await predicate();
    if (result) return result;
    await delay(50);
  }
  assert.fail(`Timed out waiting for ${description}`);
}

async function replace(editor, text, cursor = text.length) {
  const document = editor.document;
  const changed = await editor.edit((edit) => edit.replace(
    new vscode.Range(document.positionAt(0), document.positionAt(document.getText().length)), text));
  assert.equal(changed, true, 'Editor replacement must succeed');
  const position = document.positionAt(cursor);
  editor.selection = new vscode.Selection(position, position);
  await vscode.commands.executeCommand('workbench.action.focusActiveEditorGroup');
}

async function checkComments(editor) {
  const text = 'val answer = 42;';
  await replace(editor, text, 0);
  await vscode.commands.executeCommand('editor.action.commentLine');
  assert.equal(editor.document.getText(), `// ${text}`);
  await vscode.commands.executeCommand('editor.action.commentLine');
  assert.equal(editor.document.getText(), text);

  editor.selection = new vscode.Selection(0, 0, 0, text.length);
  await vscode.commands.executeCommand('editor.action.blockComment');
  assert.equal(editor.document.getText(), `/* ${text} */`);
  await vscode.commands.executeCommand('editor.action.blockComment');
  assert.equal(editor.document.getText(), text);
}

async function checkPairs(editor) {
  const prefix = 'val value = ';
  for (const [open, close] of [['(', ')'], ['[', ']'], ['{', '}'], ['"', '"'], ["'", "'"]]) {
    await replace(editor, prefix);
    await vscode.commands.executeCommand('type', { text: open });
    assert.equal(editor.document.getText(), prefix + open + close, `Code pairing for ${open}`);
    assert.equal(editor.selection.active.character, prefix.length + 1);
  }
  await replace(editor, prefix);
  await vscode.commands.executeCommand('type', { text: '<' });
  assert.equal(editor.document.getText(), prefix + '<', 'Angle brackets do not autoclose');

  for (const [text, cursor] of [
    ['val value = "text ";', 'val value = "text '.length],
    ['// comment ', '// comment '.length],
    ['/* comment  */', '/* comment '.length],
    ['val text = r"text ";', 'val text = r"text '.length],
  ]) {
    await replace(editor, text, cursor);
    await vscode.commands.executeCommand('type', { text: '(' });
    assert.equal(editor.document.getText(), text.slice(0, cursor) + '(' + text.slice(cursor),
      `No bracket autoclose inside string/comment: ${text}`);
  }

  const embedded = 'val text = "{name}";';
  await replace(editor, embedded, embedded.indexOf('}'));
  await vscode.commands.executeCommand('type', { text: '(' });
  assert.equal(editor.document.getText(), 'val text = "{name()}";',
    'An identifier hole must initially support code bracket pairing, not inherit string category');

  const brackets = 'val value = (1 + (2 * 3));';
  const open = brackets.indexOf('(');
  const close = brackets.lastIndexOf(')');
  await replace(editor, brackets, open + 1);
  await vscode.commands.executeCommand('editor.action.jumpToBracket');
  assert.equal(editor.selection.active.character, close, 'Jump to matching outer closing bracket');
}

async function checkTheme(editor, name, kind) {
  await vscode.workspace.getConfiguration('workbench').update(
    'colorTheme', name, vscode.ConfigurationTarget.Global);
  await waitFor(`${name} to become the active color theme`, () => vscode.window.activeColorTheme.kind === kind);
  assert.equal(vscode.workspace.getConfiguration('workbench').get('colorTheme'), name);
  await checkComments(editor);
  await checkPairs(editor);
  await record(`[kagari-host] ${name}: comments, code/string/comment/embedded pairing, bracket jump passed`);
  return { name, kind, comments: true, pairs: true, bracketJump: true };
}

async function definition(document, name, target, line) {
  const offset = document.getText().indexOf(`::${name}(`);
  assert.ok(offset >= 0, `Missing qualified call to ${name} in ${document.uri}`);
  const position = document.positionAt(offset + 2);
  const expected = new vscode.Range(line, 7, line, 7 + name.length);
  const matches = (result) => {
    const uri = result.targetUri ?? result.uri;
    const range = result.targetSelectionRange ?? result.range;
    return uri.toString() === target.toString() && range.isEqual(expected);
  };
  const results = await waitFor(`definition of ${name} in ${document.fileName} at ${target.fsPath}:${line + 1}`, async () => {
    const definitions = await vscode.commands.executeCommand('vscode.executeDefinitionProvider', document.uri, position);
    return definitions?.some(matches) && definitions;
  });
  assert.equal(results.length, 1);
  assert.ok(matches(results[0]));
}

async function checkWorkspaceDefinitions(folders) {
  const [first, second] = folders;
  const root = (folder, name) => vscode.Uri.joinPath(folder.uri, name);
  const documents = await Promise.all(folders.map((folder) => vscode.workspace.openTextDocument(root(folder, 'root.kgr'))));
  const firstValues = root(first, 'values.kgr');
  await definition(documents[0], 'answer', firstValues, 0);
  await definition(documents[1], 'answer', root(second, 'values.kgr'), 4);

  const editor = await vscode.window.showTextDocument(documents[0], { preview: false });
  const original = editor.document.getText();
  try {
    const name = original.indexOf('answer');
    assert.ok(await editor.edit((edit) => edit.replace(
      new vscode.Range(editor.document.positionAt(name), editor.document.positionAt(name + 'answer'.length)), 'alternate')));
    assert.equal(await fs.readFile(editor.document.fileName, 'utf8'), original);
    await definition(editor.document, 'alternate', firstValues, 4);
  } finally {
    await replace(editor, original);
    await editor.document.save();
  }

  const provider = await fs.readFile(firstValues.fsPath, 'utf8');
  try {
    await fs.writeFile(firstValues.fsPath, '// Move the definition through a disk-only edit.\n' + provider);
    await definition(documents[0], 'answer', firstValues, 1);
  } finally {
    await fs.writeFile(firstValues.fsPath, provider);
  }
  await record('[kagari-host] exact definitions in both roots, incremental overlay and disk watcher passed');
  return firstValues;
}

async function checkCodeLens(uri) {
  const document = await vscode.workspace.openTextDocument(uri);
  await vscode.window.showTextDocument(document, { preview: false });
  const settings = vscode.workspace.getConfiguration('kagari');
  await settings.update('codeLens.references', true, vscode.ConfigurationTarget.Global);
  try {
    const lens = await waitFor('resolved reference CodeLens', async () => {
      const lenses = await vscode.commands.executeCommand('vscode.executeCodeLensProvider', uri, 10);
      return lenses?.find((item) => item.command?.command === 'kagari.peekReferences' && item.command.title === '1 reference');
    });
    assert.equal(lens.command.arguments[0], uri.toString());
    assert.equal(lens.command.arguments[2].length, 1);
    await vscode.commands.executeCommand(lens.command.command, ...lens.command.arguments);
    await record('[kagari-host] live CodeLens setting, reference count and editor peek command passed');
  } finally {
    await settings.update('codeLens.references', undefined, vscode.ConfigurationTarget.Global);
  }
}

/** Called by the real VS Code extension test host; deliberately no test-framework activation. */
exports.run = async function run() {
  const mode = process.env.KAGARI_HOST_MODE;
  assert.ok(mode === 'dev' || mode === 'installed', `Unexpected test mode: ${mode}`);
  const runDirectory = process.env.KAGARI_HOST_RUN_DIRECTORY;
  const sourcePath = await fs.realpath(process.env.KAGARI_HOST_EXTENSION_SOURCE);
  const extensionDirectory = await fs.realpath(process.env.KAGARI_HOST_EXTENSIONS_DIRECTORY);
  const samplePath = await fs.realpath(process.env.KAGARI_HOST_SAMPLE);
  const extension = vscode.extensions.getExtension(extensionId);
  assert.ok(extension, `Missing extension ${extensionId}`);
  const loadedPath = await fs.realpath(extension.extensionPath);
  if (mode === 'dev') {
    assert.equal(loadedPath, sourcePath);
  } else {
    const relative = path.relative(extensionDirectory, loadedPath);
    assert.ok(relative && !relative.startsWith('..') && !path.isAbsolute(relative), loadedPath);
    assert.notEqual(loadedPath, sourcePath);
  }
  const manifest = extension.packageJSON;
  assert.equal(manifest.publisher, 'kagari-lang');
  assert.equal(manifest.name, 'kagari-language');
  assert.equal(manifest.main, './dist/extension.cjs');
  assert.equal(manifest.contributes.grammars[0].scopeName, 'source.kagari');
  const folders = vscode.workspace.workspaceFolders;
  assert.deepEqual(folders?.map((folder) => folder.name), ['first', 'second']);
  assert.ok((await vscode.languages.getLanguages()).includes('kagari'));

  const document = await vscode.workspace.openTextDocument(vscode.Uri.file(samplePath));
  assert.equal(document.languageId, 'kagari', 'Recognize .kgr without overriding its language');
  await record(`[kagari-host] mode=${mode} vscode=${vscode.version} loadOrigin=${mode === 'dev' ? 'development-source' : 'isolated-installed-vsix'}`);
  await record(`[kagari-host] extensionPath=${loadedPath}`);
  // Showing Kagari invokes the actual extension's onLanguage activation.
  await vscode.window.showTextDocument(document, { preview: false });
  await waitFor('Kagari activation', () => extension.isActive);
  await record(`[kagari-host] standalone .kgr recognized; analyzer=${process.env.KAGARI_HOST_ANALYZER}`);
  await checkCodeLens(await checkWorkspaceDefinitions(folders));
  const editor = await vscode.window.showTextDocument(document, { preview: false });
  const original = document.getText();
  const themes = [];
  try {
    themes.push(await checkTheme(editor, 'Default Light Modern', vscode.ColorThemeKind.Light));
    themes.push(await checkTheme(editor, 'Default Dark Modern', vscode.ColorThemeKind.Dark));
    await replace(editor, original);
    assert.equal(await document.save(), true);
    const report = {
      mode, vscode: vscode.version, extensionId, extensionPath: loadedPath,
      loadOrigin: mode === 'dev' ? 'development-source' : 'isolated-installed-vsix',
      standaloneLanguageId: document.languageId,
      extensionActive: extension.isActive, themes,
      workspaceDefinitions: folders.map((folder) => folder.name), incrementalDefinition: true, codeLens: true,
      limits: 'No public TextMate token-scope API. Automated editing checks do not establish visual or token-inspector acceptance.',
    };
    await fs.writeFile(path.join(runDirectory, 'result.json'), JSON.stringify(report, null, 2) + '\n');
    await record(`[kagari-host] PASS ${mode}; exact LSP and light/dark editing assertions passed`);
  } finally {
    await replace(editor, original);
    await document.save();
    await vscode.commands.executeCommand('workbench.action.closeAllEditors');
  }
};
