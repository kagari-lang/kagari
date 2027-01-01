import assert from 'node:assert/strict';
import { rm } from 'node:fs/promises';
import test from 'node:test';
import { pathToFileURL } from 'node:url';
import { productDirectory } from '../../scripts/stage-zed.mjs';
import { prepareWorkspace, requestEvidence } from '../../scripts/test-zed-host.mjs';

test('Zed probe distinguishes absent CodeLens requests from gated replies and unsupported commands', async t => {
  const directory = await productDirectory(undefined, 'zed-lens-');
  t.after(() => rm(directory, { recursive: true, force: true }));
  const workspace = await prepareWorkspace(directory, process.execPath, true);
  assert.deepEqual(workspace.settings.codeLens, { references: true, implementations: true, runnables: true });
  const capabilities = {};
  const frames = [{ direction: 'client', message: { id: 1, method: 'initialize', params: { capabilities } } }];
  const evidence = () => requestEvidence(frames, workspace);
  assert.equal((await evidence()).codeLensReplies, 0);
  const textDocument = { uri: pathToFileURL(workspace.source).href };
  const result = [];
  frames.push({ direction: 'client', message: { id: 2, method: 'textDocument/codeLens', params: { textDocument } } },
    { direction: 'server', message: { id: 2, result } });
  assert.equal((await evidence()).codeLensReplies, 1);
  result.push({ data: { kind: 'Run' } });
  await assert.rejects(evidence, /without Kagari command support/);
  result.length = 0;
  capabilities.experimental = { kagari: { commands: ['kagari.run'] } };
  await assert.rejects(evidence, /must not advertise/);
});
