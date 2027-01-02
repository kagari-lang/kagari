'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');
const Parser = require('tree-sitter');
const Kagari = require('..');

function parse(source, oldTree) {
  const parser = new Parser();
  parser.setLanguage(Kagari);
  return parser.parse(source, oldTree);
}
function nodes(root, type) {
  const found = [];
  function visit(node) {
    if (node.type === type) found.push(node);
    for (const child of node.children) visit(child);
  }
  visit(root);
  return found;
}
function valid(source) {
  const tree = parse(source);
  assert.equal(tree.rootNode.hasError, false, tree.rootNode.toString());
  for (const type of ['unterminated_string_end', 'unterminated_raw_string', 'unterminated_raw_byte_string', 'unterminated_block_comment']) {
    assert.equal(nodes(tree.rootNode, type).length, 0, tree.rootNode.toString());
  }
  return tree;
}

test('native binding supports default ESM imports, parsing and queries', async () => {
  const { default: ImportedParser } = await import('tree-sitter');
  const { default: ImportedKagari } = await import('tree-sitter-kagari');
  const parser = new ImportedParser();
  parser.setLanguage(ImportedKagari);
  const tree = parser.parse('fn main() { 42 }');
  const query = new ImportedParser.Query(ImportedKagari, '(function_item name: (identifier) @function)');
  assert.deepEqual(query.captures(tree.rootNode).map(c => c.node.text), ['main']);
  assert.ok(Kagari.nodeTypeInfo.some(node => node.type === 'interpolation'));
});

// Shared source fixtures, not copies. The complete inventory is deliberately CI-only.
const selected = ['literals-and-comments', 'char-literals', 'byte-literals', 'string-interpolation', 'type-inference',
  'generic-associated-types', 'bitwise', 'attributes', 'async', 'collection-access'];
const representative = ['pattern-alternatives', 'callables',
  'where-bounds', 'inline-modules', 'data-model', 'control-flow', 'associated-constants', 'ranges'];
for (const name of [...selected, ...representative]) {
  test(`shared syntax fixture: ${name}`, () => {
    const file = path.join(__dirname, '../../../examples/syntax', `${name}.kgr`);
    const tree = valid(fs.readFileSync(file, 'utf8'));
    if (name === 'attributes') {
      const variants = nodes(tree.rootNode, 'enum_variant');
      assert.deepEqual(variants.map(v => v.childForFieldName('name').text), ['Empty', 'Value', 'Failed']);
      assert.deepEqual(variants.map(v => nodes(v, 'attribute').map(a => a.childForFieldName('name').text)),
        [['codec::rename'], ['codec::rename'], ['codec::rename', 'editor::hidden']]);
    }
    if (name === 'callables') {
      const locals = nodes(tree.rootNode, 'function_item').filter(n => n.parent.type === 'block');
      assert.deepEqual(locals.map(n => n.childForFieldName('name').text),
        ['identity', 'make_increment', 'increment']);
    }
  });
}

for (const [name, literal] of [
  ['empty', "''"], ['two-ascii-scalars', "'ab'"], ['combining-second-scalar', "'e\u0301'"],
  ['physical-tab', "'\t'"], ['physical-lf', "'\n'"], ['physical-cr', "'\r'"],
  ['trailing-space', "'a '"], ['leading-comment', "'/*x*/a'"], ['trailing-comment', "'a/*x*/'"],
  ['non-ascii-hex-escape', String.raw`'\x80'`], ['leading-unicode-underscore', String.raw`'\u{_41}'`],
  ['seven-unicode-digits', String.raw`'\u{0000000}'`],
]) {
  test(`native character rejection: ${name}`, () => {
    const source = `fn broken() { val c = ${literal}; }\nfn after() { 42 }`;
    const tree = parse(source);
    assert.ok(tree.rootNode.hasError, literal);
    assert.ok(nodes(tree.rootNode, 'function_item').some(node => node.childForFieldName('name')?.text === 'after'),
      tree.rootNode.toString());
  });
}

test('escaped character scalar-domain checks belong to kagari-source, not the editing grammar', () => {
  valid(String.raw`fn chars() { '\u{D800}'; '\u{110000}'; }`);
});

