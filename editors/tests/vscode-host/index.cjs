const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const path = require('node:path');
const vscode = require('vscode');
const { checkDebugger } = require('./debugger.cjs');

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
  for (const open of ['<', '|']) {
    await replace(editor, prefix);
    await vscode.commands.executeCommand('type', { text: open });
    assert.equal(editor.document.getText(), prefix + open, `${open} must not autoclose`);
  }
  await replace(editor, prefix + ';', prefix.length);
  for (const text of ['"', 'x', '"']) await vscode.commands.executeCommand('type', { text });
  assert.equal(editor.document.getText(), prefix + '"x";');
  assert.equal(editor.selection.active.character, prefix.length + 3);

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
    assert.equal(vscode.Uri.parse(lens.command.arguments[0]).toString(), uri.toString());
    assert.equal(lens.command.arguments[2].length, 1);
    await vscode.commands.executeCommand(lens.command.command, ...lens.command.arguments);
    await record('[kagari-host] live CodeLens setting, reference count and editor peek command passed');
  } finally {
    await settings.update('codeLens.references', undefined, vscode.ConfigurationTarget.Global);
  }
}

async function checkRunnableLenses(standalone, folder) {
  const settings = vscode.workspace.getConfiguration('kagari');
  const option = 'codeLens.runnables';
  const root = vscode.Uri.joinPath(folder.uri, 'root.kgr');
  const module = vscode.Uri.joinPath(folder.uri, 'values.kgr');
  const titles = { 'kagari.run': 'Run', 'kagari.debug': 'Debug', 'kagari.runTests': 'Run Tests' };
  const registered = await vscode.commands.getCommands(true);
  for (const name of ['kagari.peekReferences', ...Object.keys(titles)]) assert.ok(registered.includes(name), name);

  async function commands(uri) {
    const lenses = await vscode.commands.executeCommand('vscode.executeCodeLensProvider', uri, 10);
    return lenses.filter(lens => Object.hasOwn(titles, lens.command?.command)).map(lens => lens.command);
  }

  async function expectTargets(uri, expected, packaged) {
    const resolved = await waitFor(`${expected.join(', ')} at ${uri.fsPath}`, async () => {
      const result = await commands(uri);
      return result.length >= expected.length && result;
    });
    assert.deepEqual(resolved.map(item => item.command).sort(), expected.sort());
    for (const item of resolved) {
      assert.equal(item.title, titles[item.command]);
      assert.equal(item.arguments.length, 1);
      const [target] = item.arguments;
      assert.deepEqual(Object.keys(target).sort(), packaged ? ['file', 'manifest', 'package'] : ['file']);
      assert.ok(path.isAbsolute(target.file));
      assert.equal(path.relative(uri.fsPath, target.file), '');
      if (packaged) {
        assert.equal(target.package, folder.name);
        assert.ok(path.isAbsolute(target.manifest));
        assert.equal(path.relative(path.join(folder.uri.fsPath, 'Kagari.toml'), target.manifest), '');
      }
    }
  }

  assert.equal(settings.get(option), false);
  assert.deepEqual(await commands(standalone), []);
  assert.deepEqual(await commands(root), []);
  try {
    await settings.update(option, true, vscode.ConfigurationTarget.Global);
    await expectTargets(standalone, ['kagari.run', 'kagari.debug'], false);
    await expectTargets(root, ['kagari.run', 'kagari.runTests'], true);
    assert.deepEqual(await commands(module), [], 'A non-root main is not a runnable package entry');
  } finally {
    await settings.update(option, undefined, vscode.ConfigurationTarget.Global);
  }
  await waitFor('runnable CodeLens reset', async () => !(await commands(root)).length);
  assert.deepEqual(await commands(standalone), []);
  await record('[kagari-host] runnable command registration, live opt-in, standalone and package targets passed');
}

function itemName(item) {
  return typeof item.label === 'string' ? item.label : item.label.label;
}

