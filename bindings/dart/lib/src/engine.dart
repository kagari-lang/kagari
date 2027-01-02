part of '../kagari.dart';

enum KagariJitMode {
  off(c.JIT_OFF),
  eager(c.JIT_EAGER),
  tiered(c.JIT_TIERED);

  const KagariJitMode(this._code);
  final int _code;
}

abstract final class KagariStd {
  static const all = c.STD_ALL,
      collections = c.STD_COLLECTIONS,
      math = c.STD_MATH,
      random = c.STD_RANDOM,
      json = c.STD_JSON,
      io = c.STD_IO,
      debug = c.STD_DEBUG;
}

final class KagariLimits {
  final int maxStackBytes, maxHeapBytes;
  const KagariLimits({required this.maxStackBytes, required this.maxHeapBytes});
  Pointer<c.KagariRuntimeLimits> _encode(_Frame f) {
    if (maxStackBytes < 0 || maxHeapBytes < 0)
      _invalid('Negative runtime limit');
    final p = f.alloc<c.KagariRuntimeLimits>(sizeOf<c.KagariRuntimeLimits>());
    p.ref
      ..maxStackBytes = maxStackBytes
      ..maxHeapBytes = maxHeapBytes;
    return p;
  }
}

final class ModuleIdentity {
  final String packageId;
  final List<String> segments;
  ModuleIdentity(this.packageId, [List<String> segments = const []])
    : segments = List.unmodifiable(segments);
}

enum KagariCall {
  sync(c.CALL_SYNC),
  scoped(c.CALL_SCOPED),
  async(c.CALL_ASYNC);

  const KagariCall(this._code);
  final int _code;
}

final class KagariSignature {
  final List<KagariType> params;
  final KagariType ret;
  KagariSignature(List<KagariType> params, this.ret)
    : params = List.unmodifiable(params);
  void _write(_Frame f, c.KagariSignatureDesc dest) {
    final p = f.alloc<Uint32>(sizeOf<Uint32>(), params.length);
    for (var i = 0; i < params.length; i++) {
      p[i] = params[i]._code;
    }
    dest
      ..params = p
      ..paramCount = params.length
      ..returnType = ret._code;
  }
}

final class KagariEngineBuilder {
  KagariEngineBuilder._();
  KagariJitMode jit = KagariJitMode.off;
  int std = 0;
  KagariLimits? limits;
  bool requirePatchSupport = false;
  final _modules = <KagariModuleBuilder>[];
  void module(String path, void Function(KagariModuleBuilder) configure) {
    final m = KagariModuleBuilder._(path);
    configure(m);
    _modules.add(m);
  }

  KagariEngine _build(_Frame f) {
    if (std < 0 || std > 0xffffffff) _invalid('Invalid Std mask');
    if (Platform.isIOS && jit != KagariJitMode.off)
      throw const KagariException(
        KagariErrorKind.unsupported,
        'JIT unavailable on iOS',
      );
    final api = f.api, providers = _Providers();
    final b = api.engineBuilderNew();
    if (b == nullptr) _state('Engine builder creation failed');
    var consumed = false;
    try {
      f.check(api.engineBuilderSetJit(b, jit._code, f.error));
      f.check(api.engineBuilderEnableStd(b, std, f.error));
      if (limits != null)
        f.check(api.engineBuilderSetLimits(b, limits!._encode(f), f.error));
      f.check(
        api.engineBuilderRequirePatchSupport(b, requirePatchSupport, f.error),
      );
      for (final m in _modules) {
        m._install(f, b, providers);
      }
      final out = f.out<c.KagariEngine>();
      consumed = true;
      f.check(api.engineBuild(b, out, f.error));
      return KagariEngine._(f.lib, out.value, providers);
    } finally {
      if (!consumed) api.engineBuilderFree(b);
      providers.release();
    }
  }
}