test('byte literals preserve multiline boundaries without interpolation or Unicode escapes', () => {
  for (const eol of ['\n', '\r\n']) {
    const source = 'fn bytes() { b\'A\'; b\'\\xFF\'; b"{name:?} \\x00\\xFF\\' + eol
      + '  continued"; b"first' + eol + 'last"; val after = 42; }';
    const tree = valid(source);
    assert.equal(nodes(tree.rootNode, 'byte_char_literal').length, 2);
    assert.equal(nodes(tree.rootNode, 'byte_string_literal').length, 2);
    assert.equal(nodes(tree.rootNode, 'interpolation').length, 0);
    for (const hashes of [0, 1, 2, 255]) {
      const h = '#'.repeat(hashes);
      const raw = 'br' + h + '"{name} \\xFF' + eol + '"' + h;
      const parsed = valid(`fn bytes() { ${raw}; val after = 42; }`);
      assert.equal(nodes(parsed.rootNode, 'raw_byte_string_literal')[0].text, raw);
    }
    const unfinished = parse('const BYTES = br##"first' + eol + 'fn hidden() {}');
    assert.equal(nodes(unfinished.rootNode, 'unterminated_raw_byte_string').length, 1);
    assert.equal(nodes(unfinished.rootNode, 'function_item').length, 0);
  }
  for (const literal of ["b''", "b'ab'", "b'é'", "b'\t'", "b'/*x*/a'", "b'a/*x*/'",
    'b"é"', 'br"é"', String.raw`b'\u{41}'`, String.raw`b"\u{41}"`, String.raw`b"\xFG"`,
    'b"a\rb"', 'br"a\rb"', 'br' + '#'.repeat(256) + '"x"' + '#'.repeat(256)]) {
    assert.ok(parse(`fn bytes() { ${literal}; }`).rootNode.hasError, literal);
  }
});

test('byte strings are expression arrays, not scalar patterns or attribute values', () => {
  valid(`#[tag(b'A', value = [b'B'])]
    fn bytes() { match value { b'A' => 1, b'B' | b'C' => 2, _ => 0 } }`);
  for (const literal of ['b"A"', 'br"AB"']) {
    valid(`fn bytes() { val value = ${literal}; consume(${literal}); }`);
    for (const source of [
      `fn bytes() { match value { ${literal} => 1, _ => 0 } }`,
      `fn bytes() { val (${literal}, other) = value; }`,
      `#[tag = ${literal}] fn bytes() {}`,
      `#[tag(value = ${literal})] fn bytes() {}`,
      `#[tag([${literal}])] fn bytes() {}`,
    ]) assert.ok(parse(source).rootNode.hasError, source);
  }
});

test('async blocks are distinct cold expressions with ordinary postfix and recovery', () => {
  const tree = valid('async fn run() { val make = async || 1; async /* body */ { make().await }.await? }');
  const blocks = nodes(tree.rootNode, 'async_block_expression');
  assert.equal(blocks.length, 1);
  assert.equal(blocks[0].childForFieldName('body').type, 'block');
  assert.equal(blocks[0].parent.type, 'await_expression');
  assert.equal(nodes(tree.rootNode, 'closure_expression').length, 1);
  valid('fn make() { async { async { 42 } } }');
  const broken = parse('fn make() { val pending = async; val after = 42; after }');
  assert.ok(broken.rootNode.hasError);
  assert.ok(nodes(broken.rootNode, 'binding_statement').some(n => n.childForFieldName('pattern')?.text === 'after'));
});

test('script and external structs share field syntax without reserving contextual modifiers', () => {
  const file = path.join(__dirname, '../../tests/fixtures/mixed-declarations.kgr');
  const tree = valid(fs.readFileSync(file, 'utf8'));
  const structs = nodes(tree.rootNode, 'external_struct_item');
  assert.deepEqual(structs.map(node => [node.childForFieldName('name').text,
    node.children.find(child => child.type === 'native' || child.type === 'host')?.type]),
    [['List', 'native'], ['Counter', 'native'], ['Handle', 'host'], ['host', 'native'], ['Player', 'host']]);
  assert.equal(structs[0].childForFieldName('body'), null);
  assert.equal(nodes(structs[1], 'field_declaration').length, 2);
  assert.equal(structs[2].childForFieldName('body'), null);
  const [field] = nodes(structs[4], 'field_declaration');
  assert.equal(field.childForFieldName('name').text, 'host');
  assert.equal(field.childForFieldName('type').text, 'host');
  const script = nodes(tree.rootNode, 'struct_item');
  assert.deepEqual(script.map(node => [node.childForFieldName('name').text,
    node.children.some(child => child.type === 'value')]), [['Script', false], ['Wrap', true]]);
  assert.equal(nodes(script[1], 'field_declaration')[0].childForFieldName('name').type, 'identifier');
  assert.equal(nodes(tree.rootNode, 'associated_type_binding')[0].text, 'Item = i32');
  const functions = nodes(tree.rootNode, 'function_item');
  assert.deepEqual(functions.map(node => [node.childForFieldName('name').text, !!node.childForFieldName('body')]),
    [['identity', true], ['collect', false]]);
  const methods = nodes(tree.rootNode, 'method_item');
  assert.deepEqual(methods.map(node => [node.childForFieldName('name').text, !!node.childForFieldName('body')]),
    [['read', false], ['answer', true], ['new', false], ['inspect', false], ['read', false]]);
  for (const source of ['fn missing();', 'native fn body() {}', 'native struct Alias = i32;',
    'host fn misplaced();', 'native value struct Mixed {}', 'value host struct Mixed {}',
    'impl T { native fn body(self) {} }']) assert.ok(parse(source).rootNode.hasError, source);
});

