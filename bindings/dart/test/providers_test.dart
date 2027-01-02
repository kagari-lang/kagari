import 'package:kagari/kagari.dart';
import 'package:test/test.dart';

import 'support.dart';

class Player {
  int hp = 0, commits = 0;
  String fail = '';
  void check(String step) {
    if (step == fail) throw StateError(step);
  }
}

KagariEngine hosts({
  void Function(int)? prepare,
  void Function()? drop,
  void Function()? access,
}) => own(
  KagariEngine.build((b) {
    b.module('game', (m) {
      m.fn('keep', KagariSignature([K.callback], K.unit), (ctx, args) {
        final hooks = ctx.actorData as List<KagariCallbackRoot>;
        hooks.add(ctx.retain(args.single as KagariCallbackRoot));
        return null;
      }, callbacks: [KagariSignature([], K.i32)]);
      m.hostType<Player>('Actor', (h) {
        h.preparedField<int, int>(
          'hp',
          K.i32,
          get: (p) {
            p.check('get');
            return p.hp;
          },
          prepare: (p, n) {
            p.check('prepare');
            if (n < 0) throw 'negative hp';
            prepare?.call(n);
            return n;
          },
          commit: (p, n) {
            p.check('commit');
            p.hp = n;
            p.commits++;
          },
          drop: (_) => drop?.call(),
        );
        h.method('add', KagariSignature([K.i32], K.unit), (p, args) {
          p.check('method');
          access?.call();
          p.hp += args.single as int;
          return null;
        }, access: HostAccess.unique);
        h.method('read', KagariSignature([], K.i32), (p, _) => p.hp);
      });
      m.hostType<Player>('Meter', (h) {
        h.method('read', KagariSignature([], K.i32), (p, _) => p.hp + 100);
      });
    });
  }),
);

