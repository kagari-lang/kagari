part of '../kagari.dart';

enum KagariErrorKind {
  invalidArgument(c.ERR_INVALID_ARGUMENT),
  invalidState(c.ERR_INVALID_STATE),
  config(c.ERR_CONFIG),
  compile(c.ERR_COMPILE),
  verify(c.ERR_VERIFY),
  link(c.ERR_LINK),
  bind(c.ERR_BIND),
  reloadConflict(c.ERR_RELOAD_CONFLICT),
  runtimeFault(c.ERR_RUNTIME_FAULT),
  cancelled(c.ERR_CANCELLED),
  hostCallback(c.ERR_HOST_CALLBACK),
  unsupported(c.ERR_UNSUPPORTED),
  panic(c.ERR_PANIC);

  final int status;
  const KagariErrorKind(this.status);
}

final class KagariException implements Exception {
  final KagariErrorKind kind;
  final String message, code, location, conversionStage, backtrace;
  const KagariException(
    this.kind,
    this.message, {
    this.code = '',
    this.location = '',
    this.conversionStage = '',
    this.backtrace = '',
  });
  @override
  String toString() =>
      'Kagari ${kind.name}: $message${location.isEmpty ? '' : ' at $location'}';
}

Never _state(String message) =>
    throw KagariException(KagariErrorKind.invalidState, message);
Never _invalid(String message) =>
    throw KagariException(KagariErrorKind.invalidArgument, message);

final class KagariLibrary {
  static const source = c.CAP_SOURCE,
      jit = c.CAP_JIT,
      stdlib = c.CAP_STDLIB,
      cancellation = c.CAP_CANCELLATION;
  static final KagariLibrary instance = KagariLibrary.open();
  final c.Api _api;
  int get abiVersion => _api.abiVersion();
  int get capabilities => _api.capabilities();
  bool has(int mask) => capabilities & mask == mask;

  factory KagariLibrary.open([String? path]) {
    path ??= Platform.environment['KAGARI_CAPI_LIB'];
    final lib = path != null && path.isNotEmpty
        ? DynamicLibrary.open(path)
        : Platform.isIOS
        ? DynamicLibrary.process()
        : DynamicLibrary.open(
            Platform.isWindows
                ? 'kagari_capi.dll'
                : Platform.isMacOS
                ? 'libkagari_capi.dylib'
                : 'libkagari_capi.so',
          );
    return KagariLibrary._(c.Api(lib));
  }

  KagariLibrary._(this._api) {
    if (sizeOf<IntPtr>() != 8 || abiVersion != c.CAPI_ABI_VERSION)
      throw UnsupportedError(
        'Kagari requires 64-bit ABI ${c.CAPI_ABI_VERSION}',
      );
    _api.verifySymbols();
  }

  T _frame<T>(T Function(_Frame) run, [KagariRuntime? actor]) {
    final f = _Frame(this, actor);
    try {
      return run(f);
    } finally {
      f.close();
    }
  }
}

abstract interface class KagariResource implements Finalizable {
  void dispose();
  bool get isDisposed;
}

extension KagariUse<R extends KagariResource> on R {
  /// Dispose on return, throw, or completion of the returned Future.
  T use<T>(T Function(R) body) {
    var deferred = false;
    try {
      final result = body(this);
      if (result is Future) {
        final scoped = result.whenComplete(dispose) as T;
        deferred = true;
        return scoped;
      }
      return result;
    } finally {
      if (!deferred) dispose();
    }
  }

  Future<T> useAsync<T>(Future<T> Function(R) body) async {
    try {
      return await body(this);
    } finally {
      dispose();
    }
  }
}

// The installation, not the builder, owns member trampolines. The C side
// receives no isolate-local destructors, even for abandoned handles.
final class _Providers {
  static final forgotten = Finalizer<_Providers>((p) => p.release());
  final _close = <void Function()>[];
  final hostChecks = <String, bool Function(Object)>{};
  int owners = 1;

  Pointer<NativeFunction<T>> keep<T extends Function>(NativeCallable<T> fn) {
    fn.keepIsolateAlive = false;
    _close.add(fn.close);
    return fn.nativeFunction;
  }

  void release() {
    if (--owners != 0) return;
    for (final close in _close) {
      close();
    }
    _close.clear();
    hostChecks.clear();
  }
}

final _finalizers = <Pointer<NativeFinalizerFunction>, NativeFinalizer>{};

abstract base class _Handle<N extends NativeType> implements KagariResource {
  final KagariLibrary _lib;
  c.Api get _api => _lib._api;
  final Pointer<N> _ptr;
  final _Providers? _installation;
  final NativeFinalizer _finalizer;
  final void Function(Pointer<Void>) _free;
  int _pins = 0;
  bool _closed = false;
  @override
  bool get isDisposed => _closed;

  _Handle(
    KagariLibrary lib,
    Pointer<N> ptr,
    String destructor, [
    _Providers? providers,
  ]) : this._(
         lib,
         ptr,
         lib._api.library.lookup<NativeFinalizerFunction>('kagari_$destructor'),
         providers,
       );

  _Handle._(
    this._lib,
    this._ptr,
    Pointer<NativeFinalizerFunction> free,
    this._installation,
  ) : _finalizer = _finalizers.putIfAbsent(free, () => NativeFinalizer(free)),
      _free = free.asFunction() {
    if (_ptr == nullptr) _state('Native $runtimeType creation failed');
    _finalizer.attach(this, _ptr.cast(), detach: this);
    final providers = _installation;
    if (providers != null) {
      providers.owners++;
      _Providers.forgotten.attach(this, providers, detach: this);
    }
  }

  void _live() {
    if (_closed) _state('Disposed $runtimeType');
  }

  Pointer<N> _consume() {
    _live();
    if (_pins != 0) _state('$runtimeType in use');
    _closed = true;
    _finalizer.detach(this);
    return _ptr;
  }

  @override
  void dispose() {
    if (_closed) return;
    final ptr = _consume();
    _free(ptr.cast());
    if (_installation != null) {
      _Providers.forgotten.detach(this);
      _installation.release();
    }
  }
}