test('module type aliases retain targets and bounds separately from associated types', () => {
  const file = path.join(__dirname, '../../../examples/syntax/grammar-witnesses.kgr');
  const tree = valid(fs.readFileSync(file, 'utf8'));
  const aliases = nodes(tree.rootNode, 'type_alias_item');
  assert.deepEqual(aliases.map(node => [node.childForFieldName('name').text,
    node.childForFieldName('type').text, node.parent.type]), [
    ['Count', 'i64', 'source_file'], ['Pair', '(T, T)', 'source_file'],
    ['Items', '[T]', 'source_file'], ['Callback', 'fn(T) -> T', 'source_file'],
    ['Output', '<T as Iterator>::Item', 'source_file'], ['Local', 'Pair<T>', 'module_body'],
  ]);
  assert.equal(nodes(aliases[2], 'where_clause')[0].text, 'where T: Copy');
  assert.equal(nodes(aliases[4], 'where_clause')[0].text, 'where T: Iterator');
  assert.equal(nodes(aliases[1], 'attribute').length, 1);
  assert.deepEqual(aliases.flatMap(node => nodes(node, 'visibility').map(n => n.text)),
    ['pub', 'pub(crate)', 'pub(super)']);
  const associated = valid('trait Source { type Item; } impl Source for Value { type Item = i32; }');
  assert.equal(nodes(associated.rootNode, 'associated_type').length, 2);
  assert.equal(nodes(associated.rootNode, 'type_alias_item').length, 0);
  for (const source of ['type Missing;', 'type Missing = ;', 'type Missing = i32',
    'fn local() { type Local = i32; }', 'type Both<T> where T: Read = T where T: Write;']) {
    assert.ok(parse(source).rootNode.hasError, source);
  }
  const broken = parse('type Broken = ; fn after() {}');
  assert.ok(nodes(broken.rootNode, 'function_item').some(node => node.childForFieldName('name')?.text === 'after'));
});

test('where clauses belong to ordinary headers, after trait parents', () => {
  const tree = valid('struct Box<T> where T: Show { val item: T }\n'
    + 'enum Choice<T> where Box<T>: Show, { Some { value: T, }, Empty {} }\n'
    + 'trait Reader<T>: Base where Box<T>: Show { fn read(self); }');
  for (const item of tree.rootNode.namedChildren) {
    assert.equal(item.namedChildren.find(child => child.type === 'where_clause')?.firstNamedChild.type, 'where_predicate');
  }
});

test('visible inherent constants are definitions, not trait requirements', () => {
  const tree = valid('impl Limits { pub(crate) const MAX: i32 = Self::BASE; }');
  const [member] = nodes(tree.rootNode, 'associated_const');
  assert.equal(member.parent.type, 'impl_item');
  assert.equal(member.firstNamedChild.text, 'pub(crate)');
  assert.equal(member.childForFieldName('value').text, 'Self::BASE');
  for (const source of ['impl Limits { const MAX: i32; }', 'trait Limit { pub const MAX: i32; }',
    'impl Limit for T { pub const MAX: i32 = 1; }']) assert.ok(parse(source).rootNode.hasError, source);
});

test('persistent statics have named typed initializers only at module scope', () => {
  const file = path.join(__dirname, '../../../examples/syntax/grammar-witnesses.kgr');
  const tree = valid(fs.readFileSync(file, 'utf8'));
  const declarations = nodes(tree.rootNode, 'static_item');
  assert.deepEqual(declarations.map(node => [node.childForFieldName('name').text,
    node.childForFieldName('type').text, node.childForFieldName('value').text, node.parent.type]), [
    ['requests', 'i64', 'BASELINE', 'source_file'],
    ['callback', 'fn(i32) -> i32', '|value: i32| value + 1', 'source_file'],
    ['cached', '[i64]', '[1, 2]', 'module_body'],
  ]);
  assert.deepEqual(declarations.map(node => node.namedChildren.find(child => child.type === 'visibility').text),
    ['pub(crate)', 'pub', 'pub(super)']);
  assert.ok(declarations[2].namedChildren.some(node => node.type === 'attribute'));

  const initialized = valid('static val cache: Map<String, Vec<i64>> = { val initial = make(); initial };');
  assert.equal(nodes(initialized.rootNode, 'static_item')[0].childForFieldName('value').type, 'block');
});

for (const [name, source] of [
  ['missing-binding-kind', 'static count: i64 = 0;'],
  ['missing-type', 'static val count = 0;'],
  ['missing-initializer', 'static var count: i64;'],
  ['missing-type-operand', 'static val count: = 0;'],
  ['missing-initializer-operand', 'static var count: i64 = ;'],
  ['destructuring-name', 'static val (left, right): (i64, i64) = (1, 2);'],
  ['generic-static', 'static val count<T>: T = make();'],
  ['missing-semicolon', 'static var count: i64 = 0'],
]) {
  test(`native static rejection: ${name}`, () => {
    assert.ok(parse(source).rootNode.hasError, source);
  });
}