async function acceptSuggestion(editor, draft, typed = '') {
  // triggerSuggest returns before the widget has results. Observe its selection
  // without supplying suggestions so typing filters an already populated menu.
  const cursor = editor.selection.active;
  let selected = false;
  const observer = typed && vscode.languages.registerInlineCompletionItemProvider('kagari', {
    provideInlineCompletionItems(document, position, context) {
      if (document === editor.document && position.isEqual(cursor) && context.selectedCompletionInfo) {
        selected = true;
      }
      return [];
    },
  });
  try {
    await vscode.commands.executeCommand('editor.action.triggerSuggest');
    if (!typed) assert.equal(editor.document.getText(), draft);
    return await waitFor('suggestion to be inserted', async () => {
      if (typed) {
        if (!selected) return false;
        await vscode.commands.executeCommand('type', { text: typed });
        typed = '';
        assert.equal(editor.document.getText(), draft);
        return false;
      }
      await vscode.commands.executeCommand('acceptSelectedSuggestion');
      const text = editor.document.getText();
      return text !== draft && text;
    });
  } finally {
    if (observer) observer.dispose();
  }
}

async function checkCallableCompletion(editor, original) {
  const document = editor.document;
  const settings = vscode.workspace.getConfiguration('kagari');
  const option = 'completion.callableSnippets';
  const label = 'smoke_answer';
  const call = `${label}(41)`;
  const prefix = 'SMOKE_A';
  const offset = original.indexOf(call);
  assert.ok(offset >= 0);
  const draft = original.replace(call, prefix);
  const position = () => document.positionAt(offset + prefix.length);
  const completions = (resolveCount) => vscode.commands.executeCommand(
    'vscode.executeCompletionItemProvider', document.uri, position(), undefined, resolveCount);

  const getItem = async (snippet) => {
    const { list, index } = await waitFor('configured callable completion', async () => {
      const list = await completions(0);
      const index = list?.items.findIndex((item) => itemName(item) === label) ?? -1;
      if (index < 0) return false;
      const item = list.items[index];
      const text = item.insertText instanceof vscode.SnippetString ? item.insertText.value : item.insertText;
      return text === (snippet ?? label) && { list, index };
    });
    const initial = list.items[index];
    assert.match(initial.detail, /fn.*i32.*i32/);
    assert.equal(initial.documentation, undefined);
    const item = (await completions(index + 1)).items.find((item) => itemName(item) === label);
    assert.equal(item.detail, initial.detail);
    assert.equal(item.documentation?.value, 'Adds one to a seed.');
    if (snippet) assert.equal(item.insertText?.value, snippet);
    else assert.equal(item.insertText, label);
  };

  async function accept(expected) {
    assert.equal(await acceptSuggestion(editor, draft), original.replace(call, expected));
  }

  try {
    await replace(editor, draft, offset + prefix.length);
    await getItem(`${label}($1)$0`);
    await accept(`${label}()`);
    assert.equal(document.offsetAt(editor.selection.active), offset + label.length + 1);
    await vscode.commands.executeCommand('type', { text: '41' });
    assert.equal(document.getText(), original);

    await settings.update(option, 'fillArguments', vscode.ConfigurationTarget.Global);
    await replace(editor, draft, offset + prefix.length);
    await getItem('smoke_answer(${1:seed})$0');
    await accept(`${label}(seed)`);
    assert.equal(document.getText(editor.selection), 'seed');

    await settings.update(option, 'none', vscode.ConfigurationTarget.Global);
    await replace(editor, draft, offset + prefix.length);
    await getItem();
    await accept(label);

    await settings.update(option, undefined, vscode.ConfigurationTarget.Global);
    await replace(editor, draft, offset + prefix.length);
    await getItem(`${label}($1)$0`);
    await record('[kagari-host] callable completion, lazy docs, tab stop, and live settings/reset passed');
  } finally {
    await settings.update(option, undefined, vscode.ConfigurationTarget.Global);
    await replace(editor, original);
  }
}

