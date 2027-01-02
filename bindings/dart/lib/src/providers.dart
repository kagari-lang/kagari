part of '../kagari.dart';

typedef KagariProvider = Object? Function(KagariContext, List<Object?>);
typedef KagariPendingProvider = FutureOr<Object?> Function(
  List<Object?>,
  KagariProducerCancel,
);
typedef _Install = void Function(
  _Frame,
  Pointer<c.KagariModuleBuilder>,
  _Providers,
);

String _message(Object e) {
  try {
    return utf8.decode(utf8.encode(e.toString()));
  } catch (_) {
    return 'Dart provider failed';
  }
}

final class KagariModuleBuilder {
  final String _path;
  final _members = <_Install>[];
  KagariModuleBuilder._(this._path);
  void fn(
    String name,
    KagariSignature signature,
    KagariProvider invoke, {
    List<KagariSignature> callbacks = const [],
  }) {
    _members.add(
      _Function(
        name,
        signature,
        List.unmodifiable(callbacks),
        sync: invoke,
      ).install,
    );
  }

  /// The producer gets detached inputs and a read-only cancellation view.
  void pendingFn(
    String name,
    KagariSignature signature,
    KagariPendingProvider invoke,
  ) {
    _members.add(_Function(name, signature, const [], pending: invoke).install);
  }

  /// Manual alternative. Retain the endpoint before returning to reply later.
  void pendingWithCompleter(
    String name,
    KagariSignature signature,
    void Function(List<Object?>, KagariCompleter) start,
  ) {
    _members.add(_Function(name, signature, const [], start: start).install);
  }

  void hostType<T extends Object>(
    String name,
    void Function(KagariHostBuilder<T>) configure,
  ) {
    final h = KagariHostBuilder<T>._(_path, name);
    configure(h);
    _members.add(h._install);
  }

  void _install(
    _Frame f,
    Pointer<c.KagariEngineBuilder> b,
    _Providers providers,
  ) {
    final module = f.api.moduleBuilderNew(f.text(_path));
    if (module == nullptr) _state('Module creation failed');
    var consumed = false;
    try {
      for (final member in _members) {
        member(f, module, providers);
      }
      consumed = true;
      f.check(f.api.engineBuilderAddModule(b, module, f.error));
    } finally {
      if (!consumed) f.api.moduleBuilderFree(module);
    }
  }
}

final class _Function {
  final String name;
  final KagariSignature signature;
  final List<KagariSignature> callbacks;
  final KagariProvider? sync;
  final KagariPendingProvider? pending;
  final void Function(List<Object?>, KagariCompleter)? start;
  _Function(
    this.name,
    this.signature,
    this.callbacks, {
    this.sync,
    this.pending,
    this.start,
  });

  void install(
    _Frame f,
    Pointer<c.KagariModuleBuilder> module,
    _Providers providers,
  ) {
    final desc = f.alloc<c.KagariFnDesc>(sizeOf<c.KagariFnDesc>());
    final sigs = f.alloc<c.KagariSignatureDesc>(
      sizeOf<c.KagariSignatureDesc>(),
      callbacks.length,
    );
    for (var i = 0; i < callbacks.length; i++) {
      callbacks[i]._write(f, sigs[i]);
    }
    desc.ref
      ..name = f.text(name)
      ..effects = c.EFFECT_CONTEXT
      ..callbacks = sigs
      ..callbackCount = callbacks.length;
    signature._write(f, desc.ref.signature);
    if (sync != null) {
      final fn = NativeCallable<c.KagariHostFn>.isolateLocal(
        _invoke,
        exceptionalReturn: c.ERR_HOST_CALLBACK,
      );
      f.check(
        f.api.moduleAddFn(
          module,
          desc,
          providers.keep(fn),
          nullptr,
          nullptr,
          f.error,
        ),
      );
    } else {
      final fn = NativeCallable<c.KagariAsyncHostFn>.isolateLocal(
        _start,
        exceptionalReturn: c.ERR_HOST_CALLBACK,
      );
      f.check(
        f.api.moduleAddPendingFn(
          module,
          desc,
          providers.keep(fn),
          nullptr,
          nullptr,
          f.error,
        ),
      );
    }
  }