test('local and associated statics are not valid module items', () => {
  for (const binding of ['val', 'var']) {
    const declaration = `static ${binding} count: i64 = 0;`;
    for (const source of [
      `fn run() { ${declaration} }`, `fn run() { val callback = || { ${declaration} }; }`,
      `trait Counter { ${declaration} }`, `impl Counter { ${declaration} }`,
      `impl Trait for Counter { ${declaration} }`, `impl<T> Counter<T> { ${declaration} }`,
      `struct Counter { ${declaration} }`, `enum Counter { ${declaration} }`,
    ]) assert.ok(parse(source).rootNode.hasError, source);
  }
  assert.ok(parse('fn static() {}').rootNode.hasError, 'static is reserved, not a function name');
  valid('fn static_value() { val static_count = 1; static_count }');
});

test('ordinary declarations retain complete patterns from the shared binding example', () => {
  const file = path.join(__dirname, '../../../examples/syntax/binding-patterns.kgr');
  const tree = valid(fs.readFileSync(file, 'utf8'));
  const declarations = nodes(tree.rootNode, 'binding_statement');
  assert.ok(declarations.every(node => node.childForFieldName('pattern')));
  const annotated = declarations.find(node => node.childForFieldName('pattern').text === '(reader, wide)');
  assert.equal(annotated.childForFieldName('pattern').type, 'tuple_pattern');
  assert.equal(annotated.namedChildren.find(node => node.type === 'type_annotation').text, ': (Read, i64)');
  assert.ok(declarations.some(node => node.childForFieldName('pattern').type === 'wildcard_pattern'));
  assert.ok(declarations.some(node => node.childForFieldName('pattern').type === 'parenthesized_pattern'));
  const struct = nodes(tree.rootNode, 'struct_pattern').find(node => node.text.startsWith('Pair'));
  assert.equal(struct.childForFieldName('type').text, 'Pair');
  assert.equal(nodes(struct, 'field_pattern')[0].childForFieldName('pattern').text, 'alias');
  assert.equal(nodes(struct, 'rest_pattern')[0].text, '..');
});

test('binding else owns its block, not the initializer’s else or the following statement', () => {
  const tree = valid('fn run() { var Step::More(x) = if ready { first } else { next } else { return; }; val y = x; }');
  const [binding, next] = nodes(tree.rootNode, 'binding_statement');
  assert.equal(binding.childForFieldName('value').childForFieldName('alternative').text, '{ next }');
  assert.equal(binding.childForFieldName('alternative').text, '{ return; }');
  assert.equal(next.childForFieldName('pattern').text, 'y');
  for (const stmt of ['val x else { return; };', 'val x = v else return;', 'val x = v else { return; }']) {
    assert.ok(parse(`fn run() { ${stmt} }`).rootNode.hasError, stmt);
  }
});

test('braced construction and destructuring keep the applied path with its member', () => {
  const tree = valid('fn run() { val Event::<T>::Hit { amount: n, .. } = Event<T>::Hit { amount } else { return; }; }');
  const [binding] = nodes(tree.rootNode, 'binding_statement');
  const pattern = binding.childForFieldName('pattern');
  const value = binding.childForFieldName('value');
  for (const record of [pattern, value]) {
    assert.equal(record.childForFieldName('type').childForFieldName('name').text, 'Hit');
  }
  assert.equal(nodes(pattern, 'field_pattern')[0].childForFieldName('pattern').text, 'n');
  assert.equal(nodes(value, 'field_initializer')[0].childForFieldName('name').text, 'amount');
});

test('struct rest is final and shared by declarations, matches, loops and conditions', () => {
  valid(`fn main() {
    val Point { x, child: Point { y: renamed, .., }, .. } = value;
    var ((left, _) | (_, left), unit): ((i32, i32), ()) = input;
    val () = unit; val (single,) = input; val (grouped) = value;
    if val Point { .. } = value {}
    while val Point { x, .., } = next() {}
    for Point { x, .. } in points {}
    match value { Point { child: Point { .. }, .. } => x, _ => 0 }
  }`);
  for (const pattern of ['Point { .., x }', 'Point { .., .. }', 'Point { x, ..= }',
    '[first, ..]', 'left | right']) {
    assert.ok(parse(`fn main() { val ${pattern} = value; }`).rootNode.hasError, pattern);
  }
});

test('positional rest is unique per list and signed numbers remain pattern bounds', () => {
  const tree = valid('fn run() { match v { V((..), -4..=-1, .., (head, .., -0.5)) => 1, _ => 0 } }');
  const arm = nodes(tree.rootNode, 'match_arm')[0];
  assert.deepEqual(nodes(arm, 'rest_pattern').map(n => n.parent.type), ['tuple_pattern', 'tuple_struct_pattern', 'tuple_pattern']);
  assert.deepEqual(nodes(arm, 'negative_literal_pattern').map(n => [n.text, n.parent.type]), [
    ['-4', 'range_pattern'], ['-1', 'range_pattern'], ['-0.5', 'tuple_pattern'],
  ]);
  for (const pattern of ['V(.., x, ..)', '(.., ..)', '..', '-name', '-true']) {
    assert.ok(parse(`fn run() { match v { ${pattern} => 1 } }`).rootNode.hasError, pattern);
  }
  assert.ok(parse('enum Event { Hit { val amount: i32 } }').rootNode.hasError);
});

