import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { parse as parseToml } from 'smol-toml';
import { cases, region } from '../contracts.mjs';
import { captures, effectiveCapture, languageDirectory, overrideAt, parse, query } from './tokenize.mjs';

const config = parseToml(readFileSync(new URL('config.toml', languageDirectory), 'utf8'));
const manifest = parseToml(readFileSync(new URL('../../zed/extension.toml', import.meta.url), 'utf8'));

test('all shipped queries compile against the shipped grammar', () => {
  for (const file of ['highlights.scm', 'brackets.scm', 'overrides.scm', 'indents.scm']) assert.ok(query(file));
  assert.equal(manifest.grammars.kagari.path, 'editors/tree-sitter-kagari');
  assert.deepEqual({ ...manifest.language_servers['kagari-analyzer'] }, {
    name: 'Kagari Language Server', languages: ['Kagari'],
  });
  assert.equal(manifest.lib.kind, 'Rust');
  assert.deepEqual(config.path_suffixes, ['kgr']);
  assert.equal(config.grammar, 'kagari');
  assert.deepEqual(config.line_comments, ['// ', '/// ', '//! ', '//// ']);
  assert.deepEqual(config.overrides.string.line_comments, []);
  assert.deepEqual(config.block_comment, ['/*', '*/']);
  for (const next of ')]},;') assert.ok(config.autoclose_before.includes(next), next);
  assert.deepEqual(config.brackets.filter(pair => pair.newline).map(pair => pair.start), ['(', '[', '{']);
  assert.deepEqual(config.brackets.map(pair => pair.start), ['(', '[', '{', '"', "'"]);
  for (const pair of config.brackets) assert.deepEqual(pair.not_in, ['string', 'comment']);
});

test('indent ranges begin after code openers and end before their own closers', () => {
  const fixture = readFileSync(new URL('fixtures/lsp/src/indent.kgr', import.meta.url), 'utf8');
  const tree = parse(fixture);
  assert.equal(tree.rootNode.hasError, false);
  const ranges = query('indents.scm').matches(tree.rootNode).map(({ captures }) => {
    const byName = Object.fromEntries(captures.map(({ name, node }) => [name, node]));
    assert.ok(byName.indent.startIndex <= byName.start.startIndex);
    assert.ok(byName.start.endIndex <= byName.end.startIndex);
    assert.ok(byName.end.endIndex <= byName.indent.endIndex);
    return [byName.indent.type, byName.start.text, byName.end.text];
  });
  for (const expected of [
    ['use_group', '{', '}'], ['field_declarations', '{', '}'], ['enum_item', '{', '}'],
    ['enum_variant', '(', ')'], ['parameters', '(', ')'], ['block', '{', '}'],
    ['array_expression', '[', ']'], ['arguments', '(', ')'], ['struct_expression', '{', '}'],
    ['match_expression', '{', '}'], ['index_expression', '[', ']'], ['parenthesized_expression', '(', ')'],
  ]) {
    assert.ok(ranges.some(range => range.every((part, index) => part === expected[index])), expected.join(' '));
  }
});

for (const fixture of cases) {
  test(`theme captures: ${fixture.name}`, () => {
    const found = captures(fixture.text);
    for (const expected of fixture.expected.filter(item => item.capture)) {
      const { start, end } = region(fixture.text, expected);
      for (let at = start; at < end; at++) {
        assert.equal(effectiveCapture(found, at), expected.capture, `${expected.needle}: expected winning @${expected.capture}`);
      }
    }
    assert.ok(found.every(({ name }) => supportedCaptures.has(name)), 'Only Zed-supported theme captures');
  });
}

const supportedCaptures = new Set(['variable', 'variable.parameter', 'type', 'function', 'enum',
  'label', 'constant', 'variant', 'property', 'attribute', 'keyword', 'boolean', 'number',
  'comment', 'comment.doc', 'string', 'string.escape', 'operator', 'punctuation.bracket',
  'punctuation.delimiter', 'punctuation.special']);