  int _invoke(
    Pointer<Void> _,
    Pointer<c.KagariNativeCtx> ptr,
    Pointer<c.KagariVal> args,
    int count,
    Pointer<c.KagariVal> out,
    Pointer<Pointer<c.KagariError>> error,
  ) {
    final previous = _context;
    final ctx = KagariContext._(_current!, ptr);
    _context = ctx;
    try {
      return ctx._frame((f) {
        var index = 0;
        final values = List<Object?>.generate(
          count,
          (i) => f.result<Object?>(
            args[i],
            ctx: ctx,
            callback: args[i].tag == c.VAL_CALLBACK ? callbacks[index++] : null,
          ),
        );
        final result = sync!(ctx, values);
        f.write(out.ref, signature.ret, result, ctx);
        return c.OK;
      });
    } catch (e) {
      try {
        ctx.setError(_message(e));
      } catch (_) {}
      return c.ERR_HOST_CALLBACK;
    } finally {
      ctx._active = false;
      _context = previous;
    }
  }

  int _start(
    Pointer<Void> _,
    Pointer<c.KagariVal> args,
    int count,
    Pointer<c.KagariCancel> cancel,
    Pointer<c.KagariCompleter> endpoint,
    Pointer<Pointer<c.KagariError>> error,
  ) {
    try {
      final snapshot = List<Object?>.generate(
        count,
        (i) => _readScalar(args[i]),
      );
      final actor = _current!;
      actor._healthy();
      final worker = KagariCompleter._retain(
        actor._lib,
        endpoint,
        cancel,
        signature.ret,
      );
      if (pending != null) {
        _Pending(actor, worker).run(pending!, snapshot);
      } else {
        try {
          start!(snapshot, worker);
        } catch (e) {
          worker.reject(_message(e));
        } finally {
          worker.dispose();
        }
      }
      return c.OK;
    } catch (_) {
      return c.ERR_HOST_CALLBACK;
    }
  }
}

enum HostAccess { shared, unique }

final class _Change {
  final Object state;
  final void Function()? _drop;
  _Change(this.state, this._drop);
  void release() {
    try {
      _drop?.call();
    } catch (_) {
      /* Cleanup cannot unwind through native code. */
    }
  }
}

/// Getters, preparation and shared methods must not mutate the receiver.
/// Commit and simple setters must not fail: a throw poisons the actor.
final class KagariHostBuilder<T extends Object> {
  final String _module, _name;
  KagariHostBuilder._(this._module, this._name);
  final _fields = <void Function(_Frame, c.KagariFieldDesc, _Providers)>[];
  final _methods = <_Install>[];

  void field<V extends Object>(
    String name,
    KagariType type, {
    required V Function(T) get,
    void Function(T, V)? set,
  }) {
    if (set == null) {
      _fields.add(_Field<T, V, V>(name, type, get).install);
    } else {
      preparedField<V, V>(
        name,
        type,
        get: get,
        prepare: (_, v) => v,
        commit: set,
      );
    }
  }

  void preparedField<V extends Object, S extends Object>(
    String name,
    KagariType type, {
    required V Function(T) get,
    required S Function(T, V) prepare,
    required void Function(T, S) commit,
    void Function(S)? drop,
  }) {
    _fields.add(
      _Field<T, V, S>(name, type, get, prepare, commit, drop).install,
    );
  }

  void method(
    String name,
    KagariSignature signature,
    Object? Function(T, List<Object?>) invoke, {
    HostAccess access = HostAccess.shared,
  }) {
    _methods.add(_Method<T>(_name, name, signature, access, invoke).install);
  }

  void _install(
    _Frame f,
    Pointer<c.KagariModuleBuilder> module,
    _Providers providers,
  ) {
    final fields = f.alloc<c.KagariFieldDesc>(
      sizeOf<c.KagariFieldDesc>(),
      _fields.length,
    );
    for (var i = 0; i < _fields.length; i++) {
      _fields[i](f, fields[i], providers);
    }
    final desc = f.alloc<c.KagariHostTypeDesc>(sizeOf<c.KagariHostTypeDesc>());
    desc.ref
      ..name = f.text(_name)
      ..fields = fields
      ..fieldCount = _fields.length;
    f.check(f.api.moduleAddHostType(module, desc, f.error));
    providers.hostChecks['$_module::$_name'] = (obj) => obj is T;
    for (final method in _methods) {
      method(f, module, providers);
    }
  }
}

