import { createWriteStream, existsSync } from 'node:fs';
import { readFile, rename } from 'node:fs/promises';
import { homedir } from 'node:os';
import path from 'node:path';
import { pipeline } from 'node:stream/promises';
import { pathToFileURL } from 'node:url';
import { parse } from 'smol-toml';
import yazl from 'yazl';
import { buildAnalyzer, executable, platform } from './analyzer.mjs';
import { artifactsDirectory, extensionSource, runtimeFiles } from './stage-zed.mjs';
import { buildOptions, buildZed } from './test-zed-build.mjs';

export function zedDataDirectory() {
  if (process.platform === 'win32') return path.join(process.env.LOCALAPPDATA, 'Zed');
  if (process.platform === 'darwin') return path.join(homedir(), 'Library', 'Application Support', 'Zed');
  return path.join(process.env.XDG_DATA_HOME || path.join(homedir(), '.local', 'share'), 'zed');
}

export async function packageLayout() {
  const manifest = await readFile(path.join(extensionSource, 'extension.toml'));
  const { id, version } = parse(manifest.toString());
  if (id !== 'kagari' || !/^\d+\.\d+\.\d+$/.test(version)) throw new Error('Unexpected Kagari extension identity');
  const archive = path.join(artifactsDirectory, `kagari-zed-${version}-${platform}.zip`);
  const files = [...await runtimeFiles(), 'LICENSE-APACHE', 'LICENSE-MIT'].map(name => `installed/kagari/${name}`);
  const server = `work/kagari/bin/${executable}`;
  return { archive, manifest, files: [...files, server, 'INSTALL.txt'], server };
}

export async function packageZed(stage, layout, analyzer) {
  const zip = new yazl.ZipFile();
  for (const entry of layout.files) {
    if (entry === 'INSTALL.txt') {
      zip.addBuffer(await readFile(path.join(extensionSource, entry)), entry);
      continue;
    }
    if (entry === layout.server) {
      zip.addBuffer(await readFile(analyzer), entry, { mode: 0o100755 });
      continue;
    }
    const name = entry.slice('installed/kagari/'.length);
    // The staged dev manifest points at a file:// checkout. Installed extensions load the compiled grammar.
    const root = name.startsWith('LICENSE-') ? path.resolve(extensionSource, '../..') : stage.extensionDirectory;
    const bytes = name === 'extension.toml' ? layout.manifest : await readFile(path.join(root, name));
    zip.addBuffer(bytes, entry);
  }
  const temporary = path.join(stage.directory, 'package.zip');
  const written = pipeline(zip.outputStream, createWriteStream(temporary, { flags: 'wx' }));
  zip.end();
  await written;
  await rename(temporary, layout.archive);
}

if (process.argv[1] && pathToFileURL(path.resolve(process.argv[1])).href === import.meta.url) {
  const options = buildOptions(process.argv.slice(2));
  if (!options.sdkPath && !process.env.WASI_SDK_PATH && !options.download && !options.wsl) {
    const cached = path.join(zedDataDirectory(), 'extensions', 'build', 'wasi-sdk');
    if (existsSync(path.join(cached, 'VERSION')) && (await readFile(path.join(cached, 'VERSION'), 'utf8')).split(/\r?\n/)[0] === '34.0') {
      options.sdkPath = cached;
    }
  }
  const layout = await packageLayout();
  await packageZed(await buildZed(options), layout, buildAnalyzer());
  console.log(`Packaged ${layout.archive}`);
}