for (const [name, operand, type] of [
  ['path', 'base', 'path'], ['call', 'Default::default()', 'call_expression'],
  ['index-after-try', 'make()?.items[0]', 'index_expression'], ['await', 'source.await', 'await_expression'],
  ['block', '{ val next = make(); next }', 'block'],
  ['if', 'if ready { first } else { second }', 'if_expression'],
  ['match', 'match tag { _ => base }', 'match_expression'], ['loop', 'loop { break base; }', 'loop_expression'],
  ['nested-update', 'Point { ..base }', 'struct_expression'], ['closure', '|x: i32| x', 'closure_expression'],
  ['binary', 'left + right * 2', 'binary_expression'], ['cast', 'base as Point', 'cast_expression'],
  ['bounded-range', '1..2', 'range_expression'], ['end-only-range', '..end', 'range_expression'],
  ['unbounded-range', '..', 'range_expression'],
]) {
  test(`native update operand: ${name}`, () => {
    const tree = valid(`fn main() { model::Point<i32> { x: 1, label, ..${operand} } }`);
    const struct = nodes(tree.rootNode, 'struct_expression')[0];
    assert.equal(struct.childForFieldName('type').text, 'model::Point');
    assert.deepEqual(struct.namedChildren.filter(n => n.type === 'field_initializer').map(n => n.text),
      ['x: 1', 'label']);
    const base = struct.childForFieldName('base');
    assert.equal(base.type, 'struct_update_base');
    assert.equal(base.children[0].type, '..');
    assert.equal(base.childForFieldName('value').type, type, operand);
    assert.equal(base.childForFieldName('value').text, operand);
    assert.equal(nodes(tree.rootNode, 'rest_pattern').length, 0);
  });
}

test('struct updates remain distinct from ranges and pattern rest', () => {
  const tree = valid(`fn main() {
    Point {}; Point { x, }; Point { ..base }; Point { x: ..end, ..base };
    val Point { .., } = base;
    ..base;
  }`);
  assert.equal(nodes(tree.rootNode, 'struct_update_base').length, 2);
  assert.equal(nodes(tree.rootNode, 'range_expression').length, 2,
    'Only the explicit field value and standalone expression are ranges, never the update marker');
  assert.equal(nodes(tree.rootNode, 'rest_pattern').length, 1);
});

for (const [label, eol] of [['LF', '\n'], ['CRLF', '\r\n']]) {
  for (const [name, expression] of [
    ['empty', 'Point { .. }'], ['field-with-empty', 'Point { x, .. }'],
    ['trailing-comma', 'Point { ..base, }'], ['field-after-base', 'Point { ..base, x: 1 }'],
    ['second-base', 'Point { ..base, ..other }'], ['inclusive-marker', 'Point { ..=base }'],
    ['missing-field-comma', 'Point { x ..base }'],
  ]) {
    test(`native update recovery ${label}: ${name}`, () => {
      const tree = parse(`fn main() { val broken = ${expression};${eol}val after = 42; }${eol}fn later() { 7 }`);
      assert.ok(tree.rootNode.hasError, expression);
      assert.ok(nodes(tree.rootNode, 'binding_statement').some(n => n.childForFieldName('pattern')?.text === 'after'),
        tree.rootNode.toString());
      assert.ok(nodes(tree.rootNode, 'function_item').some(n => n.childForFieldName('name')?.text === 'later'),
        tree.rootNode.toString());
    });
  }
}

test('struct update bindings precede identifier interpolation', () => {
  for (const eol of ['\n', '\r\n']) {
    const source = ['fn main() { val point = Point {',
      'label: "inner {score}", ..{ /* } .. */ Point { ..make(r"}")? } }',
      '}; val rendered = "before {point:?} tail"; val after = 42; }'].join(eol);
    const tree = valid(source);
    assert.equal(nodes(tree.rootNode, 'struct_update_base').length, 2);
    assert.equal(nodes(tree.rootNode, 'range_expression').length, 0);
    assert.equal(nodes(tree.rootNode, 'interpolation').length, 2);
  }
});

test('collection paths own type arguments, not the following index', () => {
  const file = path.join(__dirname, '../../../crates/kagari-syntax/tests/fixtures/parser/collection_paths.kgr');
  const root = valid(fs.readFileSync(file, 'utf8')).rootNode;
  const [map, repeat, empty] = nodes(root, 'collection_expression');
  assert.equal(map.parent.type, 'index_expression');
  assert.equal(map.childForFieldName('type').text, 'pkg::Map');
  assert.equal(map.namedChildren.find(child => child.type === 'generic_arguments').text, '<K, Vec<V>>');
  const entries = nodes(map, 'collection_entry').map(entry =>
    [entry.childForFieldName('key').text, entry.childForFieldName('value').text]);
  assert.deepEqual(entries, [['key()', 'Vec::[value; count()]'], ['other', 'Self::[]']]);
  assert.ok(repeat.children.some(child => child.type === ';'));
  assert.equal(empty.namedChildCount, 1);
  const loop = valid('fn f() { for x in C::[1, 2,] { M::[x: [x],].get(x); } }');
  assert.equal(nodes(loop.rootNode, 'collection_expression').length, 2);
  assert.equal(nodes(loop.rootNode, 'array_expression').length, 1);
});

