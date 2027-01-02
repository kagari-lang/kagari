import assert from 'node:assert/strict';
import { readFile, rm, writeFile } from 'node:fs/promises';
import test from 'node:test';
import { pathToFileURL } from 'node:url';
import { productDirectory } from '../../scripts/stage-zed.mjs';
import { assertPostfix, prepareWorkspace, requestEvidence } from '../../scripts/test-zed-host.mjs';

const point = character => ({ line: 2, character });
const range = (start, end) => ({ start: point(start), end: point(end) });
const member = { label: 'ifx', filterText: 'ifx', sortText: '1_ifx' };
const snippet = {
  label: 'if', kind: 15, filterText: 'if', sortText: '9_if', insertTextFormat: 2,
  textEdit: { range: range(8, 10), newText: 'if ifx {\n        $0\n    }' },
  additionalTextEdits: [{ range: range(4, 8), newText: '' }],
};

for (const mode of ['postfix', 'ifx', 'postfix-off']) {
  test(`Zed ${mode} probe checks the initial list and saved edit, not just a completion request`, async t => {
    const directory = await productDirectory(undefined, 'zed-postfix-');
    t.after(() => rm(directory, { recursive: true, force: true }));
    const workspace = await prepareWorkspace(directory, process.execPath, true, mode, false);
    const { source, completion } = workspace;
    const draft = await readFile(source, 'utf8');
    assert.equal(draft.split('\n')[2], '    ifx.if;');
    assert.deepEqual(completion.position, point(10));
    assert.deepEqual(workspace.settings.completion, {
      callableSnippets: mode === 'postfix' ? 'none' : 'addParentheses', postfix: { enable: mode !== 'postfix-off' },
    });

    const textDocument = { uri: pathToFileURL(source).href };
    const client = (method, params) => ({ direction: 'client', message: { method, params } });
    const change = edit => client('textDocument/didChange', { textDocument, contentChanges: [edit] });
    const items = mode === 'postfix-off' ? [member] : [member, snippet];
    const frames = [
      { direction: 'client', message: { id: 1, method: 'textDocument/completion', params: { textDocument, position: point(10) } } },
      { direction: 'server', message: { id: 1, result: { items } } },
    ];
    const saved = draft.replace('ifx.if;', mode === 'postfix' ? 'if ifx {\n        // ok\n    };' : 'ifx.ifx();');
    const check = async () => assertPostfix(completion, await requestEvidence(frames, workspace));
    if (mode === 'ifx') frames.push(change({ range: range(10, 10), text: 'x' }));
    frames.push(change({ text: saved }));
    await assert.rejects(check, /saved buffer/);
    await writeFile(source, saved);
    await check();
    if (mode === 'postfix') {
      for (const invalid of [{ filterText: 'ifx.if' }, { additionalTextEdits: [] },
        { textEdit: { ...snippet.textEdit, range: range(4, 10) } }, { sortText: '0_if' }]) {
        items[1] = { ...snippet, ...invalid };
        await assert.rejects(check, assert.AssertionError);
      }
    } else if (mode === 'ifx') {
      frames.splice(2, 1);
      await assert.rejects(check, /Expected x/);
    } else {
      items.push(snippet);
      await assert.rejects(check, /Postfix disabled/);
    }
  });
}