void main() {
  test(
    'provider descriptors reject duplicates and missing callback signatures',
    () {
      rejected(
        E.config,
        () => KagariEngine.build(
          (b) => b.module('game', (m) {
            for (var i = 0; i < 2; i++) {
              m.fn('dup', integer, (_, args) => args[0]);
            }
          }),
        ),
      );
      rejected(
        E.invalidArgument,
        () => KagariEngine.build(
          (b) => b.module(
            'game',
            (m) => m.fn(
              'visit',
              KagariSignature([K.callback], K.i32),
              (_, _) => 0,
            ),
          ),
        ),
      );
      rejected(
        E.unsupported,
        () => KagariEngine.build(
          (b) => b.module(
            'game',
            (m) => m.hostType<Player>(
              'Bad',
              (h) => h.field('hp', K.string, get: (_) => 'x'),
            ),
          ),
        ),
      );
    },
  );
  test('engine and program can close; provider pins live function, token and actor', () {
    late KagariRuntime a;
    late KagariFunc greet;
    late KagariContext expired;
    late KagariRoot retained;
    final cancel = own(KagariCancel());
    var count = 0;
    final e = own(
      KagariEngine.build(
        (b) => b.module('game', (m) {
          m.fn('decorate', text, (ctx, args) {
            final root = args.single as KagariRoot;
            expired = ctx;
            expect(ctx.isCancelled, isFalse);
            rejected(E.invalidState, a.dispose);
            rejected(E.invalidState, greet.dispose);
            rejected(E.invalidState, cancel.dispose);
            rejected(E.invalidState, () => a.newString('busy'));
            final value = ctx.copyString(root);
            switch (++count) {
              case 1:
                retained = ctx.retain(root);
                throw 'decoration failed';
              case 2:
                ctx.setError('explicit error');
              case 3:
                rejected(E.runtimeFault, () => ctx.newString('x' * 16384));
              case 4:
                return ctx.newString('$value${ctx.actorData}');
              case 5:
                cancel.trigger();
                expect(ctx.isCancelled, isTrue);
            }
            return '$value${ctx.actorData}';
          });
        }),
      ),
    );
    final copy = own(e.clone());
    e.dispose();
    final p = own(copy.loadBytes(artifact('provider.kbc')));
    copy.dispose();
    greet = p.fn('greet');
    a = own(
      p.createRuntime(
        actorData: '?',
        limits: const KagariLimits(
          maxStackBytes: 8 << 20,
          maxHeapBytes: 12 << 10,
        ),
      ),
    );
    p.dispose();
    String call() => a.call<String>(greet, cancel: cancel);
    expect(
      call,
      throwsA(
        isA<KagariException>().having(
          (e) => e.message,
          'message',
          contains('decoration failed'),
        ),
      ),
    );
    expect(own(retained).copyString(), 'hello');
    rejected(E.invalidState, () => expired.actorData);
    a.actorData = '!';
    expect(
      call,
      throwsA(
        isA<KagariException>().having(
          (e) => e.message,
          'message',
          contains('explicit error'),
        ),
      ),
    );
    rejected(E.runtimeFault, call);
    expect(call(), 'hello!');
    if (full) rejected(E.cancelled, call);
    a.dispose();
    rejected(E.invalidState, retained.clone);
  });
  for (final reload in [false, if (full) true]) {
    test(
      'callback promotion, GC pressure, expired borrows and sticky fault (reload=$reload)',
      () {
        KagariCallbackRoot? kept;
        late KagariCallbackRoot temp;
        late KagariContext expired;
        KagariException? inner;
        final stop = own(KagariCancel());
        final e = own(
          KagariEngine.build(
            (b) => b.module('game', (m) {
              m.fn('visit', KagariSignature([K.callback, K.i32], K.i32), (
                ctx,
                args,
              ) {
                expired = ctx;
                temp = args.first as KagariCallbackRoot;
                kept ??= ctx.retain(temp);
                final a = ctx.actorData as KagariRuntime;
                rejected(
                  E.invalidState,
                  () => a.callCallback(kept!, args: [0]),
                );
                if (args.last == -1) stop.trigger();
                try {
                  return ctx.callCallback<int>(temp, args: [args.last]);
                } on KagariException catch (e) {
                  inner = e;
                  return 99;
                }
              }, callbacks: [integer]);
            }),
          ),
        );
        final p = own(
          reload
              ? e.compileSource(source('callback'))
              : e.loadBytes(extra('callback')),
        );
        e.dispose();
        final a = own(
              p.createRuntime(
                limits: const KagariLimits(
                  maxStackBytes: 65536,
                  maxHeapBytes: 65536,
                ),
              ),
            ),
            other = p.actor();
        a.actorData = a;
        final run = p.fn('run');
        final live = own(a.newString('preserved')), alias = own(live.clone());
        expect(a.call<int>(run, args: [2]), 13);
        final held = own(kept!);
        rejected(E.invalidState, () => expired.callCallback(temp, args: [0]));
        rejected(E.invalidState, () => a.callCallback(temp, args: [0]));
        rejected(E.invalidState, () => other.callCallback(held, args: [0]));
        expect(a.callCallback<int>(own(held.clone()), args: [2]), 13);
        if (reload) {
          p.reloadSource(
            source('callback')
                .replaceFirst('    1', '    2')
                .replaceFirst('10 + version()', '30 + version()'),
          );
          expect(a.callCallback<int>(held, args: [2]), 14);
          expect(a.call<int>(run, args: [2]), 34);
        }
        p.dispose();
        rejected(E.runtimeFault, () => a.call(run, args: [1000000]));
        expect(inner?.kind, E.runtimeFault);
        if (full)
          rejected(E.cancelled, () => a.call(run, args: [-1], cancel: stop));
        expect(alias.copyString(), 'preserved');
        expect(a.callCallback<int>(held, args: [2]), reload ? 14 : 13);
        held.dispose();
        rejected(E.invalidState, () => a.callCallback(held, args: [0]));
      },
    );
  }
  test(
    'registered aliases, wrong nominal receiver, removal and exclusive scopes',
    () {
      var drops = 0;
      late KagariHostType type;
      var scopedCall = false;
      final token = own(KagariCancel());
      final e = hosts(
        prepare: (n) {
          if (n == 99) token.trigger();
        },
        drop: () {
          drops++;
          throw 'cleanup';
        },
        access: () {
          if (scopedCall) rejected(E.invalidState, type.dispose);
        },
      );
      final p = own(e.loadBytes(extra('host'))),
          foreign = own(e.loadBytes(extra('host'))).actor();
      e.dispose();
      final a = p.actor(), other = p.actor();
      type = own(p.bindHostType('game::Actor'));
      final meter = own(p.bindHostType('game::Meter'));
      rejected(E.bind, () => p.bindHostType('game::Missing'));
      final read = p.fn('read'),
          echo = p.fn('echo'),
          update = p.fn('update'),
          another = p.fn('other');
      final scoped = p.fn('update', mode: KagariCall.scoped),
          escape = p.fn('echo', mode: KagariCall.scoped);
      p.dispose();
      final obj = Player();
      rejected(E.invalidArgument, () => a.registerHost(type, Object()));
      rejected(E.invalidState, () => foreign.registerHost(type, obj));
      final reg = own(a.registerHost(type, obj));
      rejected(E.invalidState, () => other.registerHost(type, obj));
      rejected(E.invalidState, () => other.rootHost(reg));
      rejected(E.invalidState, () => other.removeHost(reg));
      final root = own(a.rootHost(reg));
      final alias = own(a.call<KagariRoot>(echo, args: [root]));
      rejected(E.invalidArgument, () => a.call(another, args: [root]));
      expect(a.call<int>(update, args: [root, 18]), 20);
      rejected(E.hostCallback, () => a.call(update, args: [alias, -1]));
      expect(a.call<int>(read, args: [alias]), 20);
      expect(drops, 1);
      expect(obj.commits, 1);
      rejected(
        E.invalidState,
        () => a.callScoped(scoped, type, obj, args: [1]),
      );
      final temp = Player();
      scopedCall = true;
      rejected(
        E.invalidArgument,
        () => a.callScoped(scoped, meter, temp, args: [1]),
      );
      rejected(E.bind, () => a.callScoped(update, type, temp, args: [1]));
      rejected(E.hostCallback, () => a.callScoped(escape, type, temp));
      expect(a.callScoped<int>(scoped, type, temp, args: [12]), 14);
      expect(drops, 2);
      if (full) {
        rejected(
          E.cancelled,
          () => a.callScoped(scoped, type, temp, args: [99], cancel: token),
        );
        expect(temp.hp, 14);
        expect(temp.commits, 1);
        expect(drops, 3);
      }
      a.removeHost(reg);
      rejected(E.invalidState, () => a.removeHost(reg));
      rejected(E.invalidState, () => a.rootHost(reg));
      for (final r in [root, alias]) {
        rejected(E.invalidState, () => a.call(read, args: [r]));
      }
      final next = own(a.registerHost(meter, obj)),
          proxy = own(a.rootHost(next));
      next.dispose();
      expect(a.call<int>(another, args: [proxy]), 120);
      a.dispose();
      own(other.registerHost(type, obj));
    },
  );
  test('only durable Host captures can leave a callback window', () {
    final p = own(hosts().loadBytes(extra('host')));
    final hooks = <KagariCallbackRoot>[];
    final actor = own(p.createRuntime(actorData: hooks));
    final type = own(p.bindHostType('game::Actor'));
    final player = Player()..hp = 43;
    for (final name in ['capture', 'install']) {
      final scoped = p.fn(name, mode: KagariCall.scoped);
      rejected(E.hostCallback, () => actor.callScoped(scoped, type, player));
    }
    expect(player.hp, 41);
    final reader = p.fn('reader'), publish = p.fn('publish_saved');
    rejected(E.hostCallback, () => actor.call(reader));
    rejected(E.hostCallback, () => actor.call(publish));
    expect(hooks, isEmpty);
    final reg = own(actor.registerHost(type, player));
    actor.rootHost(reg).use((root) => actor.call(p.fn('store'), args: [root]));
    final returned = own(actor.call<KagariCallbackRoot>(reader));
    actor.call(publish);
    final retained = own(hooks.single);
    for (final hook in [returned, retained]) {
      expect(actor.callCallback<int>(hook), 41);
    }
    actor.removeHost(reg);
    // Revocation invalidates the field access, not the closure lease.
    final revoked = own(actor.call<KagariCallbackRoot>(reader));
    actor.call(publish);
    final reads = p.fn('reads');
    expect(actor.call<int>(reads), 4);
    for (final hook in [returned, retained, revoked, own(hooks.last)]) {
      rejected(E.hostCallback, () => actor.callCallback<int>(hook));
    }
    expect(actor.call<int>(reads), 8);
  });
  test('throwing prepare/get/method recover, infallible commit poisons only its actor', () {
    final p = own(hosts().loadBytes(extra('host'))), a = p.actor();
    final type = own(p.bindHostType('game::Actor')), obj = Player();
    final scoped = p.fn('update', mode: KagariCall.scoped),
        read = p.fn('read', mode: KagariCall.scoped);
    for (final step in ['get', 'prepare', 'method', 'commit']) {
      obj.fail = step;
      rejected(
        E.hostCallback,
        () => step == 'get'
            ? a.callScoped(read, type, obj)
            : a.callScoped(scoped, type, obj, args: [8]),
      );
    }
    obj.fail = '';
    rejected(E.hostCallback, () => a.newString('poisoned'));
    expect(p.actor().callScoped<int>(scoped, type, obj, args: [8]), 10);
  });
  test('per-member closures support more than 256 fields and methods', () {
    final e = own(
      KagariEngine.build(
        (b) => b.module('game', (m) {
          m.hostType<Player>('Large', (h) {
            for (var i = 0; i < 260; i++) {
              h.field<int>(
                'field_$i',
                K.i32,
                get: (p) => p.hp + i,
                set: (p, n) => p.hp = n - i,
              );
              h.method(
                'method_$i',
                KagariSignature([], K.i32),
                (p, _) => p.hp + i,
              );
            }
          });
        }),
      ),
    );
    expect(e.isDisposed, isFalse);
    if (full) {
      final p = own(
        e.compileSource(
          'use game::Large; pub fn last(obj: Large) -> i32 { obj.field_259 = 300; obj.method_258() }',
        ),
      );
      final ty = own(p.bindHostType('game::Large')),
          fn = p.fn('last', mode: KagariCall.scoped);
      final obj = Player();
      expect(p.actor().callScoped<int>(fn, ty, obj), 299);
      expect(obj.hp, 41);
    }
  });
}