test('invalid collection forms do not absorb the next declaration', () => {
  for (const expression of ['make()::[1]', 'Vec::<T>::[1]', '[k: v]', 'C::[x, y: z]',
    'M::[k: v, x]', 'M::[k: , x: y]', 'C::[x;]', 'C::[x; n,]', 'C::[x; n, y]']) {
    const root = parse(`fn f() { ${expression} }\nfn after() {}`).rootNode;
    assert.ok(root.hasError, expression);
    assert.equal(root.lastNamedChild.type, 'function_item', expression);
    assert.equal(root.lastNamedChild.text, 'fn after() {}', expression);
  }
  const root = parse('fn f() { M::[k: , z: w] }').rootNode;
  const [missing, next] = nodes(root, 'collection_entry');
  assert.ok(missing.hasError);
  assert.equal(next.childForFieldName('key').text, 'z');
  assert.equal(next.childForFieldName('value').text, 'w');
});

test('numbers, adjacency, identity and generic angles remain distinct', () => {
  const tree = valid(`fn main() {
    val range = 1..2;
    val float = 1f64;
    val byte = 0xff_u8;
    val hex = 0xff32;
    val bases = [0b_1010_u8, 0o_755, 1_2.5e+2_f32, 10e-2];
    val token = model::Token<Map<i32, [bool]>>::Empty;
    val marker = model::Marker<Map<i32, [bool]>> { value: 7 };
    val same = a === b || a !== b;
    a < b; a << b; a >> b; f::<Vec<Vec<i32>>>();
  }`);
  assert.deepEqual(nodes(tree.rootNode, 'integer_literal').slice(0, 4).map(n => n.text),
    ['1', '2', '0xff_u8', '0xff32']);
  assert.ok(nodes(tree.rootNode, 'float_literal').some(n => n.text === '1f64'));
  const fixed = ['1i8', '1i16', '1i32', '1i64', '1u8', '1u16', '1u32', '1u64',
    '18446744073709551615u64'];
  const integers = valid(`fn main() { val values = [${fixed.join(', ')}]; }`);
  assert.deepEqual(nodes(integers.rootNode, 'integer_literal').map(n => n.text), fixed);
  for (const literal of ['1isize', '1usize', '0o755usize', '0xff_isize']) {
    const invalid = parse(`fn main() { val value = ${literal}; }`);
    assert.ok(invalid.rootNode.hasError, `unsupported integer suffix: ${literal}`);
    assert.ok(!nodes(invalid.rootNode, 'integer_literal').some(n => n.text === literal));
  }
  assert.deepEqual(nodes(tree.rootNode, 'generic_path').map(n => [n.text,
    n.childForFieldName('name')?.text ?? null]), [
    ['model::Token<Map<i32, [bool]>>::Empty', 'Empty'],
    ['f::<Vec<Vec<i32>>>', null],
  ]);
  for (const op of ['> >', '> /* comment */ >', '< <', '< /* comment */ <']) {
    const invalid = parse(`fn main() { a ${op} b; }`);
    assert.ok(invalid.rootNode.hasError, `must not merge ${op}`);
  }
});

test('nested comments and documentation comments have separate node classes', () => {
  const tree = valid(`/// Documentation 文
//! Module docs
//// ordinary
/** documentation /* nested */ end */
/*! module docs */
/**/ /* plain /* nested */ end */
fn main() { "文" }`);
  assert.equal(nodes(tree.rootNode, 'doc_line_comment').length, 2);
  assert.equal(nodes(tree.rootNode, 'line_comment').length, 1);
  assert.equal(nodes(tree.rootNode, 'doc_block_comment').length, 2);
  assert.equal(nodes(tree.rootNode, 'block_comment').length, 2);
  const unfinished = parse('/* outer /* inner */ fn hidden() {}');
  assert.equal(nodes(unfinished.rootNode, 'unterminated_block_comment').length, 1);
  assert.equal(nodes(unfinished.rootNode, 'function_item').length, 0);
});

test('source whitespace remains trivia before nested comments', () => {
  valid('\u0085\u00a0/* nested /* inner */ end */\u2003fn main() {\u3000val x = 42;\u202f/* c */ x }');
});

