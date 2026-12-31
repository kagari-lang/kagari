const assert = require('node:assert/strict');
const { spawn } = require('node:child_process');
const { once } = require('node:events');
const path = require('node:path');
const { createInterface } = require('node:readline');
const vscode = require('vscode');

async function runSession(folder, config) {
  const stopped = Promise.withResolvers();
  const ended = Promise.withResolvers();
  const messages = [];
  let session;
  const tracker = vscode.debug.registerDebugAdapterTrackerFactory('kagari', {
    createDebugAdapterTracker(current) {
      session = current;
      return {
        onDidSendMessage(message) {
          messages.push(message);
          if (message.event === 'stopped') stopped.resolve(message.body);
        },
      };
    },
  });
  const listener = vscode.debug.onDidTerminateDebugSession(current => {
    if (current.id === session?.id) ended.resolve();
  });
  try {
    assert.equal(await vscode.debug.startDebugging(folder, config, { suppressDebugView: true }), true);
    const stop = await Promise.race([stopped.promise, ended.promise]);
    assert.ok(stop, `Terminated without a stop: ${JSON.stringify(messages)}`);
    const thread = { threadId: stop.threadId };
    const { stackFrames: [frame] } = await session.customRequest('stackTrace', thread);
    if (config.stopOnEntry) {
      assert.equal(stop.reason, 'pause');
      assert.equal(typeof frame.instructionPointerReference, 'string');
      assert.equal(frame.source, undefined);
    } else {
      assert.equal(stop.reason, 'breakpoint');
      assert.equal(frame.name, 'show');
      assert.equal(frame.line, 4);
      const reply = messages.find(message => message.command === 'setBreakpoints');
      assert.equal(reply?.body.breakpoints[0].verified, true);
    }
    await session.customRequest('continue', thread);
    await ended.promise;
    for (const command of ['initialize', config.request, 'configurationDone']) {
      assert.ok(messages.some(message => message.command === command && message.success), command);
    }
    assert.ok(messages.some(message => message.event === 'output' && message.body.category === 'stdout'
      && message.body.output === 'λ = 42\n'));
    assert.ok(messages.some(message => message.event === 'terminated'));
  } finally {
    tracker.dispose();
    listener.dispose();
    if (session && session.id === vscode.debug.activeDebugSession?.id) await vscode.debug.stopDebugging(session);
  }
}

exports.checkDebugger = async function checkDebugger(extension, folder, directory, kg, record) {
  const [launch, attach] = extension.packageJSON.contributes.debuggers[0].initialConfigurations;
  assert.equal(extension.isActive, false, 'Exercise debug activation without opening a Kagari document');
  await runSession(folder, { ...launch, program: path.join(directory, 'source free.kapp'), stopOnEntry: true });
  assert.equal(extension.isActive, true);
  await record('[kagari-host] debug activation, source-free stdio launch, instruction stop and output passed');

  const program = path.join(directory, 'attach.kgr');
  const point = new vscode.SourceBreakpoint(new vscode.Location(vscode.Uri.file(program), new vscode.Position(3, 0)));
  vscode.debug.addBreakpoints([point]);
  try {
    await vscode.window.showTextDocument(vscode.Uri.file(program));
    await runSession(folder, launch);
    await record('[kagari-host] current-file launch and source breakpoint outside the workspace passed');
    await attachSession(folder, attach, kg, program);
    await record('[kagari-host] loopback attach, verified source breakpoint, continue and output passed');
  } finally {
    vscode.debug.removeBreakpoints([point]);
  }
  return ['source-free launch', 'current-file launch', 'loopback attach'];
};

async function attachSession(folder, attach, kg, program) {
  const server = spawn(kg, ['debug', program], {
    windowsHide: true, timeout: 30000, stdio: ['ignore', 'ignore', 'pipe'],
  });
  const lines = createInterface({ input: server.stderr });
  const closed = once(server, 'close');
  try {
    const [line] = await Promise.race([once(lines, 'line'), closed]);
    const match = /^DAP listening on (127\.0\.0\.1:\d+)$/.exec(line);
    assert.ok(match, `Expected kg debug listener, got ${line}`);
    await runSession(folder, { ...attach, address: match[1] });
    assert.deepEqual(await closed, [0, null]);
  } finally {
    lines.close();
    if (server.exitCode === null && server.signalCode === null) server.kill();
  }
}
