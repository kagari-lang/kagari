import 'dart:async';
import 'dart:ffi';
import 'dart:isolate';

import 'package:kagari/src/abi.dart' as c;
import 'package:kagari/src/wake.dart';
import 'package:test/test.dart';

// Simulate the native owner's wake followed immediately by final release.
// Transfer only the two function addresses; there is no shared Dart state.
Future<void> notifyFromWorker(int wake, int drop) => Isolate.run(() {
  final fire = Pointer<NativeFunction<c.KagariWakeFn>>.fromAddress(wake)
      .asFunction<void Function(Pointer<Void>)>();
  final release = Pointer<NativeFunction<c.KagariDropFn>>.fromAddress(drop)
      .asFunction<void Function(Pointer<Void>)>();
  fire(nullptr);
  release(nullptr);
});

void main() {
  test(
    'foreign isolate can notify and release without waiting for Dart',
    () async {
      final owner = Isolate.current;
      for (var i = 0; i < 16; i++) {
        final delivered = Completer<Isolate>();
        late Future<void> worker;
        WakeRegistration(() => delivered.complete(Isolate.current))
            .install((wake, drop) {
              worker = notifyFromWorker(wake.address, drop.address);
            });
        await worker;
        expect(await delivered.future, owner);
      }
    },
  );
}
