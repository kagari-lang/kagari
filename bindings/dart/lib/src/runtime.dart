part of '../kagari.dart';

// Only opaque integers cross the boundary. All lookups are local to the
// current isolate and the actor selected by the enclosing synchronous turn.
int _nextId = 1;
Pointer<Void> _userdata(Object? object) {
  if (object == null) return nullptr;
  if (_nextId <= 0) _state('Userdata IDs exhausted');
  return Pointer.fromAddress(_nextId++);
}

KagariRuntime? _current;
KagariContext? _context;
// Neither side of the exclusivity check should keep an abandoned actor or
// payload alive. Host receivers must have object identity (not value types).
final _loans = Expando<WeakReference<KagariRuntime>>();

final class KagariEntry {
  final Object? value;
  final bool isScriptError;
  const KagariEntry(this.value, this.isScriptError);
}

/// A revocation token. Disposing the token does not revoke script proxies.
final class KagariRegisteredHost extends _Handle<c.KagariRegisteredHost> {
  final int _id;
  KagariRegisteredHost._(
    KagariLibrary lib,
    Pointer<c.KagariRegisteredHost> ptr,
    this._id,
  ) : super(lib, ptr, 'registered_host_free');
}

final class KagariRuntime extends _Handle<c.KagariRuntime> {
  KagariRuntime._(
    KagariLibrary lib,
    Pointer<c.KagariRuntime> ptr,
    _Providers providers,
    this._dataId,
    this._data,
  ) : super(lib, ptr, 'runtime_free', providers);
  bool _busy = false;
  KagariException? _poison;
  Object? _data;
  Pointer<Void> _dataId;
  final _payloads = <int, Object>{};
  final _prepared = <int, _Change>{};
  final _pending = <_Pending>{};
  late final _driver = _Driver(this);

  void _healthy() {
    if (_poison != null) throw _poison!;
  }

  T _enter<T>(T Function(_Frame) action) {
    _live();
    if (_busy) _state('Actor busy');
    _healthy();
    final previous = _current, context = _context;
    _busy = true;
    _current = this;
    _context = null;
    try {
      final result = _lib._frame(action, this);
      _healthy();
      return result;
    } finally {
      // A cancelled write never reaches commit. Release its state on the
      // owning isolate rather than registering a native drop trampoline.
      for (final change in _prepared.values) {
        change.release();
      }
      _prepared.clear();
      _current = previous;
      _context = context;
      _busy = false;
    }
  }

  @override
  void dispose() {
    if (isDisposed) return;
    if (_busy) _state('Actor busy');
    super.dispose();
    _driver.stop();
    for (final worker in _pending.toList()) {
      worker.close();
    }
    for (final payload in _payloads.values) {
      _loans[payload] = null;
    }
    _payloads.clear();
    _data = null;
  }

  Object? get actorData {
    _live();
    return _data;
  }

  set actorData(Object? value) => _enter((f) {
    final id = _userdata(value);
    f.check(_api.runtimeSetActorData(_ptr, id, nullptr, f.error));
    _data = value;
    _dataId = id;
  });

  KagariEntry runEntry({KagariCancel? cancel}) => _enter((f) {
    final flag = f.alloc<Bool>(sizeOf<Bool>());
    f.check(
      _api.runtimeRunEntry(_ptr, f.token(cancel), f.value, flag, f.error),
    );
    return KagariEntry(f.result<Object?>(f.value.ref), flag.value);
  });
  T call<T>(
    KagariFunc fn, {
    List<Object?> args = const [],
    KagariCancel? cancel,
  }) => _enter((f) {
    final func = f.pin(fn), token = f.token(cancel);
    final params = fn.signature.params;
    final values = f.arguments(args, params);
    f.check(
      _api.runtimeCall(
        _ptr,
        func,
        values,
        params.length,
        token,
        f.value,
        f.error,
      ),
    );
    return f.result<T>(f.value.ref);
  });
  T callCallback<T>(
    KagariCallbackRoot callback, {
    List<Object?> args = const [],
    KagariSignature? signature,
    KagariCancel? cancel,
  }) => _enter((f) {
    final handle = callback._encode(f), token = f.token(cancel);
    final params =
        (signature ?? callback.signature)?.params ?? const <KagariType>[];
    final values = f.arguments(args, params);
    f.check(
      _api.runtimeCallCallback(
        _ptr,
        handle,
        values,
        params.length,
        token,
        f.value,
        f.error,
      ),
    );
    return f.result<T>(f.value.ref);
  });
  KagariRoot newString(String text) => _enter((f) => _string(f, text, null));
  KagariRoot _string(_Frame f, String text, KagariContext? ctx) {
    final input = f.text(text);
    f.check(
      ctx == null
          ? _api.stringNew(_ptr, input, f.root, f.error)
          : _api.ctxStringNew(ctx._ptr, input, f.root, f.error),
    );
    return KagariRoot._(this, c.VAL_ROOT, f.root.ref, ctx);
  }