final class KagariEngine extends _Handle<c.KagariEngine> {
  KagariEngine._(
    KagariLibrary lib,
    Pointer<c.KagariEngine> ptr,
    _Providers providers,
  ) : super(lib, ptr, 'engine_free', providers);
  factory KagariEngine.build(
    void Function(KagariEngineBuilder) configure, {
    KagariLibrary? library,
  }) {
    final b = KagariEngineBuilder._();
    configure(b);
    return (library ?? KagariLibrary.instance)._frame(b._build);
  }
  KagariEngine clone() => _lib._frame(
    (f) => KagariEngine._(_lib, _api.engineClone(f.pin(this)), _installation!),
  );
  void exportDeclarations(String path) => _lib._frame(
    (f) => f.check(
      _api.engineExportDeclarations(f.pin(this), f.sourceInput(path), f.error),
    ),
  );

  KagariProgram _load(
    int Function(_Frame, Pointer<Pointer<c.KagariSharedProgram>>) load,
  ) => _lib._frame((f) {
    final out = f.out<c.KagariSharedProgram>();
    f.check(load(f, out));
    return KagariProgram._(_lib, out.value, _installation!);
  });
  KagariProgram compileSource(String source, {KagariCancel? cancel}) => _load(
    (f, out) => _api.engineCompileSource(
      f.pin(this),
      f.sourceInput(source),
      f.token(cancel),
      out,
      f.error,
    ),
  );
  KagariProgram compileFile(String path, {KagariCancel? cancel}) => _load(
    (f, out) => _api.engineCompileFile(
      f.pin(this),
      f.sourceInput(path),
      f.token(cancel),
      out,
      f.error,
    ),
  );
  KagariProgram loadBytes(Uint8List bytes, {KagariCancel? cancel}) => _load(
    (f, out) => _api.engineLoadBytes(
      f.pin(this),
      f.bytes(bytes),
      f.token(cancel),
      out,
      f.error,
    ),
  );
  KagariProgram loadPackage(
    Uint8List root,
    List<Uint8List> companions, {
    KagariCancel? cancel,
  }) => _load((f, out) {
    final items = List<Uint8List>.of(companions);
    final slices = f.alloc<c.KagariSlice>(
      sizeOf<c.KagariSlice>(),
      items.length,
    );
    for (var i = 0; i < items.length; i++) {
      slices[i] = f.bytes(items[i]);
    }
    return _api.engineLoadPackage(
      f.pin(this),
      f.bytes(root),
      slices,
      items.length,
      f.token(cancel),
      out,
      f.error,
    );
  });
}

final class KagariProgram extends _Handle<c.KagariSharedProgram> {
  KagariProgram._(
    KagariLibrary lib,
    Pointer<c.KagariSharedProgram> ptr,
    _Providers providers,
  ) : super(lib, ptr, 'program_free', providers);
  KagariProgram clone() => _lib._frame(
    (f) =>
        KagariProgram._(_lib, _api.programClone(f.pin(this)), _installation!),
  );

  KagariRuntime createRuntime({
    KagariLimits? limits,
    bool fixed = false,
    Object? actorData,
  }) => _lib._frame((f) {
    final id = _userdata(actorData);
    final ptr = _api.programCreateRuntime(
      f.pin(this),
      limits?._encode(f) ?? nullptr,
      fixed,
      id,
      nullptr,
    );
    return KagariRuntime._(_lib, ptr, _installation!, id, actorData);
  });