// Allocate only scratch buffers here. C-owned values always use Kagari frees.
final _crt = Platform.isWindows
    ? DynamicLibrary.open('ucrtbase.dll')
    : DynamicLibrary.process();
final _calloc = _crt
    .lookupFunction<
      Pointer<Void> Function(Size, Size),
      Pointer<Void> Function(int, int)
    >('calloc');
final _free = _crt
    .lookupFunction<Void Function(Pointer<Void>), void Function(Pointer<Void>)>(
      'free',
    );

Uint8List _copy(c.KagariSlice s) =>
    s.len == 0 ? Uint8List(0) : Uint8List.fromList(s.ptr.asTypedList(s.len));
// An ABI string is not a file. A leading U+FEFF is data, not a BOM.
String _decode(Uint8List bytes) {
  final text = utf8.decode(bytes);
  return bytes.length >= 3 &&
          bytes[0] == 0xef &&
          bytes[1] == 0xbb &&
          bytes[2] == 0xbf
      ? '\ufeff$text'
      : text;
}

String _text(c.KagariSlice s) => _decode(_copy(s));

final class _Frame {
  final KagariLibrary lib;
  final KagariRuntime? actor;
  c.Api get api => lib._api;
  final _storage = <Pointer<Void>>[];
  final _pins = <_Handle>[];
  final _temps = <KagariRoot>[];
  late final error = out<c.KagariError>();
  late final value = alloc<c.KagariVal>(sizeOf<c.KagariVal>());
  late final root = alloc<c.KagariRoot>(sizeOf<c.KagariRoot>());
  _Frame(this.lib, this.actor);

  Pointer<T> alloc<T extends NativeType>(int size, [int count = 1]) {
    if (count == 0) return nullptr;
    final ptr = _calloc(count, size);
    if (ptr == nullptr) throw OutOfMemoryError();
    _storage.add(ptr);
    return ptr.cast();
  }

  Pointer<Pointer<T>> out<T extends NativeType>() => alloc(sizeOf<IntPtr>());
  Pointer<T> pin<T extends NativeType>(_Handle<T> h) {
    if (h._lib._api.library != api.library) _state('Foreign Kagari library');
    h._live();
    _pins.add(h);
    h._pins++;
    return h._ptr;
  }

  Pointer<c.KagariCancel> token(KagariCancel? cancel) =>
      cancel == null ? nullptr : pin(cancel);
  c.KagariSlice sourceInput(String value) {
    if (!lib.has(KagariLibrary.source)) {
      throw const KagariException(
        KagariErrorKind.unsupported,
        'This library was built without source support',
      );
    }
    return text(value);
  }

  c.KagariSlice text(String str) {
    if (str.runes.any((v) => v >= 0xd800 && v <= 0xdfff))
      _invalid('Unpaired surrogate');
    return bytes(utf8.encode(str));
  }

  c.KagariSlice bytes(Uint8List bytes) {
    final data = alloc<Uint8>(1, bytes.length);
    if (bytes.isNotEmpty) data.asTypedList(bytes.length).setAll(0, bytes);
    return alloc<c.KagariSlice>(sizeOf<c.KagariSlice>()).ref
      ..ptr = data
      ..len = bytes.length;
  }

  Uint8List takeBytes(Pointer<c.KagariBytes> bytes) {
    try {
      return _copy(api.bytesSlice(bytes));
    } finally {
      api.bytesFree(bytes);
    }
  }

  void check(int status) {
    if (status == c.OK) {
      actor?._healthy();
      return;
    }
    final e = error.value;
    error.value = nullptr;
    try {
      final code = e == nullptr ? status : api.errorKind(e);
      final kind = KagariErrorKind.values.singleWhere((k) => k.status == code);
      final failure = e == nullptr
          ? KagariException(kind, 'Native status $status')
          : KagariException(
              kind,
              _text(api.errorMessage(e)),
              code: _text(api.errorCode(e)),
              location: _text(api.errorLocation(e)),
              conversionStage: _text(api.errorConversionStage(e)),
              backtrace: _text(api.errorBacktrace(e)),
            );
      if (kind == KagariErrorKind.panic) actor?._poison = failure;
      throw failure;
    } finally {
      if (e != nullptr) api.errorFree(e);
    }
  }

  void close() {
    try {
      for (final temp in _temps) {
        temp._drop(this);
      }
    } finally {
      for (final h in _pins) {
        h._pins--;
      }
      for (final p in _storage) {
        _free(p);
      }
    }
  }
}