  String copyString(KagariRoot root) =>
      _enter((f) => _copyString(f, root, null));
  String _copyString(_Frame f, KagariRoot root, KagariContext? ctx) {
    final out = f.out<c.KagariBytes>(), handle = root._encode(f, ctx);
    f.check(
      ctx == null
          ? _api.stringCopy(_ptr, handle, out, f.error)
          : _api.ctxStringCopy(ctx._ptr, handle, out, f.error),
    );
    return _decode(f.takeBytes(out.value));
  }

  T getStructField<T>(KagariRoot root, String name) => _enter((f) {
    f.check(
      _api.structGetField(
        _ptr,
        root._encode(f),
        f.text(name),
        f.value,
        f.error,
      ),
    );
    return f.result<T>(f.value.ref);
  });

  Pointer<Void> _lend(KagariHostType type, Object payload) {
    if (type._accepts?.call(payload) != true)
      _invalid('Wrong Host payload type');
    try {
      if (_loans[payload]?.target != null) _state('Payload already lent');
    } on ArgumentError {
      _invalid('Host receivers require a Dart object with identity');
    }
    final id = _userdata(payload);
    _payloads[id.address] = payload;
    _loans[payload] = WeakReference(this);
    return id;
  }

  void _release(int id) {
    _loans[_payloads.remove(id)!] = null;
  }

  KagariRegisteredHost registerHost(KagariHostType type, Object payload) =>
      _enter((f) {
        final ty = f.pin(type), out = f.out<c.KagariRegisteredHost>();
        final id = _lend(type, payload);
        try {
          f.check(
            _api.runtimeRegisterHost(_ptr, ty, id, nullptr, out, f.error),
          );
        } catch (_) {
          _release(id.address);
          rethrow;
        }
        return KagariRegisteredHost._(_lib, out.value, id.address);
      });
  KagariRoot rootHost(KagariRegisteredHost registration) => _enter((f) {
    f.check(_api.runtimeRootHost(_ptr, f.pin(registration), f.root, f.error));
    return KagariRoot._(this, c.VAL_HOST_OBJ, f.root.ref);
  });
  void removeHost(KagariRegisteredHost registration) => _enter((f) {
    f.check(_api.runtimeRemoveHost(_ptr, f.pin(registration), f.error));
    _release(registration._id);
  });
  T callScoped<T>(
    KagariFunc fn,
    KagariHostType type,
    Object payload, {
    List<Object?> args = const [],
    KagariCancel? cancel,
  }) => _enter((f) {
    final func = f.pin(fn), ty = f.pin(type), token = f.token(cancel);
    final params = fn.signature.params;
    final values = f.arguments(args, params, skip: 1);
    final id = _lend(type, payload);
    try {
      f.check(
        _api.runtimeCallScoped(
          _ptr,
          func,
          ty,
          id,
          values,
          params.length - 1,
          token,
          f.value,
          f.error,
        ),
      );
      return f.result<T>(f.value.ref);
    } finally {
      _release(id.address);
    }
  });
}

/// Only the currently executing sync provider may use this context.
final class KagariContext {
  final KagariRuntime _actor;
  final Pointer<c.KagariNativeCtx> _ptr;
  bool _active = true;
  KagariContext._(this._actor, this._ptr);
  void _live() {
    if (!_active || _current != _actor || _context != this)
      _state('Expired or suspended context');
    _actor._healthy();
  }

  T _frame<T>(T Function(_Frame) run) {
    _live();
    return _actor._lib._frame(run, _actor);
  }

  Object? get actorData {
    _live();
    if (_actor._api.ctxActorData(_ptr) != _actor._dataId)
      _state('Foreign actor data');
    return _actor._data;
  }

  bool get isCancelled {
    _live();
    return _actor._api.ctxIsCancelled(_ptr);
  }

  void setError(String message) =>
      _frame((f) => f.check(f.api.ctxSetError(_ptr, f.text(message))));
  KagariRoot newString(String text) =>
      _frame((f) => _actor._string(f, text, this));
  String copyString(KagariRoot root) =>
      _frame((f) => _actor._copyString(f, root, this));
  R retain<R extends KagariRoot>(R root) => _frame((f) {
    f.check(f.api.ctxRootRetain(_ptr, root._encode(f, this), f.root, f.error));
    return root._owned(f.root.ref) as R;
  });
  T callCallback<T>(
    KagariCallbackRoot callback, {
    List<Object?> args = const [],
    KagariSignature? signature,
  }) => _frame((f) {
    final params =
        (signature ?? callback.signature)?.params ?? const <KagariType>[];
    final values = f.arguments(args, params, ctx: this);
    final root = callback._encode(f, this);
    _context = null;
    try {
      f.check(
        f.api.ctxCallCallback(
          _ptr,
          root,
          values,
          params.length,
          f.value,
          f.error,
        ),
      );
    } finally {
      _context = this;
    }
    return f.result<T>(f.value.ref, ctx: this);
  });
}