test('ordinary interpolation contains names, not expressions or trivia', () => {
  const source = String.raw`fn main() { "text\u{41} {{}} {name} {name:?} {id:04X} {price:.2} {name:🙂^6}"; }`;
  const tree = valid(source);
  assert.deepEqual(nodes(tree.rootNode, 'interpolation').map(n => n.childForFieldName('name').text), ['name', 'name', 'id', 'price', 'name']);
  assert.equal(nodes(tree.rootNode, 'interpolation_format').length, 4);
  for (const hole of ['name + 1', 'name.field', 'read()', 'module::VALUE', ' name', 'name ', 'name: ?', 'name:/*c*/?', 'name:q', 'true']) {
    assert.ok(parse('fn main() { "{' + hole + '}"; }').rootNode.hasError, hole);
  }
  const malformed = parse('fn main() { "{name //text}"; val n = 1; }');
  assert.ok(malformed.rootNode.hasError);
  assert.deepEqual(nodes(malformed.rootNode, 'binding_statement').map(node => node.text), ['val n = 1;']);
  for (const literal of ['f"old"', 'fr"old"', '"}"', String.raw`"\x80"`, String.raw`"\u{_41}"`, String.raw`"\u{0000000}"`]) {
    assert.ok(parse('fn main() { ' + literal + '; }').rootNode.hasError, literal);
  }
});

test('raw delimiter bounds and multiline ranges retain physical source spelling', () => {
  for (const eol of ['\n', '\r\n']) {
    for (const count of [0, 1, 2, 255]) {
      const h = '#'.repeat(count);
      const literal = 'r' + h + '"first' + eol + '  {name} \\n' + eol + '"' + h;
      const source = 'fn main() { ' + literal + '; val after = 42; }';
      const raw = nodes(valid(source).rootNode, 'raw_string_literal')[0];
      assert.equal(raw.text, literal);
      assert.equal(raw.startIndex, source.indexOf(literal));
      assert.equal(raw.endIndex, raw.startIndex + literal.length);
    }
    const cooked = '"first' + eol + '{name}' + eol + ' tail"';
    const tree = valid('fn main() { ' + cooked + '; }');
    assert.equal(nodes(tree.rootNode, 'interpolated_string')[0].text, cooked);
    const continued = 'fn main() { "first\\' + eol + ' \t' + eol + ' second"; }';
    valid(continued);
    const unclosed = parse('fn main() { r#"first' + eol + 'val hidden = 1;');
    assert.equal(nodes(unclosed.rootNode, 'unterminated_raw_string').length, 1);
    assert.equal(nodes(unclosed.rootNode, 'binding_statement').length, 0);
  }
  const h = '#'.repeat(256);
  assert.ok(parse('fn main() { r' + h + '"text"' + h + '; }').rootNode.hasError);
  const extra = parse('fn main() { r#"text"##; }');
  assert.equal(nodes(extra.rootNode, 'raw_string_literal')[0].text, 'r#"text"#');
  assert.ok(extra.rootNode.hasError);
  for (const literal of ['"bare\rCR"', 'r"bare\rCR"', '"bare\r"', 'b"bare\r"']) {
    assert.ok(parse('fn main() { ' + literal + '; }').rootNode.hasError);
  }
});

test('block-like tails and range endpoints preserve their source structure', () => {
  for (const tail of ['if true { 1 } else { 2 }', '{ 42 }', 'loop { break 42; }']) {
    const tree = valid(`fn main() { if false {} val value = 1; ${tail} }`);
    const body = tree.rootNode.namedChildren[0].childForFieldName('body');
    assert.equal(body.childForFieldName('tail')?.text, tail);
  }
  valid('fn main() { a..(b..c); (a..b)..c; a + b..c * d; 0..{42}; }');
  for (const range of ['0..', '..']) {
    const tree = valid(`fn main() { for value in ${range} { break; } }`);
    const expr = nodes(tree.rootNode, 'for_statement')[0].childForFieldName('value');
    assert.equal(expr.type, 'range_expression');
    assert.equal(expr.childForFieldName('end'), null, 'the following block belongs to the loop');
  }
  for (const expr of ['a..b..c', 'a..=b..c', 'a + ..b', 'if a..b..c {}']) {
    assert.ok(parse(`fn main() { ${expr}; }`).rootNode.hasError, expr);
  }
});

test('async methods, typed closures and pattern bars use their owning syntax', () => {
  const tree = valid(`struct S {} impl S { pub async fn run(self) { self.read().await?.field[0].await } }
    fn main() {
      val callback: fn(i32) -> i32 = |x: i32| x | 2;
      val pending = async || callback(1).await;
      match (1, 2) { (1, x) | (2, x) if x > 0 => x, _ => 0 }
    }`);
  assert.equal(nodes(tree.rootNode, 'method_item').length, 1);
  assert.equal(nodes(tree.rootNode, 'or_pattern').length, 1);
  assert.equal(nodes(tree.rootNode, 'closure_expression').length, 2);
});

test('unsupported Rust syntax and non-ASCII identifiers are not silently accepted', () => {
  for (const source of [
    'fn main() { let x = 1; }', 'fn main() { var mut x = 1; }',
    'fn main(x: dyn Trait) {}', "fn main(x: &'a T) {}", 'fn main(f: fn(i32) ->) {}',
    'fn main() { f"old" }',
    'fn main() { async move { 1 } }', 'fn main() { await value; }',
    'fn 文() {}', 'fn async() {}',
  ]) assert.ok(parse(source).rootNode.hasError, source);
});

