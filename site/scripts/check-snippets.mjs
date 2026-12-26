import { spawnSync } from 'node:child_process';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, relative, sep } from 'node:path';
import { siteRoot, walk } from './files.mjs';

const kgArg = process.argv[2] ?? process.env.KG_BIN ?? 'kg';
const docsRoot = join(siteRoot, 'src/content/docs');
const fenceRe = /```(?:kagari|kgr)\r?\n([\s\S]*?)\r?\n```/gu;

const mdxFiles = (await walk(docsRoot)).filter((p) => /\.mdx?$/u.test(p));
const tempDir = await mkdtemp(join(tmpdir(), 'kagari-doc-snippets-'));

let checked = 0;
let executed = 0;
let skipped = 0;
const failures = [];

try {
  for (const file of mdxFiles) {
    const rel = relative(docsRoot, file).split(sep).join('/');
    const text = await readFile(file, 'utf8');
    let index = 0;
    for (const match of text.matchAll(fenceRe)) {
      const code = match[1];
      const tag = `${rel}#${index++}`;
      const hasMain = /\bfn\s+main\s*\(/u.test(code);
      const hasTopItem = /^(?:pub\s+)?(?:async\s+)?(?:fn|struct|value\s+struct|enum|trait|const|static|mod|use)\b/mu.test(code);
      if (!hasMain && !hasTopItem) {
        skipped += 1;
        continue;
      }
      // Skip tiny signature snippets that reference a trait declared in an earlier block (e.g. `Reader`).
      if (!hasMain && /\b(?:Reader|Source)\b/u.test(code) && !/\btrait\s+(?:Reader|Source)\b/u.test(code)) {
        skipped += 1;
        continue;
      }
      const snippetPath = join(tempDir, `${tag.replaceAll(/[/#]/gu, '_')}.kgr`);
      await writeFile(snippetPath, `${code}\n`, 'utf8');
      const mode = hasMain ? 'run' : 'check';
      const res = spawnSync(kgArg, [mode, snippetPath], { encoding: 'utf8', timeout: 30_000 });
      checked += 1;
      if (hasMain) executed += 1;
      // playground.mdx's example intentionally returns 42 from `fn main() -> i32`.
      const expectedCode = rel.endsWith('playground.mdx') && hasMain ? 42 : 0;
      if (res.error || res.status !== expectedCode) {
        failures.push(`${tag} (${mode}, exit=${res.status ?? res.error?.message}):\n${res.stderr || res.stdout}`);
      }
    }
  }
} finally {
  await rm(tempDir, { recursive: true, force: true });
}

if (failures.length) {
  console.error(`Doc snippet validation failed (${failures.length} failure(s)):\n\n${failures.join('\n---\n')}`);
  process.exitCode = 1;
} else {
  console.log(`Validated ${checked} Kagari doc snippets (${executed} executed with kg run, ${checked - executed} checked with kg check, ${skipped} short fragments skipped).`);
}