test('declaration/type captures and bracket pairs use syntax, not name guesses', () => {
  const text = '#[allow(unused_parameter)] struct Point { pub var x: i32 } impl Point { pub async fn run(self, n: i32) { "x={n}" } }';
  const tree = parse(text);
  assert.equal(tree.rootNode.hasError, false, tree.rootNode.toString());
  const found = captures(text);
  for (const [name, value] of [['attribute', 'allow'], ['type', 'Point'], ['property', 'x'],
    ['function', 'run'], ['variable.parameter', 'n:']]) {
    assert.equal(effectiveCapture(found, text.indexOf(value)), name, `${name}: ${value}`);
  }
  const handles = 'pub host\nstruct Player { pub val host: i32 } native struct host; native fn host();'
    + ' value\nstruct Wrap<T> { val value: T }';
  const handleCaptures = captures(handles);
  for (const [needle, scope] of [['host\nstruct', 'keyword'], ['host:', 'property'], ['host;', 'type'],
    ['host()', 'function'], ['value\nstruct', 'keyword'], ['value:', 'property']]) {
    assert.equal(effectiveCapture(handleCaptures, handles.indexOf(needle)), scope, needle);
  }
  const names = 'fn main() { val isize = 1i64; val usize = 1u64; isize + usize }';
  const nameCaptures = captures(names);
  for (const name of ['isize', 'usize']) {
    assert.equal(effectiveCapture(nameCaptures, names.indexOf(name)), 'variable');
    assert.equal(effectiveCapture(nameCaptures, names.lastIndexOf(name)), 'variable');
  }
  const matches = query('brackets.scm').matches(tree.rootNode);
  assert.ok(matches.length > 4);
  for (const match of matches) {
    const open = match.captures.find(capture => capture.name === 'open');
    const close = match.captures.find(capture => capture.name === 'close');
    assert.ok(open && close);
    assert.ok(open.node.startIndex < close.node.startIndex);
  }
});

test('collection targets, entry delimiters and nested brackets keep their own roles', () => {
  const text = 'fn f() { pkg::Map<K, Vec<V>>::["key": Vec::[item; n],][k] }';
  const tree = parse(text);
  assert.equal(tree.rootNode.hasError, false, tree.rootNode.toString());
  const found = captures(text);
  for (const [needle, scope] of [['pkg', 'variable'], ['Map', 'type'], ['Vec::', 'type'],
    ['key', 'string'], [': Vec', 'punctuation.delimiter'], ['item', 'variable'], ['n]', 'variable']]) {
    assert.equal(effectiveCapture(found, text.indexOf(needle)), scope, needle);
  }
  const ranges = [];
  for (const { captures } of query('indents.scm').matches(tree.rootNode)) {
    const { indent, start, end } = Object.fromEntries(captures.map(({ name, node }) => [name, node]));
    if (indent.type === 'collection_expression') {
      ranges.push([indent.childForFieldName('type').text, text.slice(start.startIndex, end.endIndex)]);
    }
  }
  assert.equal(ranges.length, 2);
  assert.deepEqual(Object.fromEntries(ranges), { 'pkg::Map': '["key": Vec::[item; n],]', Vec: '[item; n]' });
});

test('named variant payloads highlight declarations without field binding keywords', () => {
  const text = 'enum Event<T> where T: Show { Hit { amount: T } }';
  const found = captures(text);
  for (const [needle, scope] of [['Hit', 'variant'], ['amount', 'property'], ['T }', 'type'], ['where', 'keyword']]) {
    assert.equal(effectiveCapture(found, text.indexOf(needle)), scope, needle);
  }
});

