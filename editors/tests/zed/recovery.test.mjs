import assert from 'node:assert/strict';
import test from 'node:test';
import { effectiveCapture, overrideAt, parse, query } from './tokenize.mjs';

const highlights = query('highlights.scm');
const brackets = query('brackets.scm');
const indents = query('indents.scm');
const overrides = query('overrides.scm');

// All edits are on the first line. Check each tree against the source oracle:
// fresh and incremental recovery can agree on the same wrong captures.
function deleteAndRestore(source, startIndex, removed, check) {
  const end = startIndex + removed.length;
  assert.equal(source.slice(startIndex, end), removed);
  const edited = source.slice(0, startIndex) + source.slice(end);
  let tree = parse(source);
  check(tree.rootNode, source, false);
  for (const [text, oldEndIndex, newEndIndex] of [[edited, end, startIndex], [source, startIndex, end]]) {
    tree.edit({ startIndex, oldEndIndex, newEndIndex,
      startPosition: { row: 0, column: startIndex }, oldEndPosition: { row: 0, column: oldEndIndex },
      newEndPosition: { row: 0, column: newEndIndex } });
    tree = parse(text, tree);
    check(tree.rootNode, text, text === edited);
    check(parse(text).rootNode, text, text === edited);
  }
}

function checkFunctions(root, text, first) {
  assert.deepEqual(root.namedChildren.map(item => [item.type, item.childForFieldName('name')?.text]),
    [['function_item', first], ['function_item', 'next']], root.toString());
  assert.equal(root.lastNamedChild.hasError, false);
  const found = highlights.captures(root);
  for (const name of [first, 'next']) {
    assert.equal(effectiveCapture(found, text.indexOf(`fn ${name}`) + 3), 'function', name);
  }
  const pairs = brackets.matches(root);
  const ranges = indents.matches(root);
  function pair(start, end, indent) {
    assert.ok(pairs.some(({ captures }) => captures.some(c => c.name === 'open' && c.node.startIndex === start)
      && captures.some(c => c.name === 'close' && c.node.endIndex === end + 1)), `pair at ${start}..${end}`);
    if (indent) {
      assert.ok(ranges.some(({ captures }) => captures.some(c => c.name === 'indent' && c.node.type === indent)
        && captures.some(c => c.name === 'start' && c.node.startIndex === start)
        && captures.some(c => c.name === 'end' && c.node.endIndex === end + 1)), `${indent} at ${start}..${end}`);
    }
  }
  pair(text.indexOf('('), text.indexOf(') {'), 'parameters');
  pair(text.indexOf('{'), text.indexOf('}\nfn next'), 'block');
  pair(text.lastIndexOf('('), text.lastIndexOf(')'), 'parameters');
  pair(text.lastIndexOf('{'), text.lastIndexOf('}'), 'block');
  return { found, pair };
}

test('omitting a callback return keeps the surrounding function, call and next declaration', () => {
  const source = 'fn consume(f: fn(i32) -> ()) { f(42); }\nfn next() {}';
  deleteAndRestore(source, source.indexOf(' ->'), ' -> ()', (root, text, omitted) => {
    assert.equal(root.hasError, false, root.toString());
    const { found, pair } = checkFunctions(root, text, 'consume');
    const callback = root.descendantsOfType('parameter')[0].childForFieldName('type');
    assert.equal(callback.type, 'function_type');
    assert.equal(callback.text, omitted ? 'fn(i32)' : 'fn(i32) -> ()');
    assert.equal(effectiveCapture(found, text.indexOf('f:')), 'variable.parameter');
    assert.equal(effectiveCapture(found, text.indexOf('i32')), 'type');
    assert.equal(effectiveCapture(found, text.indexOf('42')), 'number');
    pair(text.indexOf('(i32)'), text.indexOf(')'));
    pair(text.indexOf('(42)'), text.indexOf(');'), 'arguments');
  });
});

