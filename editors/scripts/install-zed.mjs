import { createWriteStream } from 'node:fs';
import { chmod, lstat, mkdir, mkdtemp, readFile, rename, rm, unlink } from 'node:fs/promises';
import path from 'node:path';
import { pipeline } from 'node:stream/promises';
import { pathToFileURL } from 'node:url';
import { crc32 } from 'node:zlib';
import yauzl from 'yauzl';
import { packageLayout, zedDataDirectory } from './package-zed.mjs';

async function unpack({ archive, files, manifest, server }, destination) {
  const expected = new Set(files);
  const zip = await yauzl.openPromise(archive, { strictFileNames: true });
  try {
    for await (const entry of zip.eachEntry()) {
      if (!expected.delete(entry.fileName)) throw new Error(`Unexpected or duplicate entry: ${entry.fileName}`);
      const file = path.join(destination, entry.fileName);
      await mkdir(path.dirname(file), { recursive: true });
      const input = await zip.openReadStreamPromise(entry);
      let crc = 0;
      input.on('data', chunk => { crc = crc32(chunk, crc); });
      await pipeline(input, createWriteStream(file, { flags: 'wx' }));
      if (!entry.uncompressedSize || crc !== entry.crc32) throw new Error(`Invalid ZIP payload: ${entry.fileName}`);
    }
  } finally {
    zip.close();
  }
  if (expected.size) throw new Error(`Missing ZIP entries: ${[...expected].join(', ')}`);
  const installed = await readFile(path.join(destination, 'installed/kagari/extension.toml'));
  if (!manifest.equals(installed)) throw new Error('Manifest differs from this checkout; run npm run package:zed');
  await chmod(path.join(destination, server), 0o755);
}

async function existing(file) {
  try { return await lstat(file); }
  catch (error) { if (error.code !== 'ENOENT') throw error; }
}

export async function installZed(layout, dataDirectory) {
  const extensions = path.join(dataDirectory, 'extensions');
  await mkdir(extensions, { recursive: true });
  const transaction = await mkdtemp(path.join(extensions, 'kagari-update-'));
  const next = path.join(transaction, 'next');
  const previous = path.join(transaction, 'previous');
  const destination = path.join(extensions, 'installed/kagari');
  const server = path.join(extensions, layout.server);
  const undo = [];
  let keepBackup = false;
  try {
    await unpack(layout, next);
    for (const relative of ['installed', 'work', 'work/kagari', 'work/kagari/bin']) {
      const directory = path.join(extensions, relative);
      const old = await existing(directory);
      if (!old) await mkdir(directory);
      else if (!old.isDirectory()) throw new Error(`Expected a real directory: ${directory}`);
    }
    // Publish the server first so indexing a new adapter cannot race a missing binary.
    // Replace only the owned executable, never the rest of the extension's work data.
    for (const relative of [layout.server, 'installed/kagari']) {
      const target = path.join(extensions, relative);
      const staged = path.join(next, relative);
      const backup = path.join(previous, relative);
      const old = await existing(target);
      if (old) {
        if (!old.isSymbolicLink() && !(target === server ? old.isFile() : old.isDirectory())) {
          throw new Error(`Unexpected installation entry: ${target}`);
        }
        // Rename the link itself, including a dangling dev junction, without following it.
        await mkdir(path.dirname(backup), { recursive: true });
        await rename(target, backup);
        undo.push(() => rename(backup, target));
        if (!old.isSymbolicLink()) keepBackup = true;
      }
      await rename(staged, target);
      undo.push(() => rename(target, staged));
    }
  } catch (error) {
    try {
      for (const rollback of undo.reverse()) await rollback();
    } catch (rollbackError) {
      throw new AggregateError([error, rollbackError], `Recover the previous installation from ${transaction}`);
    }
    await rm(transaction, { recursive: true, force: true });
    throw error;
  }
  if (keepBackup) {
    await rm(next, { recursive: true });
    for (const relative of ['installed/kagari', layout.server]) {
      const entry = path.join(previous, relative);
      if ((await existing(entry))?.isSymbolicLink()) await unlink(entry);
    }
  } else {
    await rm(transaction, { recursive: true });
  }
  return { destination, server, backup: keepBackup ? previous : undefined };
}

if (process.argv[1] && pathToFileURL(path.resolve(process.argv[1])).href === import.meta.url) {
  if (process.argv.length !== 2) throw new Error('Usage: npm run install:zed');
  const { destination, server, backup } = await installZed(await packageLayout(), zedDataDirectory());
  if (backup) console.log(`Previous files saved at ${backup}`);
  console.log(`Installed ${destination} and ${server}. Restart Zed to reload the extension.`);
}
