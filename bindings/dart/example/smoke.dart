import 'dart:io';

import 'package:kagari/kagari.dart';

final class Player {
  int hp = 0;
}

// Run from bindings/dart with KAGARI_CAPI_LIB set to the desired profile.
Future<void> main() async {
  final text = KagariSignature([KagariType.string], KagariType.string);
  final integer = KagariSignature([KagariType.i32], KagariType.i32);
  final engine = KagariEngine.build((b) {
    b.module('game', (m) {
      m.fn(
        'decorate',
        text,
        (ctx, args) =>
            '${ctx.copyString(args.single as KagariRoot)}${ctx.actorData}',
      );
      final read = KagariSignature([], KagariType.i32);
      m.fn(
        'keep',
        KagariSignature([KagariType.callback], KagariType.unit),
        (ctx, args) => null,
        callbacks: [read],
      );
      m.hostType<Player>('Actor', (h) {
        h.field<int>(
          'hp',
          KagariType.i32,
          get: (p) => p.hp,
          set: (p, n) => p.hp = n,
        );
        h.method('add', KagariSignature([KagariType.i32], KagariType.unit), (
          p,
          args,
        ) {
          p.hp += args.single as int;
          return null;
        }, access: HostAccess.unique);
        h.method('read', read, (p, _) => p.hp);
      });
      m.hostType<Player>(
        'Meter',
        (h) => h.method('read', read, (p, _) => p.hp + 100),
      );
      m.pendingFn('request', integer, (args, token) async => args.single);
      m.pendingFn('translate', text, (args, token) async => args.single);
    });
  });
  await engine.useAsync((e) async {
    e.loadBytes(File('../../target/ffi01/provider.kbc').readAsBytesSync()).use((
      p,
    ) {
      p.createRuntime(actorData: '!').use((actor) {
        final greeting = p.bind('greet').use((fn) => actor.call<String>(fn));
        if (greeting != 'hello!') throw StateError(greeting);
      });
    });
    final host = File('../../target/ffi09/fixtures/host.kbc').readAsBytesSync();
    e.loadBytes(host).use((p) {
      p.createRuntime().use((actor) {
        p.bindHostType('game::Actor').use((type) {
          final player = Player();
          final hp = p
              .bind('update', mode: KagariCall.scoped)
              .use((fn) => actor.callScoped<int>(fn, type, player, args: [40]));
          if (hp != 42 || player.hp != 42)
            throw StateError('Host update failed');
        });
      });
    });
    final bytes = File('../../target/ffi09/fixtures/async.kbc')
        .readAsBytesSync();
    await e
        .loadBytes(bytes)
        .useAsync(
          (p) => p.createRuntime().useAsync((actor) async {
            final value = await p
                .bindAsync('fetch')
                .useAsync((fn) => actor.callAsync<int>(fn, args: [41]));
            if (value != 42) throw StateError('Unexpected result $value');
          }),
        );
  });
  print(
    'Kagari AOT smoke passed (capabilities: ${KagariLibrary.instance.capabilities})',
  );
}