async function checkPostfixCompletion(editor, runDirectory) {
  const document = editor.document;
  const settings = vscode.workspace.getConfiguration('kagari');
  const option = 'completion.postfix.enable';
  const eol = document.eol === vscode.EndOfLine.CRLF ? '\r\n' : '\n';
  const fixture = (await fs.readFile(path.join(runDirectory, 'postfix.kgr'), 'utf8')).replace(/\r?\n/g, eol);
  const draft = fixture.replace('ifx.ifx()', 'ifx.if');
  const offset = draft.indexOf('ifx.if');
  assert.ok(offset > 0);
  const cursor = offset + 'ifx.if'.length;
  const expanded = ['if ifx {', '        ', '    }'].join(eol);
  const candidates = (enabled, nameOnly = false) => waitFor(`postfix enabled=${enabled} alongside ifx`, async () => {
    const list = await vscode.commands.executeCommand('vscode.executeCompletionItemProvider',
      document.uri, document.positionAt(cursor));
    const member = list?.items.find(item => itemName(item) === 'ifx');
    const snippet = list?.items.find(item => itemName(item) === 'if');
    if (!member || (nameOnly && member.insertText !== 'ifx')) return false;
    return Boolean(snippet) === enabled && { member, snippet };
  });

  try {
    await replace(editor, draft, cursor);
    const { member, snippet } = await candidates(true);
    // Code can omit filterText when it matches the string label.
    assert.equal(snippet.filterText ?? itemName(snippet), 'if');
    assert.equal(member.filterText ?? itemName(member), 'ifx');
    assert.ok(member.sortText < snippet.sortText);
    assert.equal(snippet.kind, vscode.CompletionItemKind.Snippet);
    assert.ok(snippet.insertText instanceof vscode.SnippetString);
    const suffix = snippet.range.replacing ?? snippet.range;
    assert.ok(suffix.end.isEqual(document.positionAt(cursor)));
    assert.equal(document.getText(suffix), 'if');
    assert.equal(snippet.additionalTextEdits.length, 1);
    const [deletion] = snippet.additionalTextEdits;
    assert.equal(document.getText(deletion.range), 'ifx.');
    assert.equal(deletion.newText, '');
    assert.ok(deletion.range.end.isEqual(suffix.start));
    assert.ok(!snippet.preselect && !snippet.commitCharacters?.length);

    // Fuzzy ranking belongs to Code. Observe its winner, then narrow to the real method.
    const winner = await acceptSuggestion(editor, draft);
    assert.ok(winner === fixture || winner === draft.replace('ifx.if', expanded), winner);
    await record(`[kagari-host] first suggestion at ifx.if: ${winner === fixture ? 'ifx()' : 'if'}`);
    await replace(editor, draft, cursor);
    assert.equal(await acceptSuggestion(editor, draft.replace('ifx.if', 'ifx.ifx'), 'x'), fixture);

    await settings.update(option, false, vscode.ConfigurationTarget.Global);
    await replace(editor, draft, cursor);
    await candidates(false);
    await settings.update(option, undefined, vscode.ConfigurationTarget.Global);
    await settings.update('completion.callableSnippets', 'none', vscode.ConfigurationTarget.Global);
    await candidates(true, true);

    // Remove the competing trait so the snippet must commit even if the method ranked first.
    const trait = draft.indexOf('trait Probe');
    assert.ok(trait > cursor);
    const standalone = draft.slice(0, trait);
    await replace(editor, standalone.replace('ifx.if', 'ifx.i'), cursor - 1);
    assert.equal(await acceptSuggestion(editor, standalone, 'f'), standalone.replace('ifx.if', expanded));
    assert.equal(document.offsetAt(editor.selection.active), offset + `if ifx {${eol}        `.length);
    await record('[kagari-host] postfix filtering, split commit, body caret, ifx() and live opt-out passed');
  } finally {
    await settings.update(option, undefined, vscode.ConfigurationTarget.Global);
    await settings.update('completion.callableSnippets', undefined, vscode.ConfigurationTarget.Global);
  }
}

