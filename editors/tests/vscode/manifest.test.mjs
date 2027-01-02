import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';

const extension = new URL('../../vscode/', import.meta.url);
const json = async (name) => JSON.parse(await readFile(new URL(name, extension), 'utf8'));

test('manifest contributes Kagari syntax and activates the bundled language client', async () => {
  const manifest = await json('package.json');
  assert.equal(manifest.name, 'kagari-language');
  assert.equal(manifest.publisher, 'kagari-lang');
  assert.equal(manifest.license, 'MIT OR Apache-2.0');
  assert.equal(manifest.engines.vscode, '^1.142.0');
  assert.equal(manifest.main, './dist/extension.cjs');
  assert.deepEqual(manifest.activationEvents, ['onLanguage:kagari', 'onDebugResolve:kagari']);
  assert.deepEqual(manifest.extensionKind, ['workspace']);
  assert.equal(manifest.capabilities.untrustedWorkspaces.supported, false);
  assert.ok(manifest.dependencies['vscode-languageclient']);
  assert.equal(manifest.browser, undefined);
  assert.deepEqual(manifest.contributes.languages.map(({ id, extensions }) => ({ id, extensions })),
    [{ id: 'kagari', extensions: ['.kgr'] }]);
  assert.deepEqual(manifest.contributes.semanticTokenModifiers.map(({ id }) => id), ['mutable']);
  const [contribution] = manifest.contributes.grammars;
  assert.equal(contribution.language, 'kagari');
  assert.equal(contribution.scopeName, 'source.kagari');
  // A blanket tokenTypes override would also override nested strings/comments in holes.
  assert.equal(contribution.tokenTypes, undefined);
  const grammar = await json(contribution.path);
  assert.equal(grammar.scopeName, contribution.scopeName);
  const [language] = manifest.contributes.languages;
  await json(language.configuration);
  const [theme] = manifest.contributes.iconThemes;
  const icons = await json(theme.path);
  for (const mode of ['light', 'dark']) {
    const suffixes = { ...icons.fileExtensions, ...icons[mode]?.fileExtensions };
    assert.deepEqual(Object.keys(suffixes).sort(), ['kapp', 'kbc', 'kgr']);
    for (const suffix of ['kgr', 'kbc', 'kapp']) {
      const file = suffix === 'kapp' ? 'kapp.svg' : `${suffix}-${mode}.svg`;
      const { iconPath } = icons.iconDefinitions[suffixes[suffix]];
      assert.equal(iconPath, `./dist/icons/${file}`);
      if (suffix === 'kgr') assert.equal(language.icon[mode], iconPath);
    }
  }
  assert.deepEqual(manifest.contributes.commands.map(({ command }) => command), [
    'kagari.refreshDeclarations', 'kagari.runCheck', 'kagari.joinLines', 'kagari.moveItemUp', 'kagari.moveItemDown',
  ]);
  for (const command of manifest.contributes.commands.slice(2)) {
    assert.equal(command.enablement, 'editorLangId == kagari && !editorReadonly && !editorHasMultipleSelections');
  }
  const settings = manifest.contributes.configuration.properties;
  assert.equal(settings['kagari.server.path'].default, '');
  assert.equal(settings['kagari.server.path'].scope, 'machine');
  assert.equal(settings['kagari.server.debugTcpAddress'].default, '');
  assert.equal(settings['kagari.server.trace'].default, 'off');
  assert.equal(settings['kagari.lint.enabled'].default, true);
  const callableSnippets = settings['kagari.completion.callableSnippets'];
  assert.deepEqual(callableSnippets.enum, ['addParentheses', 'fillArguments', 'none']);
  assert.equal(callableSnippets.default, 'addParentheses');
  assert.equal(callableSnippets.scope, 'window');
  const postfix = settings['kagari.completion.postfix.enable'];
  assert.equal(postfix.type, 'boolean');
  assert.equal(postfix.default, true);
  assert.equal(postfix.scope, 'window');
  const maxWidth = settings['kagari.format.maxWidth'];
  assert.deepEqual(maxWidth.type, ['integer', 'null']);
  assert.equal(maxWidth.default, null);
  assert.equal(maxWidth.scope, 'window');
  assert.equal(maxWidth.minimum, 20);
  assert.equal(maxWidth.maximum, 1000);
  assert.equal(settings['kagari.inlayHints.parameterNames'].default, true);
  assert.equal(settings['kagari.inlayHints.bindingTypes'].default, true);
  assert.equal(settings['kagari.inlayHints.closureParameterTypes'].default, true);
  assert.equal(settings['kagari.inlayHints.chainedTypes'].default, true);
  assert.equal(settings['kagari.codeLens.references'].default, false);
  assert.equal(settings['kagari.codeLens.implementations'].default, false);
  const runnables = settings['kagari.codeLens.runnables'];
  assert.equal(runnables.type, 'boolean');
  assert.equal(runnables.default, false);
  assert.equal(runnables.scope, 'window');
  assert.equal(settings['kagari.checkOnSave.mode'].default, 'inProcess');
});

