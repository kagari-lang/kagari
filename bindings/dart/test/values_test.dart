import 'dart:typed_data';

import 'package:kagari/kagari.dart';
import 'package:test/test.dart';

import 'support.dart';

void main() {
  test('optional means absent, never wrong mode or signature', () {
    final p = load('values');
    expect(p.tryBind('missing'), isNull);
    rejected(E.bind, () => p.bind('missing'));
    rejected(E.bind, () => p.tryBind('echo_i32', mode: KagariCall.async));
    rejected(
      E.bind,
      () =>
          p.tryBind('echo_i32', signature: KagariSignature([K.boolean], K.i32)),
    );
    rejected(
      E.bind,
      () => p.bind('echo_i32', signature: KagariSignature([K.i32], K.u32)),
    );
    final fn = p.fn('echo_i32'), a = p.actor();
    rejected(E.invalidArgument, () => a.call(fn));
    rejected(E.invalidArgument, () => a.call<String>(fn, args: [1]));
    fn.dispose();
    rejected(E.invalidState, () => a.call(fn, args: [1]));
  });
  test(
    'scalar transport validates ranges and Dart carriers without coercion',
    () {
      final p = load('values'), a = p.actor();
      final max = (BigInt.one << 64) - BigInt.one;
      final cases = <K, (List<Object?>, List<Object?>)>{
        K.unit: ([null], [0, false]),
        K.boolean: ([true, false], [0, 1, 2, 'true']),
        K.char: (
          ['\x00', 'é', '猫', '\u{10ffff}'],
          ['', 'ab', '\ud800', '\udfff', 65],
        ),
        K.i8: ([-128, 127], [128, -129, true, 1.0]),
        K.i16: ([-32768, 32767], [-32769, 32768]),
        K.i32: ([-2147483648, 2147483647], [-2147483649, 2147483648, '1']),
        K.i64: ([-9223372036854775808, 9223372036854775807], [BigInt.one, 2.0]),
        K.u8: ([0, 255], [-1, 256]),
        K.u16: ([0, 65535], [-1, 65536]),
        K.u32: ([0, 4294967295], [-1, 4294967296]),
        K.u64: (
          [BigInt.zero, BigInt.one << 63, max],
          [-1, -BigInt.one, max + BigInt.one, 1.0],
        ),
        K.f32: ([-13.25, -0.0], [1, 1e40]),
        K.f64: ([1.0000000000000002, -0.0], [1, true]),
      };
      for (final entry in cases.entries) {
        final k = entry.key, name = k == K.boolean ? 'bool' : k.name;
        final fn = own(
          p.tryBind('echo_$name', signature: KagariSignature([k], k))!,
        );
        expect(fn.signature.params, [k]);
        expect(fn.signature.ret, k);
        for (final value in entry.value.$1) {
          final result = a.call<Object?>(fn, args: [value]);
          expect(result, value);
          if (result is double && result == 0)
            expect(result.isNegative, isTrue);
        }
        for (final value in entry.value.$2) {
          rejected(E.invalidArgument, () => a.call(fn, args: [value]));
        }
      }
      final u64 = p.fn('echo_u64');
      expect(a.call<KagariU64>(u64, args: [KagariU64.fromBits(-1)]).value, max);
      expect(a.call<BigInt>(u64, args: [1]), BigInt.one);
      rejected(E.invalidArgument, () => KagariU64(max + BigInt.one));
    },
  );
  test('roots are actor-specific leases; aliases and public struct fields survive drops', () {
    final p = load('values'), a = p.actor(), b = p.actor();
    final make = p.fn('player'), f = p.fn('f');
    final x = own(a.call<KagariRoot>(make)), y = own(b.call<KagariRoot>(make));
    rejected(E.invalidState, () => b.call(f, args: [x, x]));
    rejected(E.invalidArgument, x.copyString);
    expect(a.call<int>(f, args: [x, x]), 41);
    final alias = own(x.clone());
    expect(a.call<int>(f, args: [x, alias]), 42);
    x.dispose();
    x.dispose();
    own(a.call<KagariRoot>(make));
    rejected(E.invalidState, () => a.call(f, args: [x, alias]));
    expect(a.call<int>(f, args: [alias, alias]), 43);
    final team = own(a.call<KagariRoot>(p.fn('team')));
    rejected(E.invalidArgument, () => a.call(f, args: [alias, team]));
    final profile = own(a.call<KagariRoot>(p.fn('profile')));
    expect(profile.field<int>('rank'), 7);
    expect(profile.field<Object?>('empty'), isNull);
    final owner = own(profile.field<KagariRoot>('owner')),
        name = own(profile.field<KagariRoot>('name'));
    rejected(E.invalidState, () => b.getStructField(profile, 'rank'));
    rejected(E.bind, () => profile.field('private_id'));
    rejected(E.bind, () => profile.field('missing'));
    rejected(E.unsupported, () => profile.field('history'));
    profile.dispose();
    expect(name.copyString(), 'Kagari');
    expect(owner.field<int>('score'), 40);
    b.dispose();
    rejected(E.invalidState, y.clone);
    y.dispose();
  });
  test(
    'UTF-8, temporary argument cleanup, rooted heap pressure and recovery',
    () {
      final p = load('values'), echo = p.fn('echo_string');
      final a = own(
        p.createRuntime(
          limits: const KagariLimits(
            maxStackBytes: 8 << 20,
            maxHeapBytes: 12 << 10,
          ),
        ),
      );
      rejected(E.invalidArgument, () => a.newString('\ud800'));
      for (final str in ['', 'a\x00猫🎉', '\ufeffleading']) {
        final input = own(a.newString(str));
        final output = own(a.call<KagariRoot>(echo, args: [input]));
        input.dispose();
        expect(output.copyString(), str);
        output.dispose();
      }
      for (var i = 0; i < 100; i++) {
        expect(a.call<String>(echo, args: ['a' * 128]), 'a' * 128);
      }
      final large = 'x' * 8192;
      final live = own(a.newString(large));
      rejected(E.runtimeFault, () => a.newString(large));
      expect(live.copyString(), large);
      live.dispose();
      expect(own(a.newString(large)).copyString(), large);
    },
  );
  test(
    'pre-cancel prevents any execution, including without loop cancellation',
    () {
      final p = load('values'), a = p.actor(), spin = p.fn('spin');
      final token = own(KagariCancel()), alias = own(token.clone());
      alias.trigger();
      expect(token.isCancelled, isTrue);
      rejected(E.cancelled, () => a.call(spin, args: [42], cancel: token));
      expect(a.call<bool>(p.fn('started')), isFalse);
      token.dispose();
      rejected(E.invalidState, () => a.call(spin, args: [42], cancel: token));
    },
  );
  test(
    'BX01 every numeric width, detached copies, revocation even on throw',
    () {
      final p = own(engine().loadBytes(extra('array'))), a = p.actor();
      final cases = <K, (String, Matcher)>{
        K.i8: ('signed8', isA<Int8List>()),
        K.i16: ('signed16', isA<Int16List>()),
        K.i32: ('signed32', isA<Int32List>()),
        K.i64: ('signed64', isA<Int64List>()),
        K.u8: ('unsigned8', isA<Uint8List>()),
        K.u16: ('unsigned16', isA<Uint16List>()),
        K.u32: ('unsigned32', isA<Uint32List>()),
        K.u64: ('unsigned64', isA<Uint64List>()),
        K.f32: ('float32', isA<Float32List>()),
        K.f64: ('float64', isA<Float64List>()),
      };
      for (final entry in cases.entries) {
        final k = entry.key;
        final array = own(a.call<KagariRoot>(p.fn(entry.value.$1)));
        late KagariSlice escaped;
        late TypedData copy;
        final Object next = k == K.u64
            ? (BigInt.one << 64) - BigInt.one
            : k == K.f32 || k == K.f64
            ? 4.25
            : 7;
        a.withSlice(array, k, (slice) {
          escaped = slice;
          expect(slice.length, 2);
          copy = slice.toTypedList();
          expect(() => slice[2], throwsRangeError);
          rejected(E.invalidState, () => slice[0] = next);
          rejected(E.invalidState, a.dispose);
          rejected(E.invalidState, array.dispose);
        });
        expect(() => escaped.length, throwsStateError);
        expect(() => escaped[0], throwsStateError);
        expect(() => escaped[0] = next, throwsStateError);
        expect(escaped.toTypedList, throwsStateError);
        expect(copy, entry.value.$2);
        final before = (copy as List).first;
        rejected(
          E.hostCallback,
          () => a.withSlice(array, k, (s) {
            escaped = s;
            s[0] = next;
            throw 'stop';
          }, writable: true),
        );
        expect(() => escaped[0], throwsStateError);
        expect((copy as List).first, before);
        a.withSlice(array, k, (s) {
          expect(s[0], next);
          rejected(E.invalidArgument, () => s[0] = 'bad');
        }, writable: true);
      }
    },
  );
  test('empty array stays busy, mismatched element and same-array alias', () {
    final p = own(engine().loadBytes(extra('array'))), a = p.actor();
    final empty = own(a.call<KagariRoot>(p.fn('empty_array')));
    a.withSlice(empty, K.i32, (s) {
      expect(s.length, 0);
      expect(s.toTypedList(), isA<Int32List>());
      rejected(E.invalidState, a.runEntry);
    });
    final root = own(a.runEntry().value as KagariRoot);
    rejected(E.invalidArgument, () => a.withSlice(root, K.f32, (_) {}));
    rejected(E.invalidArgument, () => a.withSlice(root, K.boolean, (_) {}));
    a.withSlice(root, K.i32, (s) => s[1] = 41, writable: true);
    expect(a.call<int>(p.fn('update'), args: [root, root]), 42);
  });
}