T _receiver<T>(Pointer<Void> ptr) {
  final actor = _current!;
  actor._healthy();
  return actor._payloads[ptr.address] as T;
}

final class _Field<T, V, S extends Object> {
  final String name;
  final KagariType type;
  final V Function(T) get;
  final S Function(T, V)? prepare;
  final void Function(T, S)? commit;
  final void Function(S)? drop;
  _Field(
    this.name,
    this.type,
    this.get, [
    this.prepare,
    this.commit,
    this.drop,
  ]);
  void install(_Frame f, c.KagariFieldDesc d, _Providers providers) {
    d
      ..name = f.text(name)
      ..valueType = type._code
      ..get = providers.keep(
        NativeCallable<c.KagariHostGetFn>.isolateLocal(
          _read,
          exceptionalReturn: c.ERR_HOST_CALLBACK,
        ),
      );
    if (prepare != null) {
      d.prepare = providers.keep(
        NativeCallable<c.KagariHostPrepareFn>.isolateLocal(
          _prepare,
          exceptionalReturn: c.ERR_HOST_CALLBACK,
        ),
      );
      d.commit = providers.keep(
        NativeCallable<c.KagariHostCommitFn>.isolateLocal(_commit),
      );
    }
  }

  int _read(Pointer<Void> ptr, Pointer<c.KagariVal> out) {
    try {
      _writeScalar(out.ref, type, get(_receiver<T>(ptr)));
      return c.OK;
    } catch (_) {
      return c.ERR_HOST_CALLBACK;
    }
  }

  int _prepare(
    Pointer<Void> ptr,
    c.KagariVal value,
    Pointer<Pointer<Void>> out,
  ) {
    try {
      final change = prepare!(_receiver<T>(ptr), _readScalar(value) as V);
      final id = _userdata(change);
      _current!._prepared[id.address] = _Change(
        change,
        () => drop?.call(change),
      );
      out.value = id;
      return c.OK;
    } catch (_) {
      return c.ERR_HOST_CALLBACK;
    }
  }

  void _commit(Pointer<Void> ptr, Pointer<Void> state) {
    try {
      commit!(
        _receiver<T>(ptr),
        _current!._prepared[state.address]!.state as S,
      );
    } catch (_) {
      _current?._poison = const KagariException(
        KagariErrorKind.hostCallback,
        'Infallible Host commit threw',
      );
    } finally {
      _current?._prepared.remove(state.address)?.release();
    }
  }
}

final class _Method<T> {
  final String receiver, name;
  final KagariSignature signature;
  final HostAccess access;
  final Object? Function(T, List<Object?>) invoke;
  _Method(this.receiver, this.name, this.signature, this.access, this.invoke);
  void install(
    _Frame f,
    Pointer<c.KagariModuleBuilder> module,
    _Providers providers,
  ) {
    final desc = f.alloc<c.KagariHostMethodDesc>(
      sizeOf<c.KagariHostMethodDesc>(),
    );
    desc.ref
      ..receiver = f.text(receiver)
      ..name = f.text(name)
      ..access = access == HostAccess.shared ? c.HOST_SHARED : c.HOST_UNIQUE
      ..invoke = providers.keep(
        NativeCallable<c.KagariHostMethodFn>.isolateLocal(
          _call,
          exceptionalReturn: c.ERR_HOST_CALLBACK,
        ),
      );
    signature._write(f, desc.ref.signature);
    f.check(f.api.moduleAddHostMethod(module, desc, f.error));
  }

  int _call(
    Pointer<Void> ptr,
    Pointer<c.KagariVal> args,
    int count,
    Pointer<c.KagariVal> out,
  ) {
    try {
      final result = invoke(
        _receiver<T>(ptr),
        List<Object?>.generate(count, (i) => _readScalar(args[i])),
      );
      _writeScalar(out.ref, signature.ret, result);
      return c.OK;
    } catch (_) {
      return c.ERR_HOST_CALLBACK;
    }
  }
}