function point(source, index) {
  const lines = source.slice(0, index).split('\n');
  return { row: lines.length - 1, column: lines.at(-1).length };
}
function snapshot(node) {
  return [node.type, node.isNamed, node.isMissing, node.isError, node.startIndex, node.endIndex,
    node.startPosition, node.endPosition,
    node.children.map((child, index) => [node.fieldNameForChild(index), snapshot(child)])];
}
function editSequence(initial, edits) {
  let source = initial;
  let tree = parse(source);
  for (const [needle, replacement] of edits) {
    const startIndex = source.indexOf(needle);
    assert.notEqual(startIndex, -1, needle);
    const oldEndIndex = startIndex + needle.length;
    const updated = source.slice(0, startIndex) + replacement + source.slice(oldEndIndex);
    const newEndIndex = startIndex + replacement.length;
    tree.edit({ startIndex, oldEndIndex, newEndIndex, startPosition: point(source, startIndex),
      oldEndPosition: point(source, oldEndIndex), newEndPosition: point(updated, newEndIndex) });
    tree = parse(updated, tree);
    assert.deepEqual(snapshot(tree.rootNode), snapshot(parse(updated).rootNode), updated);
    source = updated;
  }
}

for (const [label, eol] of [['LF', '\n'], ['CRLF', '\r\n']]) {
  for (const [name, initial, edits] of [
    ['collection', ['fn f() {', 'val m = M::["k": Vec::[1, 2],];', 'val after = 42; }'].join(eol), [
      ['1, 2', '1; 2'], ['Vec::', 'Vec'], ['Vec[', 'Vec::['], ['"k":', '"k"'], ['"k"', '"k":'],
      ['],];', '],;'], ['],;', '],];'], ['M::', 'M<K, Vec<V>>::'],
    ]],
    ['static-declaration', `mod state {${eol}static var count: i64 = 0;${eol}fn after() { count }${eol}}`, [
      ['static var', 'static val'], [': i64', ':'], [': =', ': i64 ='],
      ['= 0;', '= ;'], ['= ;', '= { val initial = 1; initial };'],
      ['static val', 'val'], ['val count', 'static val count'],
    ]],
    ['cooked-string-and-hole', ['fn main() {', 'val s = "文🙂";', 'val after = 42;', '}'].join(eol), [
      ['文🙂"', '文🙂'], ['文🙂', '文🙂"'], ['"文🙂"', '"文🙂 {after}"'],
      ['{after}', '{{after}'], ['{{after}', '{after}'],
      ['{after}', '{after:?}'], ['{after:?}', '{after: ?}'], ['{after: ?}', '{after:?}'],
      ['{after:?}', '{after:? tail'], [' tail', ' tail}'], [' tail}', '} tail'],
    ]],
    ['binding-pattern', `fn main() {${eol}val (left, Point { x: renamed, .. }) = input;${eol}val after = 42; }`, [
      ['.. }', '. }'], ['. }', '.. }'], ['.. })', '.. )'], ['.. )', '.. })'],
      ['(left, Point', '((left, _) | (_, left), Point'],
    ]],
    ['struct-update-and-string', ['fn main() { val point = Point { label: "inner {score}", ..base };',
      '"outer {point} tail"; val after = 42; }'].join(eol), [
      ['..base', '..'], ['.. };', '..base };'],
      ['..base', '..base,'], ['..base,', '..base'],
      ['inner {score}"', 'inner {score}'], ['inner {score}', 'inner {score}"'],
    ]],
    ['nested-comment', `/* outer /* inner */ end */${eol}fn main() { 42 }`, [
      ['inner */', 'inner'], ['inner', 'inner */'], ['end */', 'end'], ['end', 'end */'],
    ]],
    ['cooked-byte', ['fn main() { val bytes = b"first', String.raw`{name} \xFF`, '"; val after = 42; }'].join(eol), [
      ['b"', 'br"'], ['br"', 'b"'], ['{name}', '{name:?}'],
      ['\\xFF', '\\u{41}'], ['\\u{41}', '\\xFF'], ['first', 'non-ASCII é'], ['non-ASCII é', 'first'],
      ['"; val after', '; val after'], ['; val after', '"; val after'],
    ]],
    ['raw-byte', ['fn main() { val raw = br##"first', String.raw`{name} \n "# last`, '"##; val after = 42; }'].join(eol), [
      ['br##"', 'br#"'], ['br#"', 'br##"'],
      ['"##;', '"#;'], ['"#;', '"##;'], ['br##"', 'r##"'], ['r##"', 'br##"'],
    ]],
    ['raw-string', ['fn main() { val raw = r##"first', String.raw`{name} \n "# last`, '"##; val after = 42; }'].join(eol), [
      ['r##"', 'r#"'], ['r#"', 'r##"'],
      ['"##;', '"#;'], ['"#;', '"##;'],
      ['{name}', '{name:?}'], ['{name:?}', '{name}'],
    ]],
  ]) {
    test(`native incremental sequence: ${name}-${label}`, () => {
      editSequence(initial, edits);
    });
  }
}