  KagariFunc bind(
    String path, {
    KagariCall mode = KagariCall.sync,
    KagariSignature? signature,
  }) => _bind(path, mode, signature, false)!;
  KagariFunc? tryBind(
    String path, {
    KagariCall mode = KagariCall.sync,
    KagariSignature? signature,
  }) => _bind(path, mode, signature, true);
  KagariFunc bindAsync(String path, {KagariSignature? signature}) =>
      bind(path, mode: KagariCall.async, signature: signature);
  KagariFunc? _bind(
    String path,
    KagariCall mode,
    KagariSignature? signature,
    bool optional,
  ) => _lib._frame((f) {
    final out = f.out<c.KagariFunc>();
    final sig = signature == null
        ? nullptr.cast<c.KagariSignatureDesc>()
        : f.alloc<c.KagariSignatureDesc>(sizeOf<c.KagariSignatureDesc>());
    signature?._write(f, sig.ref);
    final bind = optional ? _api.programTryBindFunc : _api.programBindFunc;
    f.check(bind(f.pin(this), f.text(path), mode._code, sig, out, f.error));
    if (optional && out.value == nullptr) return null;
    return KagariFunc._(_lib, out.value, mode);
  });
  KagariHostType bindHostType(String path) => _lib._frame((f) {
    final out = f.out<c.KagariHostTypeId>();
    f.check(_api.programBindHostType(f.pin(this), f.text(path), out, f.error));
    return KagariHostType._(_lib, out.value, _installation!.hostChecks[path]);
  });
  void reloadSource(String source, {KagariCancel? cancel}) => _lib._frame(
    (f) => f.check(
      _api.programReloadSource(
        f.pin(this),
        f.sourceInput(source),
        f.token(cancel),
        f.error,
      ),
    ),
  );
  Uint8List? patchPredecessor() => _lib._frame((f) {
    final out = f.out<c.KagariBytes>();
    f.check(_api.programPatchPredecessor(f.pin(this), out, f.error));
    return out.value == nullptr ? null : f.takeBytes(out.value);
  });
  KagariPreparedUpdate preparePatch(
    Uint8List bytes,
    List<ModuleIdentity> owners, {
    KagariCancel? cancel,
  }) => _lib._frame((f) {
    final list = List<ModuleIdentity>.of(owners);
    final ids = f.alloc<c.KagariModuleIdentity>(
      sizeOf<c.KagariModuleIdentity>(),
      list.length,
    );
    for (var i = 0; i < list.length; i++) {
      final owner = list[i];
      final segments = f.alloc<c.KagariSlice>(
        sizeOf<c.KagariSlice>(),
        owner.segments.length,
      );
      for (var j = 0; j < owner.segments.length; j++) {
        segments[j] = f.text(owner.segments[j]);
      }
      ids[i]
        ..packageId = f.text(owner.packageId)
        ..segments = segments
        ..segmentCount = owner.segments.length;
    }
    final out = f.out<c.KagariPreparedUpdate>();
    f.check(
      _api.programPreparePatch(
        f.pin(this),
        f.bytes(bytes),
        ids,
        list.length,
        f.token(cancel),
        out,
        f.error,
      ),
    );
    return KagariPreparedUpdate._(_lib, out.value);
  });

  /// Consumes the draft even on native failure.
  void publish(KagariPreparedUpdate draft, {KagariCancel? cancel}) =>
      _lib._frame((f) {
        final token = f.token(cancel), program = f.pin(this), error = f.error;
        if (_api.library != draft._api.library) _state('Foreign draft library');
        f.check(_api.programPublish(program, draft._consume(), token, error));
      });
}

final class KagariPreparedUpdate extends _Handle<c.KagariPreparedUpdate> {
  KagariPreparedUpdate._(KagariLibrary lib, Pointer<c.KagariPreparedUpdate> ptr)
    : super(lib, ptr, 'prepared_update_free');
}

final class KagariFunc extends _Handle<c.KagariFunc> {
  final KagariCall mode;
  KagariFunc._(KagariLibrary lib, Pointer<c.KagariFunc> ptr, this.mode)
    : super(lib, ptr, 'func_free');
  late final KagariSignature _signature = KagariSignature(
    List.generate(
      _api.funcParamCount(_ptr),
      (i) => KagariType._of(_api.funcParamType(_ptr, i)),
    ),
    KagariType._of(_api.funcReturnType(_ptr)),
  );
  KagariSignature get signature {
    _live();
    return _signature;
  }
}

final class KagariHostType extends _Handle<c.KagariHostTypeId> {
  final bool Function(Object)? _accepts;
  KagariHostType._(
    KagariLibrary lib,
    Pointer<c.KagariHostTypeId> ptr,
    this._accepts,
  ) : super(lib, ptr, 'host_type_id_free');
}