async function checkSyntaxEditing(editor, original) {
  const document = editor.document;
  const eol = document.eol === vscode.EndOfLine.CRLF ? '\r\n' : '\n';
  const draft = ['fn probe() {', '    val value = (', '        1,', '    );', '}', ''].join(eol);
  await replace(editor, draft);
  const joinPoint = document.lineAt(1).range.end;
  editor.selection = new vscode.Selection(new vscode.Position(3, 4), joinPoint);
  await vscode.commands.executeCommand('kagari.joinLines');
  assert.equal(document.getText(), ['fn probe() {', '    val value = (1,);', '}', ''].join(eol));
  assert.ok(editor.selection.isEmpty && editor.selection.active.isEqual(joinPoint),
    'Join Lines collapses the reversed selection at the first join');
  await vscode.commands.executeCommand('undo');
  assert.equal(document.getText(), draft, 'A single Undo restores both joined breaks');

  const [helper, main] = original.trimEnd().split(eol + eol);
  const name = 'smoke_answer';
  const start = original.indexOf(name);
  await replace(editor, original, start);
  editor.selection = new vscode.Selection(document.positionAt(start), document.positionAt(start + name.length));
  for (const [command, expected] of [['kagari.moveItemDown', main + eol + eol + helper + eol], ['kagari.moveItemUp', original]]) {
    await vscode.commands.executeCommand(command);
    assert.equal(document.getText(), expected, 'Move attached documentation with its declaration');
    await waitFor(`${command} selection`, () => document.getText(editor.selection) === name
      && document.offsetAt(editor.selection.start) === expected.indexOf(`fn ${name}`) + 3);
  }
  await record('[kagari-host] singleton Join Lines, single undo and Move Item selection in both directions passed');
}

async function checkOnTypeFormatting(editor) {
  const settings = vscode.workspace.getConfiguration('editor');
  const eol = editor.document.eol === vscode.EndOfLine.CRLF ? '\r\n' : '\n';
  await settings.update('formatOnType', true, vscode.ConfigurationTarget.Global);
  try {
    for (const [prefix, trigger, suffix, formatted] of [
      [`fn probe() {${eol}    val x=1`, ';', `${eol}}${eol}`, `fn probe() {${eol}    val x = 1;`],
      ['fn sample(){', '}', eol, 'fn sample() {}'],
    ]) {
      await replace(editor, prefix + suffix, prefix.length);
      await vscode.commands.executeCommand('type', { text: trigger });
      await waitFor(`format on ${trigger}`, () => editor.document.getText() === formatted + suffix
        && editor.document.offsetAt(editor.selection.active) === formatted.length);
    }
    await record('[kagari-host] semicolon and closing brace formatting preserved the typing caret');
  } finally {
    await settings.update('formatOnType', undefined, vscode.ConfigurationTarget.Global);
  }
}

async function checkIndentation(editor) {
  const document = editor.document;
  const type = async text => {
    // Replacing the entire draft invalidates tokenization on every line at once.
    // VS Code falls back to inherited indentation until the preceding state is ready.
    await vscode.commands.executeCommand('editor.action.forceRetokenize');
    await vscode.commands.executeCommand('type', { text });
  };
  for (const [prefix, suffix, spaces] of [
    ['fn example() {', '}', 4],
    ['fn example() {\n    draw(', ');\n}', 8],
    ['fn example() {\n    draw(1,', ');\n}', 8],
    ['fn example() {\n    val items = [1,', '];\n}', 8],
    ['fn example() {\n    val values = [', '];\n}', 8],
    ['fn example(n: i32) {\n    match n {\n        _ => {', '},\n    };\n}', 12],
  ]) {
    await replace(editor, prefix + suffix, prefix.length);
    await type('\n');
    const inner = ' '.repeat(spaces);
    assert.equal(document.getText(), prefix + '\n' + inner + '\n' + inner.slice(4) + suffix);
    assert.equal(document.offsetAt(editor.selection.active), prefix.length + 1 + spaces);
  }

  for (const [open, close] of [['[', ']'], ['(', ')'], ['{', '}']]) {
    await replace(editor, `fn example() {\n    val value = ${open}`);
    await type('\n');
    assert.equal(document.lineAt(2).text, '        ', `Enter after ${open}`);
    await type(close);
    assert.equal(document.lineAt(2).text, `    ${close}`, `Type ${close} on the indented line`);
  }
  await replace(editor, 'fn example() {\n    draw(1, // first argument');
  await type('\n');
  assert.equal(document.lineAt(2).text, '        ');
  await replace(editor, 'fn example() {\n    match n {\n        _ => (),');
  await type('\n');
  assert.equal(document.lineAt(3).text, '        ', 'An arm comma stays at the current level');
  for (const marker of ['///', '//!']) {
    await replace(editor, `    ${marker} Explains the next declaration.`);
    await type('\n');
    assert.equal(document.lineAt(1).text, `    ${marker} `);
  }
  await replace(editor, '//// Ordinary comment');
  await type('\n');
  assert.equal(document.lineAt(1).text, '');
  await record('[kagari-host] Enter splits braces, indents open delimiters, dedents closers and continues doc comments');
}

