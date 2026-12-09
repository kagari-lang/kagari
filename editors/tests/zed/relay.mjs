// Record the actual stdio bytes between Zed and the real analyzer.
import { spawn } from 'node:child_process';
import { appendFileSync } from 'node:fs';

const [analyzer, transcript, ...args] = process.argv.slice(2);
const child = spawn(analyzer, args, { stdio: ['pipe', 'pipe', 'inherit'], windowsHide: true });

function recordFrames(stream, direction) {
  let buffered = Buffer.alloc(0);
  stream.on('data', (chunk) => {
    buffered = Buffer.concat([buffered, chunk]);
    for (;;) {
      const end = buffered.indexOf('\r\n\r\n');
      if (end < 0) return;
      const header = buffered.subarray(0, end).toString('ascii');
      const size = Number(/^content-length: *(\d+) *\r?$/im.exec(header)?.[1]);
      if (!Number.isSafeInteger(size) || size < 0 || size > 16 * 1024 * 1024) {
        throw new Error('Invalid LSP Content-Length');
      }
      if (buffered.length < end + 4 + size) return;
      const message = JSON.parse(buffered.subarray(end + 4, end + 4 + size).toString('utf8'));
      appendFileSync(transcript, JSON.stringify({ direction, message }) + '\n');
      buffered = buffered.subarray(end + 4 + size);
    }
  });
}

recordFrames(process.stdin, 'client');
recordFrames(child.stdout, 'server');
process.stdin.pipe(child.stdin);
child.stdout.pipe(process.stdout);
child.stdin.on('error', (error) => {
  if (error.code !== 'EPIPE') throw error;
});
child.once('close', (code) => {
  process.exitCode = code ?? 1;
  process.stdin.unref();
});
