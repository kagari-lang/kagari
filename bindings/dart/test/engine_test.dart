import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:kagari/kagari.dart';
import 'package:test/test.dart';

import 'support.dart';

void main() {
  test('use retains resources across awaits and releases on failure', () async {
    final token = own(KagariCancel());
    await expectLater(
      token.use((t) async {
        await Future<void>.delayed(Duration.zero);
        expect(t.isCancelled, isFalse);
        throw 'failed';
      }),
      throwsA('failed'),
    );
    expect(token.isDisposed, isTrue);
  });
  test('builder masks, limits, JIT and safe handle scopes', () {
    rejected(E.invalidArgument, () => KagariEngine.build((b) => b.std = -1));
    rejected(
      E.invalidArgument,
      () => KagariEngine.build((b) => b.std = 1 << 32),
    );
    rejected(
      E.invalidArgument,
      () => KagariEngine.build(
        (b) =>
            b.limits = const KagariLimits(maxStackBytes: -1, maxHeapBytes: 8),
      ),
    );
    for (final mode in [KagariJitMode.eager, KagariJitMode.tiered]) {
      void configure() => KagariEngine.build((b) => b.jit = mode).dispose();
      if (full) {
        configure();
      } else {
        rejected(E.unsupported, configure);
      }
    }
    void std() => KagariEngine.build((b) => b.std = KagariStd.all).dispose();
    if (full) {
      std();
    } else {
      rejected(E.unsupported, std);
    }
    final e = engine();
    final copy = own(e.clone());
    expect(() => e.use((_) => throw 'exit'), throwsA('exit'));
    rejected(E.invalidState, e.clone);
    e.dispose();
    rejected(E.verify, () => copy.loadBytes(Uint8List(0)));
    rejected(
      E.cancelled,
      () => copy.loadBytes(artifact('v2.kbc'), cancel: stopped()),
    );
  });
  test('package graph, unordered companions, distinct installations', () {
    final e = engine();
    final base = artifact('graph-0.kbc');
    rejected(E.verify, () => e.loadPackage(base, []));
    final p = own(
      e.loadPackage(base, [
        for (final n in [3, 2, 1]) artifact('graph-$n.kbc'),
      ]),
    );
    final a = own(e.loadBytes(artifact('graph.kapp'))).actor();
    final b = own(p.createRuntime(fixed: true, limits: limits));
    final score = own(p.bind('score', signature: KagariSignature([], K.i32)));
    for (final actor in [a, b]) {
      final entry = actor.runEntry();
      expect(entry.isScriptError, isFalse);
      expect(entry.value, 42);
    }
    rejected(E.invalidState, () => a.call(score));
    expect(b.call<int>(score), 42);
  });
  test('entry Result.Err retains its value and is not a trap', () {
    final a = load('entry').actor();
    expect(a.runEntry().value, 42);
    final err = a.runEntry();
    expect(err.isScriptError, isTrue);
    expect(
      () => a.runEntry(),
      throwsA(
        isA<KagariException>()
            .having((e) => e.kind, 'kind', E.runtimeFault)
            .having((e) => e.backtrace, 'stack', ''),
      ),
    );
    expect(own(err.value as KagariRoot).copyString(), 'rejected');
    expect(a.runEntry().value, 1);
  });
  test('source, file, declaration export or explicit unsupported', () {
    final e = engine();
    final dir = Directory('../../target/ffi09').createTempSync('dart-');
    addTearDown(() => dir.deleteSync(recursive: true));
    final dest = '${dir.resolveSymbolicLinksSync()}/declarations';
    if (!full) {
      rejected(E.unsupported, () => e.exportDeclarations(dest));
      rejected(E.unsupported, () => e.compileSource(source('v1')));
      rejected(E.unsupported, () => e.compileSource('\ud800'));
      rejected(E.unsupported, () => e.compileFile('$fixtures/v1.kgr'));
      rejected(E.unsupported, () => load('v2').reloadSource(source('v1')));
      return;
    }
    e.exportDeclarations(dest);
    expect(File('${dir.path}/std-profile.toml').lengthSync(), greaterThan(0));
    final p = own(e.compileFile('$fixtures/v1.kgr'));
    expect(p.actor().call<int>(p.fn('version')), 1);
    rejected(E.compile, () => e.compileSource('pub fn ('));
    rejected(
      E.cancelled,
      () => e.compileSource(source('v1'), cancel: stopped()),
    );
  });
  for (final reload in [false, if (full) true]) {
    test(
      'binary patch authority, continuity and draft consumption (reload=$reload)',
      () {
        final e = engine();
        final initial = reload ? 1 : 2;
        final p = own(
          reload
              ? e.compileSource(source('v1'))
              : e.loadBytes(artifact('v2.kbc')),
        );
        final alias = own(p.clone()), foreign = load('v2');
        final a = p.actor(), fixed = own(p.createRuntime(fixed: true));
        final version = p.fn('version'), saved = p.fn('saved');
        expect(a.call<int>(version), initial);
        expect(a.call<int>(saved), 11 * initial);
        if (reload) {
          rejected(E.compile, () => alias.reloadSource('pub fn ('));
          expect(a.call<int>(version), 1);
          alias.reloadSource(source('v2'));
          expect(a.call<int>(saved), 12);
        }
        final name = reload ? 'reloaded' : 'loaded';
        final digest = artifact('$name.predecessor');
        expect(p.patchPredecessor(), digest);
        final bytes = artifact('$name.patch'),
            owner = ModuleIdentity(utf8.decode(artifact('owner')));
        KagariPreparedUpdate prepare() => own(p.preparePatch(bytes, [owner]));
        rejected(E.reloadConflict, () => p.preparePatch(bytes, []));
        rejected(
          E.reloadConflict,
          () => p.preparePatch(bytes, [ModuleIdentity('unauthorized')]),
        );
        rejected(
          E.reloadConflict,
          () => p.preparePatch(bytes, [
            ModuleIdentity(owner.packageId, ['other']),
          ]),
        );
        rejected(
          E.reloadConflict,
          () => p.preparePatch(artifact('v2.kbc'), [owner]),
        );
        rejected(
          E.cancelled,
          () => p.preparePatch(bytes, [owner], cancel: stopped()),
        );
        prepare().dispose();
        final wrong = prepare();
        rejected(E.reloadConflict, () => foreign.publish(wrong));
        expect(wrong.isDisposed, isTrue);
        final cancelled = prepare();
        rejected(E.cancelled, () => p.publish(cancelled, cancel: stopped()));
        rejected(E.invalidState, () => p.publish(cancelled));
        expect(a.call<int>(version), 2);
        final stale = prepare(), winner = prepare();
        bytes.fillRange(0, bytes.length, 0);
        alias.publish(winner);
        rejected(E.reloadConflict, () => p.publish(stale));
        expect(p.patchPredecessor(), isNot(digest));
        expect(a.call<int>(version), 3);
        expect(a.call<int>(saved), initial * 10 + 3);
        expect(fixed.call<int>(version), initial);
        rejected(
          full ? E.invalidState : E.unsupported,
          () => p.reloadSource(source('v2')),
        );
      },
    );
  }
}