async function checkFormatting(folder, runDirectory) {
  const document = await vscode.workspace.openTextDocument(vscode.Uri.joinPath(folder.uri, 'root.kgr'));
  const editor = await vscode.window.showTextDocument(document, { preview: false });
  const projectFile = vscode.Uri.joinPath(folder.uri, 'Kagari.tools.toml').fsPath;
  const project = await fs.readFile(projectFile, 'utf8');
  const draft = await fs.readFile(path.join(runDirectory, 'formatting-draft.kgr'), 'utf8');
  const original = document.getText();
  const settings = vscode.workspace.getConfiguration('kagari');
  const option = 'format.maxWidth';
  const request = { tabSize: 3, insertSpaces: false };
  const narrow = 'fn invoke() {\n\tconsume(\n\t\tfirst_argument,\n\t\tsecond_argument,\n\t\tthird_argument,\n\t);\n}\n';
  const wide = 'fn invoke() {\n\tconsume(first_argument, second_argument, third_argument);\n}\n';
  async function offeredFormat(description, expected) {
    let observed;
    try {
      await waitFor(description, async () => {
        const edits = await vscode.commands.executeCommand('vscode.executeFormatDocumentProvider', document.uri, request);
        if (!edits?.length) return false;
        const replacements = edits.map(({ range, newText }) => ({
          start: document.offsetAt(range.start), end: document.offsetAt(range.end), newText,
        })).sort((left, right) => right.start - left.start);
        observed = document.getText();
        for (const { start, end, newText } of replacements) {
          observed = observed.slice(0, start) + newText + observed.slice(end);
        }
        return observed === expected;
      });
    } catch (error) {
      throw new Error(`${description} last returned ${JSON.stringify(observed)}`, { cause: error });
    }
  }

  try {
    assert.equal(settings.get(option), null, 'Project width applies without a user override');
    editor.options = request;
    await replace(editor, draft);
    await offeredFormat('initial project width with request tabs', narrow);
    await vscode.commands.executeCommand('editor.action.formatDocument');
    assert.equal(document.getText(), narrow, 'Format Document applies real analyzer edits with request tabs');
    await replace(editor, draft);

    await settings.update(option, 120, vscode.ConfigurationTarget.Global);
    await offeredFormat('live width override', wide);
    await settings.update(option, undefined, vscode.ConfigurationTarget.Global);
    await offeredFormat('project width after override removal', narrow);

    const version = document.version;
    await fs.writeFile(projectFile, '[format]\nmax_width = 120\n');
    await offeredFormat('disk-only project width update', wide);
    await fs.writeFile(projectFile, project);
    await offeredFormat('disk-only project width restoration', narrow);
    await fs.unlink(projectFile);
    await offeredFormat('project width fallback after deletion', wide);
    assert.equal(document.version, version, 'Watcher results apply without another buffer revision');
    assert.equal(await fs.readFile(document.fileName, 'utf8'), original, 'Draft remains unsaved');
    const broken = 'fn unfinished(\n';
    await replace(editor, draft + broken);
    const start = draft.indexOf('first_argument');
    editor.selection = new vscode.Selection(document.positionAt(start), document.positionAt(start + 5));
    await vscode.commands.executeCommand('editor.action.formatSelection');
    assert.equal(document.getText(), wide + broken, 'Format Selection leaves the damaged sibling untouched');
    const tail = document.positionAt(wide.length);
    editor.selection = new vscode.Selection(tail, tail.translate(0, 5));
    await vscode.commands.executeCommand('editor.action.formatSelection');
    assert.equal(document.getText(), wide + broken, 'A damaged selection gets no edits');
    await record('[kagari-host] Format Document and Selection, request tabs, live overrides and disk-only style changes passed');
  } finally {
    await settings.update(option, undefined, vscode.ConfigurationTarget.Global);
    await fs.writeFile(projectFile, project);
    await replace(editor, original);
    await document.save();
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
    assert.equal(vscode.workspace.getConfiguration('kagari').get('server.path'), '');
    await fs.access(path.join(loadedPath, 'dist', process.platform === 'win32' ? 'kagari-analyzer.exe' : 'kagari-analyzer'));
  }
  const manifest = extension.packageJSON;
  assert.equal(manifest.publisher, 'kagari-lang');
  assert.equal(manifest.name, 'kagari-language');
  assert.equal(manifest.main, './dist/extension.cjs');
  assert.equal(manifest.contributes.grammars[0].scopeName, 'source.kagari');
  const folders = vscode.workspace.workspaceFolders;
  assert.deepEqual(folders?.map((folder) => folder.name), ['first', 'second']);
  assert.ok((await vscode.languages.getLanguages()).includes('kagari'));

  const kg = vscode.workspace.getConfiguration('kagari').get('debug.kgPath');
  const debugChecks = kg && await checkDebugger(extension, folders[0], runDirectory, kg, record);
  const document = await vscode.workspace.openTextDocument(vscode.Uri.file(samplePath));
  assert.equal(document.languageId, 'kagari', 'Recognize .kgr without overriding its language');
  await record(`[kagari-host] mode=${mode} vscode=${vscode.version} loadOrigin=${mode === 'dev' ? 'development-source' : 'isolated-installed-vsix'}`);
  await record(`[kagari-host] extensionPath=${loadedPath}`);
  // Without --kg this is the first activation, through onLanguage.
  await vscode.window.showTextDocument(document, { preview: false });
  await waitFor('Kagari activation', () => extension.isActive);
  if (mode === 'dev') {
    const settings = vscode.workspace.getConfiguration('kagari');
    assert.equal(settings.get('server.path'), path.join(runDirectory, 'missing-analyzer'));
    const call = document.positionAt(document.getText().lastIndexOf('smoke_answer'));
    const definitions = await vscode.commands.executeCommand('vscode.executeDefinitionProvider', document.uri, call);
    assert.equal(definitions?.length ?? 0, 0);
    // The following cross-root queries must succeed after just this change.
    await settings.update('server.path', process.env.KAGARI_HOST_ANALYZER, vscode.ConfigurationTarget.Global);
    await record('[kagari-host] corrected the missing executable once after activation');
  }
  await record(`[kagari-host] standalone .kgr recognized; analyzer=${process.env.KAGARI_HOST_ANALYZER || 'bundled'}`);
  await checkCodeLens(await checkWorkspaceDefinitions(folders));
  await checkRunnableLenses(document.uri, folders[0]);
  await checkFormatting(folders[0], runDirectory);
  const editor = await vscode.window.showTextDocument(document, { preview: false });
  const original = document.getText();
  const themes = [];
  try {
    await checkCallableCompletion(editor, original);
    await checkPostfixCompletion(editor, runDirectory);
    await checkSyntaxEditing(editor, original);
    await checkOnTypeFormatting(editor);
    await checkIndentation(editor);
    themes.push(await checkTheme(editor, 'Default Light Modern', vscode.ColorThemeKind.Light));
    themes.push(await checkTheme(editor, 'Default Dark Modern', vscode.ColorThemeKind.Dark));
    await replace(editor, original);
    assert.equal(await document.save(), true);
    const report = {
      mode, vscode: vscode.version, extensionId, extensionPath: loadedPath,
      loadOrigin: mode === 'dev' ? 'development-source' : 'isolated-installed-vsix',
      standaloneLanguageId: document.languageId,
      extensionActive: extension.isActive, themes, debugger: debugChecks,
      workspaceDefinitions: folders.map((folder) => folder.name), incrementalDefinition: true, codeLens: true,
      runnableLenses: true, callableCompletion: true, postfixCompletion: true, indentation: true, formatting: true,
      syntaxEditing: true, onTypeFormatting: true,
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
