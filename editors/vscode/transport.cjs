const { existsSync } = require('node:fs');
const net = require('node:net');
const path = require('node:path');

function loopbackEndpoint(address, setting = 'Address') {
  const match = typeof address === 'string' && /^(\[[^\]]+\]|[^:]+):(\d+)$/.exec(address);
  const host = match?.[1] === '[::1]' ? '::1' : match?.[1] === 'localhost' ? '127.0.0.1' : match?.[1];
  const port = Number(match?.[2]);
  if (!host || !(host === '::1' || (net.isIPv4(host) && host.startsWith('127.')))
    || !Number.isInteger(port) || port < 1 || port > 65535) {
    throw new Error(`${setting} requires a loopback IP and a port from 1 to 65535`);
  }
  return { host, port };
}

function socketStreams(endpoint) {
  return new Promise((resolve, reject) => {
    const socket = net.createConnection(endpoint);
    const timedOut = () => socket.destroy(new Error('Timed out connecting to the Kagari analyzer'));
    socket.setTimeout(5000, timedOut);
    socket.once('error', reject);
    socket.once('connect', () => {
      socket.setTimeout(0);
      socket.off('timeout', timedOut);
      socket.off('error', reject);
      resolve({ reader: socket, writer: socket });
    });
  });
}

function serverOptions(settings, directory = __dirname) {
  const address = settings.get('server.debugTcpAddress', '').trim();
  if (address) {
    const endpoint = loopbackEndpoint(address, 'kagari.server.debugTcpAddress');
    return () => socketStreams(endpoint);
  }
  const bundled = path.join(directory, process.platform === 'win32' ? 'kagari-analyzer.exe' : 'kagari-analyzer');
  const command = settings.get('server.path', '').trim() || (existsSync(bundled) ? bundled : 'kagari-analyzer');
  const trace = settings.get('server.trace', 'off').trim();
  if (trace && trace !== 'off' && trace !== 'stderr' && !path.isAbsolute(trace)) {
    throw new Error('kagari.server.trace requires off, stderr, or an absolute file path');
  }
  const args = ['--stdio'];
  if (trace && trace !== 'off') args.push('--trace', trace);
  return { command, args };
}

module.exports = { loopbackEndpoint, serverOptions };