test('character quote pairs coexist with identifier interpolation', () => {
  const text = String.raw`fn main() { val smile = '🙂'; val open = '\u{7B_}'; "{smile} {open} tail" }`;
  const tree = parse(text);
  assert.equal(tree.rootNode.hasError, false, tree.rootNode.toString());
  const overrides = query('overrides.scm').captures(tree.rootNode);
  assert.equal(overrideAt(overrides, text.indexOf('🙂')), 'string');
  assert.equal(overrideAt(overrides, text.indexOf('7B_')), 'string');
  assert.equal(overrideAt(overrides, text.indexOf('{smile}') + 1), 'interpolation');
  const pairs = query('brackets.scm').matches(tree.rootNode).filter(match =>
    match.captures.some(capture => capture.node.parent.type === 'char_literal'));
  assert.equal(pairs.length, 2);
  for (const match of pairs) {
    assert.deepEqual(match.captures.map(capture => capture.node.text), ["'", "'"]);
  }
});

test('byte strings and characters keep literal braces inside string pairing overrides', () => {
  const text = String.raw`fn bytes() { b'A'; b'\xFF'; b""; b"{name:?} \xFF"; br##"\xFF {name}"##; }`;
  const tree = parse(text);
  assert.equal(tree.rootNode.hasError, false, tree.rootNode.toString());
  const overrides = query('overrides.scm').captures(tree.rootNode);
  for (const type of ['byte_char_literal', 'byte_string_literal', 'raw_byte_string_literal']) {
    for (const node of tree.rootNode.descendantsOfType(type)) {
      assert.equal(overrideAt(overrides, node.startIndex + 1), 'string', node.text);
      assert.equal(overrideAt(overrides, node.endIndex - 1), 'string', node.text);
      assert.notEqual(overrideAt(overrides, node.endIndex), 'string', node.text);
    }
  }
  assert.equal(tree.rootNode.descendantsOfType('interpolation').length, 0);
  const pairs = query('brackets.scm').matches(tree.rootNode);
  for (const type of ['byte_char_literal', 'byte_string_literal']) {
    assert.equal(pairs.filter(match => match.captures.some(capture => capture.node.parent.type === type)).length, 2);
  }
});

test('module type aliases highlight names, targets and bounds as types', () => {
  const text = readFileSync(new URL('../../../examples/syntax/grammar-witnesses.kgr', import.meta.url), 'utf8');
  const tree = parse(text);
  assert.equal(tree.rootNode.hasError, false, tree.rootNode.toString());
  const found = captures(text);
  for (const alias of tree.rootNode.descendantsOfType('type_alias_item')) {
    assert.equal(effectiveCapture(found, alias.childForFieldName('name').startIndex), 'type');
    for (const type of alias.descendantsOfType('type_identifier')) {
      assert.equal(effectiveCapture(found, type.startIndex), 'type', type.text);
    }
    for (const token of alias.children.filter(node => ['type', 'where', '='].includes(node.type))) {
      assert.equal(effectiveCapture(found, token.startIndex), token.type === '=' ? 'operator' : 'keyword');
    }
  }
});

test('persistent statics keep variable names and runtime initializer captures distinct from const', () => {
  const text = readFileSync(new URL('../../../examples/syntax/grammar-witnesses.kgr', import.meta.url), 'utf8');
  const tree = parse(text);
  assert.equal(tree.rootNode.hasError, false, tree.rootNode.toString());
  const found = captures(text);
  for (const declaration of tree.rootNode.descendantsOfType('static_item')) {
    const keyword = declaration.children.find(node => node.type === 'static');
    assert.equal(effectiveCapture(found, keyword.startIndex), 'keyword');
    assert.equal(effectiveCapture(found, declaration.childForFieldName('name').startIndex), 'variable');
  }
  for (const [needle, capture] of [['pub(crate)', 'keyword'], ['crate)', 'keyword'],
    ['super)', 'keyword'], ['BASELINE:', 'constant'], ['i64', 'type'],
    ['value +', 'variable'], ['cached:', 'variable'], ['[1, 2]', 'punctuation.bracket']]) {
    assert.equal(effectiveCapture(found, text.indexOf(needle)), capture, needle);
  }
});

