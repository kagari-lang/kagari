import { spawnSync } from 'node:child_process';
import { chmod, copyFile, mkdir, readFile, readdir, rm, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { build } from 'esbuild';
import { buildAnalyzer, executable, platform } from './analyzer.mjs';
import { stageFileIcons } from './file-icons.mjs';

const require = createRequire(import.meta.url);
const extension = fileURLToPath(new URL('../vscode/', import.meta.url));
const artifacts = new URL('../../target/editors/', import.meta.url);

async function bundledNotices(inputs) {
  const roots = new Set();
  for (const input of Object.keys(inputs)) {
    const parts = path.resolve(extension, input).split(path.sep);
    const modules = parts.lastIndexOf('node_modules');
    if (modules < 0) continue;
    const scoped = parts[modules + 1].startsWith('@');
    roots.add(parts.slice(0, modules + (scoped ? 3 : 2)).join(path.sep));
  }
  const notices = await Promise.all([...roots].map(async (root) => {
    const { name, version } = JSON.parse(await readFile(path.join(root, 'package.json'), 'utf8'));
    const files = (await readdir(root)).filter((entry) => /^licen[cs]e(?:[.-]|$)/i.test(entry)).sort();
    if (!files.length) throw new Error(`Missing bundled dependency license: ${name}@${version}`);
    const licenses = await Promise.all(files.map((entry) => readFile(path.join(root, entry), 'utf8')));
    return `${name}@${version}\n\n${licenses.join('\n').trim()}\n`;
  }));
  return notices.sort().join('\n');
}

const dist = path.join(extension, 'dist');
const { metafile } = await build({
  absWorkingDir: extension,
  entryPoints: ['extension.cjs'],
  outfile: path.join(dist, 'extension.cjs'),
  platform: 'node', format: 'cjs', target: 'node22', bundle: true,
  external: ['vscode'], metafile: true,
});
// The client's POSIX forced-shutdown path looks up this executable beside the bundle.
const terminator = path.join(dist, 'terminateProcess.sh');
await copyFile(require.resolve('vscode-languageclient/lib/node/terminateProcess.sh'), terminator);
await chmod(terminator, 0o755);
await writeFile(path.join(dist, 'THIRD-PARTY-NOTICES.txt'), await bundledNotices(metafile.inputs));
await stageFileIcons(dist);

if (!process.argv.includes('--build-only')) {
  const analyzer = buildAnalyzer();
  await rm(path.join(dist, executable.endsWith('.exe') ? 'kagari-analyzer' : 'kagari-analyzer.exe'), { force: true });
  await copyFile(analyzer, path.join(dist, executable));
  await chmod(path.join(dist, executable), 0o755);
  const { name, version, repository } = JSON.parse(await readFile(path.join(extension, 'package.json'), 'utf8'));
  const readmeBase = `${repository.url.replace(/\.git$/, '')}/blob/HEAD/${repository.directory}`;
  await mkdir(artifacts, { recursive: true });
  // Runtime libraries are inside dist/extension.cjs; workspace dependency trees stay outside the VSIX.
  const result = spawnSync(process.execPath, [require.resolve('@vscode/vsce/vsce'),
    'package', '--no-dependencies', '--target', platform, '--baseContentUrl', readmeBase,
    '--out', fileURLToPath(new URL(`${name}-${version}-${platform}.vsix`, artifacts))],
  { cwd: extension, stdio: 'inherit', timeout: 120000, windowsHide: true });
  if (result.error) throw result.error;
  if (result.status !== 0) throw new Error(`VSIX packaging failed (${result.signal ?? result.status})`);
}
