import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { lstat, mkdir, mkdtemp, readFile, readdir, realpath, rename, rm, symlink, writeFile } from 'node:fs/promises';
import path from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { parse } from 'smol-toml';
import { artifactsDirectory, checkoutGrammar, grammarAssets, grammarSubpath,
  productDirectory, runGit, snapshotGrammar, stageZed } from '../../scripts/stage-zed.mjs';
import { buildZed } from '../../scripts/test-zed-build.mjs';
import { packageLayout, packageZed } from '../../scripts/package-zed.mjs';
import { installZed } from '../../scripts/install-zed.mjs';

const repository = fileURLToPath(new URL('../../../', import.meta.url));
const sourceExtension = path.join(repository, 'editors', 'zed');

async function files(directory, prefix = '') {
  const result = [];
  for (const entry of await readdir(directory, { withFileTypes: true })) {
    if (entry.name === '.git') continue;
    const relative = prefix + entry.name;
    if (entry.isDirectory()) result.push(...await files(path.join(directory, entry.name), relative + '/'));
    else result.push(relative);
  }
  return result.sort();
}

test('current grammar snapshot has a reproducible SHA and supports Zed-style shallow file URL fetch',
  { timeout: 120000 }, async () => {
    await mkdir(artifactsDirectory, { recursive: true });
    const directory = await mkdtemp(path.join(artifactsDirectory, 'zed staging 雪 #%-'));
    const snapshot = await snapshotGrammar({ directory });
    assert.match(snapshot.repositoryUrl, /^file:\/\//);
    assert.ok(snapshot.repositoryUrl.includes('%20') && snapshot.repositoryUrl.includes('%23'), 'Escape local Git URLs');
    assert.equal(await realpath(fileURLToPath(snapshot.repositoryUrl)), snapshot.grammarRepository);
    assert.match(snapshot.revision, /^[a-f0-9]{40}$/);
    assert.deepEqual(await files(snapshot.grammarRepository), grammarAssets.map((asset) => `${grammarSubpath}/${asset}`).sort(),
      'Snapshot only generated grammar assets, scanner and metadata: no dependencies, binaries or second query copy');
    assert.equal(runGit(snapshot.grammarRepository, ['rev-parse', 'HEAD']), snapshot.revision);
    assert.equal(runGit(snapshot.grammarRepository, ['log', '--format=%P', '-1']), '', 'Synthetic snapshot has no workspace history');
    const extensionDirectory = path.join(snapshot.directory, 'extension');
    const checkout = await checkoutGrammar({ ...snapshot, extensionDirectory });
    for (const asset of grammarAssets) {
      assert.deepEqual(await readFile(path.join(checkout, asset)),
        await readFile(path.join(repository, grammarSubpath, asset)), `Zed-style fetch checks out current ${asset}`);
    }
    const checkoutRepository = path.join(extensionDirectory, 'grammars', 'kagari');
    assert.equal(runGit(checkoutRepository, ['rev-parse', 'HEAD']), snapshot.revision);
    assert.equal(runGit(checkoutRepository, ['rev-parse', '--is-shallow-repository']), 'true');
    assert.equal(runGit(checkoutRepository, ['remote', 'get-url', 'origin']), snapshot.repositoryUrl);
    const second = await snapshotGrammar();
    assert.equal(second.revision, snapshot.revision, 'Identical bytes yield the same snapshot SHA regardless of output directory');
  });

test('staged extension preserves its monorepo path and ships queries and file icon themes',
  { timeout: 60000 }, async () => {
    const before = await readFile(path.join(sourceExtension, 'extension.toml'));
    const sourceManifest = parse(before.toString());
    const stage = await stageZed();
    const manifest = parse(await readFile(stage.manifestPath, 'utf8'));
    const grammar = manifest.grammars.kagari;
    assert.equal(grammar.repository, stage.repositoryUrl);
    assert.equal(grammar.path, grammarSubpath);
    assert.equal(grammar.rev, stage.revision);
    assert.match(grammar.rev, /^[a-f0-9]{40}$/);
    assert.deepEqual({ ...grammar, repository: sourceManifest.grammars.kagari.repository,
      rev: sourceManifest.grammars.kagari.rev }, { ...sourceManifest.grammars.kagari });
    assert.deepEqual({ ...manifest, grammars: sourceManifest.grammars }, { ...sourceManifest },
      'Staging only rewrites the grammar repository and revision');
    assert.deepEqual(await readFile(path.join(sourceExtension, 'extension.toml')), before,
      'Do not put local paths or synthetic revisions in the maintained manifest');
    await readFile(path.join(stage.grammarRepository, grammar.path, 'src', 'parser.c'));
    const sourceLanguages = path.join(sourceExtension, 'languages', 'kagari');
    const expectedLanguageFiles = (await readdir(sourceLanguages))
      .filter((name) => name === 'config.toml' || name.endsWith('.scm')).sort();
    const adapterAssets = ['Cargo.toml', 'Cargo.lock', 'src/lib.rs', 'icon_themes/kagari.json'];
    const icons = ['kgr-light.svg', 'kgr-dark.svg', 'kbc-light.svg', 'kbc-dark.svg', 'kapp.svg'];
    assert.deepEqual(await files(stage.extensionDirectory), [
      'extension.toml', ...adapterAssets, ...icons.map(name => `icons/${name}`),
      ...expectedLanguageFiles.map(name => `languages/kagari/${name}`),
    ].sort());
    for (const name of adapterAssets) {
      assert.deepEqual(await readFile(path.join(stage.extensionDirectory, name)),
        await readFile(path.join(sourceExtension, name)), `Copy the extension input ${name}`);
    }
    const { themes } = JSON.parse(await readFile(path.join(stage.extensionDirectory, 'icon_themes/kagari.json'), 'utf8'));
    assert.deepEqual(themes.map(theme => theme.appearance).sort(), ['dark', 'light']);
    for (const { appearance, file_suffixes, file_icons } of themes) {
      for (const suffix of ['kgr', 'kbc', 'kapp']) {
        const file = suffix === 'kapp' ? 'kapp.svg' : `${suffix}-${appearance}.svg`;
        const icon = file_icons[file_suffixes[suffix]].path;
        assert.equal(icon, `./icons/${file}`);
        assert.deepEqual(await readFile(path.join(stage.extensionDirectory, icon)),
          await readFile(path.join(repository, 'assets/icons', file)));
      }
    }
    assert.ok(expectedLanguageFiles.includes('highlights.scm') && expectedLanguageFiles.includes('brackets.scm'));
    assert.deepEqual(await files(path.join(stage.extensionDirectory, 'languages', 'kagari')), expectedLanguageFiles);
    for (const name of expectedLanguageFiles) {
      assert.deepEqual(await readFile(path.join(stage.extensionDirectory, 'languages', 'kagari', name)),
        await readFile(path.join(sourceLanguages, name)), `Copy ${name} byte-for-byte from its single source`);
    }
  });

test('staging cannot overwrite source, escape through symlinks, or replace an existing build product', async () => {
  await assert.rejects(productDirectory(sourceExtension, 'unused-'), /below/);
  await assert.rejects(productDirectory(artifactsDirectory, 'unused-'), /below/);
  const directory = await productDirectory(undefined, 'zed-stage-guard-');
  await mkdir(path.join(directory, 'existing'));
  await assert.rejects(productDirectory(directory, 'unused-'), /empty/);
  // A Windows directory junction needs no elevated symlink privilege. The link
  // itself stays in target/editors; rejecting it must not create source children.
  const link = path.join(directory, 'source-link');
  await symlink(sourceExtension, link, process.platform === 'win32' ? 'junction' : 'dir');
  await assert.rejects(productDirectory(path.join(link, 'must-not-be-created'), 'unused-'), /below/);
});

test('install replaces live and dangling dev links without writing through them, and preserves regular installs', async () => {
  const root = await productDirectory(undefined, 'zed-install-');
  const stage = await stageZed({ directory: path.join(root, 'stage') });
  const layout = { ...await packageLayout(), archive: path.join(root, 'kagari.zip') };
  const extension = stage.extensionDirectory;
  const installed = path.join(root, 'extensions', 'installed', 'kagari');
  const link = () => symlink(extension, installed, process.platform === 'win32' ? 'junction' : 'dir');
  await mkdir(path.dirname(installed), { recursive: true });
  await mkdir(path.join(extension, 'grammars'));
  // Opaque payloads here; the SDK-backed build test checks actual WASM contents.
  await writeFile(path.join(extension, 'grammars', 'kagari.wasm'), 'grammar');
  await writeFile(path.join(extension, 'extension.wasm'), 'adapter');
  const analyzer = path.join(stage.directory, 'analyzer');
  await writeFile(analyzer, 'server');
  await packageZed(stage, layout, analyzer);
  await link();
  const { server } = await installZed(layout, root);
  assert.equal(await readFile(server, 'utf8'), 'server');
  assert.equal(path.dirname(server), path.join(root, 'extensions', 'work', 'kagari', 'bin'));
  assert.ok((await lstat(installed)).isDirectory());
  assert.deepEqual(await readFile(path.join(installed, 'extension.toml')), await readFile(path.join(sourceExtension, 'extension.toml')));
  assert.equal(parse(await readFile(stage.manifestPath, 'utf8')).grammars.kagari.repository, stage.repositoryUrl);
  assert.deepEqual(await readdir(path.join(installed, 'grammars')), ['kagari.wasm']);
  assert.deepEqual((await readdir(installed)).sort(), ['LICENSE-APACHE', 'LICENSE-MIT', 'extension.toml',
    'extension.wasm', 'grammars', 'icon_themes', 'icons', 'languages']);
  await rm(installed, { recursive: true });
  await link();
  await rm(stage.directory, { recursive: true });
  await installZed(layout, root);
  assert.equal(await readFile(path.join(installed, 'extension.wasm'), 'utf8'), 'adapter');
  await writeFile(path.join(installed, 'local'), 'keep');
  const { backup } = await installZed(layout, root);
  assert.equal(await readFile(path.join(backup, 'installed/kagari/local'), 'utf8'), 'keep');
  assert.equal(await readFile(path.join(backup, layout.server), 'utf8'), 'server');
  assert.equal(await readFile(path.join(installed, 'grammars', 'kagari.wasm'), 'utf8'), 'grammar');
  await writeFile(path.join(installed, 'local'), 'unchanged');
  await rename(installed, path.join(root, 'saved'));
  await writeFile(installed, 'unexpected file');
  await writeFile(server, 'previous server');
  await assert.rejects(installZed(layout, root), /Unexpected installation entry/);
  assert.equal(await readFile(server, 'utf8'), 'previous server', 'Roll back the binary when the adapter cannot be replaced');
  await rm(installed);
  await rename(path.join(root, 'saved'), installed);
  await writeFile(layout.archive, 'not a zip');
  await assert.rejects(installZed(layout, root), /zip|central directory/i);
  assert.equal(await readFile(path.join(installed, 'local'), 'utf8'), 'unchanged');
  await rm(root, { recursive: true });
});

test('optional real Zed-style WASM build (requires WASI SDK 34)', {
  skip: process.env.KAGARI_TEST_ZED_WASM !== '1' ? 'Set KAGARI_TEST_ZED_WASM=1 and WASI_SDK_PATH to opt in; no automatic download' : false,
  timeout: 180000,
}, async () => {
  const wsl = process.env.KAGARI_TEST_ZED_WSL || undefined;
  const result = await buildZed({ wsl });
  assert.ok(result.wasmBytes > 8);
  const bytes = await readFile(result.wasmPath);
  assert.equal(bytes.length, result.wasmBytes);
  const metadata = JSON.parse(await readFile(path.join(result.directory, 'build.json'), 'utf8'));
  assert.deepEqual(metadata.provenance, { hostPlatform: process.platform,
    compilerPlatform: wsl ? 'linux' : process.platform, wslDistribution: wsl ?? null });
  assert.equal(metadata.wasmSha256, createHash('sha256').update(bytes).digest('hex'));
  const adapter = await readFile(result.adapterPath);
  assert.equal(metadata.adapterBytes, adapter.length);
  assert.equal(metadata.adapterSha256, createHash('sha256').update(adapter).digest('hex'));
  if (wsl) {
    assert.equal(metadata.compilerInvocation.command, 'wsl.exe');
    assert.deepEqual(metadata.compilerInvocation.args.slice(0, 3), ['--distribution', wsl, '--exec']);
    assert.ok(metadata.compilerInvocation.args[3].endsWith('/bin/clang'));
  }
});
