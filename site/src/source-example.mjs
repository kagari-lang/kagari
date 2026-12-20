import { lstat, readFile, realpath } from 'node:fs/promises';
import { extname, isAbsolute, relative, resolve, sep } from 'node:path';
import { fileURLToPath } from 'node:url';

// Vite substitutes the config-derived root before moving this module into prerender chunks.
// Plain Node scripts resolve the same checkout directly from this source module.
export const repositoryRoot = import.meta.env?.KAGARI_REPOSITORY_ROOT ?? fileURLToPath(new URL('../../', import.meta.url));
export const exampleRoots = ['examples', 'crates/kagari/examples'];

function contained(root, path) {
  const remainder = relative(root, path);
  return remainder !== '' && !remainder.startsWith(`..${sep}`) && remainder !== '..' && !isAbsolute(remainder);
}

/** Read only regular .kgr/.rs examples, rejecting traversal and every symlink component. */
export async function readExample(path, root = repositoryRoot) {
  return readSource(path, root, exampleRoots, ['.rs', '.kgr']);
}

async function readSource(path, root, roots, extensions) {
  if (typeof path !== 'string' || !/^[\w-]+(?:\/[\w.-]+)+$/u.test(path) ||
      path.split('/').some((part) => part === '.' || part === '..') ||
      !roots.some((allowed) => path.startsWith(`${allowed}/`)) ||
      !extensions.includes(extname(path))) {
    throw new Error(`Disallowed source example path: ${path}`);
  }
  const canonicalRoot = await realpath(root);
  let cursor = canonicalRoot;
  const segments = path.split('/');
  for (const [index, segment] of segments.entries()) {
    cursor = resolve(cursor, segment);
    const stat = await lstat(cursor);
    if (stat.isSymbolicLink() || (index < segments.length - 1 ? !stat.isDirectory() : !stat.isFile())) {
      throw new Error(`Source examples cannot traverse symlinks or non-files: ${path}`);
    }
  }
  const canonicalFile = await realpath(cursor);
  const allowed = roots.find((prefix) => path.startsWith(`${prefix}/`));
  if (!contained(resolve(canonicalRoot, allowed), canonicalFile)) {
    throw new Error(`Source example escaped its allowed root: ${path}`);
  }
  return {
    path,
    code: (await readFile(canonicalFile, 'utf8')).replace(/\r\n/gu, '\n').trimEnd(),
    language: extname(path) === '.rs' ? 'rust' : 'kagari',
  };
}

/** Select unambiguous documented declarations in the guide's curated modules.
 * Only single-line signatures with a standalone example are eligible.
 * @param {string} path
 * @param {string[]} names
 * @returns {Promise<Array<{ signature: string, notes: string, body: string, line: number }>>}
 */
export async function libraryExamples(path, names) {
  const { code } = await readSource(path, repositoryRoot, ['library/core', 'library/std'], ['.kgr']);
  const lines = code.split('\n');
  const entries = new Map();
  for (const [index, line] of lines.entries()) {
    const name = line.trim().match(/^(?:pub )?(?:native )?fn (\w+)/u)?.[1];
    if (!name || !names.includes(name) || !lines[index - 1]?.trimStart().startsWith('///')) continue;
    if (entries.has(name)) throw new Error(`Ambiguous declaration: ${path} ${name}`);
    let start = index;
    while (start && lines[start - 1].trimStart().startsWith('///')) start--;
    const comment = lines.slice(start, index).map((text) => text.replace(/^\s*\/\/\/ ?/u, '')).join('\n');
    const signature = line.trim().replace(/(?: \{|;)$/u, '');
    const [notes, example] = comment.split('\n# Examples\n');
    const body = example?.trim().match(/^```kgr\n([\s\S]+)\n```$/u)?.[1];
    if (signature === line.trim() || !notes || !body) {
      throw new Error(`Expected a complete signature and example: ${path} ${name}`);
    }
    entries.set(name, { signature, notes, body, line: index + 1 });
  }
  return names.map((name) => {
    if (!entries.has(name)) throw new Error(`Missing declaration: ${path} ${name}`);
    return entries.get(name);
  });
}