test('string/comment override ranges do not disable pairing inside interpolation code', () => {
  const text = 'fn main() { val s = "outer {value} tail"; /* comment */ }';
  const overrides = query('overrides.scm').captures(parse(text).rootNode);
  const inScope = (needle, scope) => overrideAt(overrides, text.indexOf(needle)) === scope;
  assert.ok(inScope('outer', 'string'));
  assert.ok(inScope('tail', 'string'));
  assert.ok(inScope('comment', 'comment'));
  assert.equal(inScope('value', 'string'), false);
  assert.equal(overrideAt(overrides, text.indexOf('value')), 'interpolation');
});

test('empty strings, one-character text and hole boundaries follow actual Zed cursor rules', () => {
  for (const source of ['""', '"x"', '"{x}"', '"a{x}b"', 'r"{x}"', 'r##""##']) {
    const text = `fn main() { ${source} }`;
    const tree = parse(text);
    const found = query('overrides.scm').captures(tree.rootNode);
    const strings = tree.rootNode.descendantsOfType(['string_literal', 'interpolated_string', 'raw_string_literal']);
    for (const node of strings) {
      assert.equal(overrideAt(found, node.startIndex + 1), 'string', source);
      if (node.type === 'raw_string_literal') {
        assert.equal(overrideAt(found, node.startIndex + node.text.indexOf('"') + 1), 'string', source);
      }
      assert.equal(overrideAt(found, node.endIndex - 1), 'string', source);
      assert.notEqual(overrideAt(found, node.endIndex), 'string', 'Do not extend the closed string scope outside its quote');
    }
    for (const hole of tree.rootNode.descendantsOfType('interpolation')) {
      const at = hole.startIndex + 1;
      // The opening brace stays in the enclosing string until the cursor enters the hole.
      assert.equal(overrideAt(found, at), 'interpolation', source);
    }
  }
});

test('update bases retain ordinary captures before identifier interpolation', () => {
  for (const eol of ['\n', '\r\n']) {
    for (const operand of ['base', 'Default::default()', '', 'base,', '=base']) {
      const text = `fn main() { val point = Point { x: 1, ..${operand} }; val s = "before {point} tail";${eol}val after = 42; }`;
      const tree = parse(text);
      assert.equal(tree.rootNode.hasError, ['', 'base,', '=base'].includes(operand), tree.rootNode.toString());
      const found = captures(text);
      const overrides = query('overrides.scm').captures(tree.rootNode);
      for (const [needle, name] of [['x:', 'property'], ['..', 'operator'], ['tail', 'string'],
        ['after', 'variable'], ['42', 'number']]) {
        assert.equal(effectiveCapture(found, text.indexOf(needle)), name, `${operand}: ${needle}`);
      }
      if (operand === 'base' || operand === 'Default::default()') {
        const start = text.indexOf(operand);
        assert.equal(effectiveCapture(found, start), 'variable', 'An update operand is not a field name or resolved type');
        assert.equal(overrideAt(overrides, start), undefined);
      }
      const brackets = query('brackets.scm').matches(tree.rootNode);
      const struct = tree.rootNode.descendantsOfType('struct_expression')[0];
      assert.ok(brackets.some(({ captures }) => captures.some(({ name, node }) => name === 'close'
        && node.endIndex === struct.endIndex)), 'The struct closer remains outside the subsequent string');
    }
  }
});

test('attribute paths and interpolation delimiters win over generic names and punctuation', () => {
  const text = '#[tool::meta] fn main() { "{x:?} {id:04X}" }';
  const found = captures(text);
  for (const name of ['tool', 'meta']) assert.equal(effectiveCapture(found, text.indexOf(name)), 'attribute');
  for (const needle of ['{x', ':?', '?}', ':04', '4X', '}"']) {
    assert.equal(effectiveCapture(found, text.indexOf(needle)), 'punctuation.special', needle);
  }
});