test('debug configurations launch local programs or attach to a separate DAP endpoint', async () => {
  const { categories, contributes } = await json('package.json');
  assert.ok(categories.includes('Debuggers'));
  assert.deepEqual(contributes.breakpoints, [{ language: 'kagari' }]);
  const [adapter] = contributes.debuggers;
  assert.equal(adapter.type, 'kagari');
  assert.deepEqual(adapter.languages, ['kagari']);
  const { launch, attach } = adapter.configurationAttributes;
  assert.deepEqual(launch.required, ['program']);
  assert.equal(launch.properties.program.default, '${file}');
  assert.equal(launch.properties.stopOnEntry.type, 'boolean');
  assert.equal(launch.properties.stopOnEntry.default, false);
  assert.deepEqual(attach.required, ['address']);
  assert.equal(attach.properties.address.type, 'string');
  const [run, connect] = adapter.initialConfigurations;
  assert.deepEqual(run, { name: 'Kagari: Launch Current File', type: 'kagari', request: 'launch',
    program: '${file}', stopOnEntry: false });
  assert.deepEqual(connect, { name: 'Kagari: Attach', type: 'kagari', request: 'attach', address: '127.0.0.1:4711' });
  const snippets = adapter.configurationSnippets.map(({ body }) => body);
  assert.deepEqual(snippets, [{ ...run, program: '^"\\${file}"' }, { ...connect, address: '${1:127.0.0.1:4711}' }]);
  const settings = contributes.configuration.properties;
  assert.equal(settings['kagari.debug.kgPath'].scope, 'machine');
  assert.equal(settings['kagari.debug.kgPath'].default, '');
  assert.match(settings['kagari.server.debugTcpAddress'].description, /LSP only/);
});

test('editing configuration pairs only supported delimiters and respects lexical categories', async () => {
  const configuration = await json('language-configuration.json');
  assert.deepEqual(configuration.comments, { lineComment: '//', blockComment: ['/*', '*/'] });
  assert.deepEqual(configuration.brackets, [['{', '}'], ['[', ']'], ['(', ')']]);
  assert.deepEqual(configuration.autoClosingPairs.map(({ open, close }) => [open, close]),
    [['{', '}'], ['[', ']'], ['(', ')'], ['"', '"'], ["'", "'"]]);
  for (const pair of configuration.autoClosingPairs) {
    assert.deepEqual(pair.notIn, ['string', 'comment']);
  }
  assert.deepEqual(configuration.surroundingPairs,
    [['{', '}'], ['[', ']'], ['(', ')'], ['"', '"'], ["'", "'"]]);
});

test('packaging uses a payload allowlist and repository-consistent license texts', async () => {
  const ignore = await readFile(new URL('.vscodeignore', extension), 'utf8');
  const rules = ignore.split(/\r?\n/).filter((line) => line && !line.startsWith('#'));
  assert.deepEqual(rules, ['**', '!package.json', '!README.md', '!LICENSE', '!LICENSE-MIT', '!LICENSE-APACHE',
    '!icon.png', '!kagari-icon-theme.json',
    '!language-configuration.json', '!syntaxes/', '!syntaxes/kagari.tmLanguage.json', '!dist/',
    '!dist/extension.cjs', '!dist/kagari-analyzer', '!dist/kagari-analyzer.exe',
    '!dist/terminateProcess.sh', '!dist/THIRD-PARTY-NOTICES.txt',
    '!dist/icons/kgr-light.svg', '!dist/icons/kgr-dark.svg', '!dist/icons/kbc-light.svg',
    '!dist/icons/kbc-dark.svg', '!dist/icons/kapp.svg']);
  const manifest = await json('package.json');
  assert.equal(manifest.icon, 'icon.png');
  const png = await readFile(new URL(manifest.icon, extension));
  assert.equal(png.subarray(0, 8).toString('hex'), '89504e470d0a1a0a');
  assert.deepEqual([png.readUInt32BE(16), png.readUInt32BE(20)], [256, 256]);
  const notice = await readFile(new URL('LICENSE', extension), 'utf8');
  assert.ok(notice.includes('SPDX-License-Identifier: MIT OR Apache-2.0'));
  for (const name of ['LICENSE-MIT', 'LICENSE-APACHE']) {
    assert.ok(notice.includes(name));
    assert.equal(await readFile(new URL(name, extension), 'utf8'),
      await readFile(new URL(`../../../${name}`, import.meta.url), 'utf8'));
  }
});
