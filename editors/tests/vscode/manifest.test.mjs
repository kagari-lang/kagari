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
  assert.deepEqual(manifest.activationEvents, ['onLanguage:kagari']);
  assert.deepEqual(manifest.extensionKind, ['workspace']);
  assert.equal(manifest.capabilities.untrustedWorkspaces.supported, false);
  assert.ok(manifest.dependencies['vscode-languageclient']);
  assert.equal(manifest.browser, undefined);
  assert.deepEqual(manifest.contributes.languages.map(({ id, extensions }) => ({ id, extensions })),
    [{ id: 'kagari', extensions: ['.kgr'] }]);
  const [contribution] = manifest.contributes.grammars;
  assert.equal(contribution.language, 'kagari');
  assert.equal(contribution.scopeName, 'source.kagari');
  // A blanket tokenTypes override would also override nested strings/comments in holes.
  assert.equal(contribution.tokenTypes, undefined);
  const grammar = await json(contribution.path);
  assert.equal(grammar.scopeName, contribution.scopeName);
  await json(manifest.contributes.languages[0].configuration);
  assert.deepEqual(manifest.contributes.commands.map(({ command }) => command),
    ['kagari.refreshDeclarations', 'kagari.runCheck']);
  const settings = manifest.contributes.configuration.properties;
  assert.equal(settings['kagari.server.path'].default, 'kagari-analyzer');
  assert.equal(settings['kagari.server.path'].scope, 'machine');
  assert.equal(settings['kagari.server.debugTcpAddress'].default, '');
  assert.equal(settings['kagari.server.trace'].default, 'off');
  assert.equal(settings['kagari.lint.enabled'].default, true);
  const callableSnippets = settings['kagari.completion.callableSnippets'];
  assert.deepEqual(callableSnippets.enum, ['addParentheses', 'none']);
  assert.equal(callableSnippets.default, 'addParentheses');
  assert.equal(callableSnippets.scope, 'window');
  const maxWidth = settings['kagari.format.maxWidth'];
  assert.deepEqual(maxWidth.type, ['integer', 'null']);
  assert.equal(maxWidth.default, null);
  assert.equal(maxWidth.scope, 'window');
  assert.equal(maxWidth.minimum, 20);
  assert.equal(maxWidth.maximum, 1000);
  assert.equal(settings['kagari.inlayHints.bindingTypes'].default, true);
  assert.equal(settings['kagari.inlayHints.closureParameterTypes'].default, true);
  assert.equal(settings['kagari.inlayHints.chainedTypes'].default, true);
  assert.equal(settings['kagari.codeLens.references'].default, false);
  assert.equal(settings['kagari.codeLens.implementations'].default, false);
  assert.equal(settings['kagari.checkOnSave.mode'].default, 'inProcess');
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
    '!language-configuration.json', '!syntaxes/', '!syntaxes/kagari.tmLanguage.json', '!dist/',
    '!dist/extension.cjs', '!dist/terminateProcess.sh', '!dist/THIRD-PARTY-NOTICES.txt']);
  const notice = await readFile(new URL('LICENSE', extension), 'utf8');
  assert.ok(notice.includes('SPDX-License-Identifier: MIT OR Apache-2.0'));
  for (const name of ['LICENSE-MIT', 'LICENSE-APACHE']) {
    assert.ok(notice.includes(name));
    assert.equal(await readFile(new URL(name, extension), 'utf8'),
      await readFile(new URL(`../../../${name}`, import.meta.url), 'utf8'));
  }
});