for (const [label, literal, target, tail] of [
  ['plain text', '"hello {x} world!"', '{x}', 'world'],
  ['URL', '"{scheme}://host"', '{scheme}', '://host'],
  ['URL with escapes', String.raw`"\u{41} {{ok}} {x}://host/}}\"world\"!"`, '{x}', 'world'],
  ['format and colon before a comment', String.raw`"{id:/>4} {x}: /* \"world\""`, '{x}', ': /*'],
]) {
  test(`a missing interpolation closer stays inside the surviving quotes: ${label}`, () => {
    const source = `fn f(${target === '{x}' ? 'x: i32' : ''}) { val s = ${literal}; val n = 1; }\nfn next() {}`;
    const open = source.indexOf(target);
    const close = open + target.length - 1;
    deleteAndRestore(source, close, '}', (root, text, damaged) => {
      const { found, pair } = checkFunctions(root, text, 'f');
      assert.deepEqual(found.filter(c => c.name.startsWith('comment')).map(c => c.node.text), []);
      const [binding, neighbor] = root.firstNamedChild.childForFieldName('body').namedChildren;
      const value = binding.childForFieldName('value');
      assert.equal(value.text, damaged ? literal.replace(target, target.slice(0, -1)) : literal);
      assert.equal(root.hasError, damaged, root.toString());
      const hole = value.descendantsOfType('interpolation').find(node => node.startIndex === open);
      assert.equal(hole.hasError, damaged, hole.toString());
      assert.equal(neighbor.type, 'binding_statement');
      assert.equal(neighbor.text, 'val n = 1;');
      assert.equal(neighbor.hasError, false);
      const end = text.indexOf('";');
      pair(text.indexOf('"'), end);
      if (!damaged) pair(open, close);
      assert.equal(effectiveCapture(found, open), 'punctuation.special');
      if (literal.includes(':/>4')) {
        assert.equal(effectiveCapture(found, text.indexOf(':/>4')), 'punctuation.special');
      }
      const start = text.indexOf(tail, open);
      assert.ok(start > open);
      for (let at = start; at < start + tail.length; at++) {
        assert.equal(effectiveCapture(found, at), 'string', tail);
      }
      for (const [needle, scope] of [['";', 'string'],
        ['; val n', 'punctuation.delimiter'], ['val n', 'keyword'], ['n =', 'variable'], ['1;', 'number']]) {
        assert.equal(effectiveCapture(found, text.indexOf(needle)), scope, needle);
      }
      for (const escape of text.matchAll(/\\(?:"|u\{41\})/g)) {
        assert.equal(effectiveCapture(found, escape.index), 'string.escape', escape[0]);
      }
      const scopes = overrides.captures(root);
      assert.equal(overrideAt(scopes, open + 1), 'interpolation');
      assert.equal(overrideAt(scopes, end + 1), undefined);
      assert.equal(overrideAt(scopes, text.indexOf('val n')), undefined);
    });
  });
}

for (const [kind, literal, delimiter, unfinished] of [
  ['cooked', '"hello {x}"', '"', 'unterminated_string_end'],
  ['raw', String.raw`r#"hello {x} \n"#`, '#', 'unterminated_raw_string'],
]) {
  test(`${kind} text without its closing delimiter still extends to EOF`, () => {
    const source = `const TEXT = ${literal};\nconst AFTER = 1;`;
    deleteAndRestore(source, source.indexOf(';') - 1, delimiter, (root, text, open) => {
      const found = highlights.captures(root);
      assert.equal(root.descendantsOfType(unfinished).length, open ? 1 : 0, root.toString());
      assert.equal(effectiveCapture(found, text.indexOf('AFTER')), open ? 'string' : 'constant');
      assert.equal(effectiveCapture(found, text.indexOf('{x}')), kind === 'raw' ? 'string' : 'punctuation.special');
      if (!open) assert.equal(root.hasError, false, root.toString());
    });
  });
}
