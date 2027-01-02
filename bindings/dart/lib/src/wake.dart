import 'dart:ffi';

import 'abi.dart' as c;

/// A wake can race replacement or actor shutdown. Only C's final release
/// proves that no thread can enter wake again. Both callbacks post to the
/// owning isolate and never dereference the opaque userdata.
final class WakeRegistration {
  final void Function() notify;
  late final _wake = NativeCallable<c.KagariWakeFn>.listener(_onWake);
  late final _drop = NativeCallable<c.KagariDropFn>.listener(_onDrop);
  WakeRegistration(this.notify);

  void _onWake(Pointer<Void> _) {
    try {
      notify();
    } catch (_) {
      /* A notification must not escape into the event loop. */
    }
  }

  void _onDrop(Pointer<Void> _) {
    _wake.close();
    _drop.close();
  }

  void install(
    void Function(
      Pointer<NativeFunction<c.KagariWakeFn>>,
      Pointer<NativeFunction<c.KagariDropFn>>,
    )
    arm,
  ) {
    try {
      arm(_wake.nativeFunction, _drop.nativeFunction);
    } catch (_) {
      _onDrop(nullptr);
      rethrow;
    }
  }
}
