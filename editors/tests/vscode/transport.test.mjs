import assert from 'node:assert/strict';
import { once } from 'node:events';
import { mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { createServer } from 'node:net';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import transport from '../../vscode/transport.cjs';

const { loopbackEndpoint, serverOptions } = transport;
const config = (entries = {}) => ({ get: (key, fallback) => entries[key] ?? fallback });

test('stdio prefers an override to the packaged analyzer and falls back to PATH only without a bundle', async t => {
  const root = fileURLToPath(new URL('../../../target/editors/', import.meta.url));
  await mkdir(root, { recursive: true });
  const directory = await mkdtemp(path.join(root, 'VS Code extension '));
  t.after(() => rm(directory, { recursive: true, force: true }));
  assert.deepEqual(serverOptions(config(), directory), { command: 'kagari-analyzer', args: ['--stdio'] });
  const binary = path.join(directory, process.platform === 'win32' ? 'kagari-analyzer.exe' : 'kagari-analyzer');
  await writeFile(binary, 'packaged');
  assert.deepEqual(serverOptions(config({ 'server.path': '' }), directory), { command: binary, args: ['--stdio'] });
  for (const trace of ['stderr', path.resolve('trace.jsonl')]) {
    assert.deepEqual(serverOptions(config({ 'server.path': 'analyzer under test', 'server.trace': trace }), directory),
      { command: 'analyzer under test', args: ['--stdio', '--trace', trace] });
  }
  assert.throws(() => serverOptions(config({ 'server.trace': '../trace.jsonl' })), /absolute file path/);
});

test('debug TCP accepts only local endpoints and binds localhost to IPv4 without DNS', () => {
  assert.deepEqual(loopbackEndpoint('127.0.0.2:9257'), { host: '127.0.0.2', port: 9257 });
  assert.deepEqual(loopbackEndpoint('[::1]:9257'), { host: '::1', port: 9257 });
  assert.deepEqual(loopbackEndpoint('localhost:9257'), { host: '127.0.0.1', port: 9257 });
  for (const rejected of ['0.0.0.0:9257', '192.0.2.1:9257', 'example.test:9257', '[::]:9257',
    '127.0.0.1:0', '127.0.0.1:65536', '127.0.0.1']) {
    assert.throws(() => loopbackEndpoint(rejected), /loopback IP/);
  }
  assert.equal(typeof serverOptions(config({ 'server.debugTcpAddress': '[::1]:9257' })), 'function');
});

test('the debug transport supplies a connected reader and writer on the same loopback socket', { timeout: 6000 }, async ({ signal }) => {
  const listener = createServer((socket) => socket.pipe(socket));
  listener.listen({ host: '127.0.0.1', port: 0 });
  await once(listener, 'listening');
  let streams;
  try {
    const connect = serverOptions(config({ 'server.debugTcpAddress': `127.0.0.1:${listener.address().port}` }));
    streams = await connect();
    assert.equal(streams.reader, streams.writer);
    const response = once(streams.reader, 'data', { signal });
    streams.writer.write('protocol bytes');
    const [bytes] = await response;
    assert.equal(bytes.toString('utf8'), 'protocol bytes');
  } finally {
    streams?.writer.destroy();
    await new Promise((resolve) => listener.close(resolve));
  }
});
