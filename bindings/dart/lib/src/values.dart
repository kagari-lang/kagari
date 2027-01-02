part of '../kagari.dart';

enum KagariType {
  unit(c.VAL_UNIT),
  boolean(c.VAL_BOOL),
  char(c.VAL_CHAR),
  i8(c.VAL_I8),
  i16(c.VAL_I16),
  i32(c.VAL_I32),
  i64(c.VAL_I64),
  u8(c.VAL_U8),
  u16(c.VAL_U16),
  u32(c.VAL_U32),
  u64(c.VAL_U64),
  f32(c.VAL_F32),
  f64(c.VAL_F64),
  string(c.TYPE_STRING),
  struct(c.TYPE_STRUCT),
  array(c.TYPE_ARRAY),
  host(c.VAL_HOST_OBJ),
  callback(c.VAL_CALLBACK);

  final int _code;
  const KagariType(this._code);
  static KagariType _of(int code) => values.singleWhere((v) => v._code == code);
  int get _tag => switch (this) {
    string || struct || array => c.VAL_ROOT,
    _ => _code,
  };
}

/// An unsigned integer, including values above Dart's signed int maximum.
final class KagariU64 {
  final BigInt value;
  KagariU64(this.value) {
    if (value.isNegative || value.bitLength > 64) _invalid('Expected u64');
  }
  KagariU64.fromBits(int bits) : value = BigInt.from(bits).toUnsigned(64);
  int get bits => value.toSigned(64).toInt();
  @override
  String toString() => value.toString();
  @override
  bool operator ==(Object other) => other is KagariU64 && other.value == value;
  @override
  int get hashCode => value.hashCode;
}

int _bits(Object? value) => switch (value) {
  KagariU64 n => n.bits,
  BigInt n => KagariU64(n).bits,
  int n when n >= 0 => n,
  _ => _invalid('Expected u64'),
};

bool _scalar(int v) => v >= 0 && v <= 0x10ffff && (v < 0xd800 || v > 0xdfff);

int _integer(KagariType type, Object? value) {
  if (type == KagariType.u64) return _bits(value);
  if (value is! int) _invalid('Expected ${type.name} integer');
  final ok = switch (type) {
    KagariType.i8 => value == value.toSigned(8),
    KagariType.i16 => value == value.toSigned(16),
    KagariType.i32 => value == value.toSigned(32),
    KagariType.i64 => true,
    KagariType.u8 => value == value.toUnsigned(8),
    KagariType.u16 => value == value.toUnsigned(16),
    KagariType.u32 => value == value.toUnsigned(32),
    _ => false,
  };
  if (!ok) _invalid('Out of range for ${type.name}');
  return value;
}

double _float(KagariType type, Object? value) {
  if (value is! double) _invalid('Expected ${type.name} double');
  if (type == KagariType.f32 &&
      value.isFinite &&
      value.abs() > 3.4028234663852886e38)
    _invalid('Out of range for f32');
  return value;
}

void _writeScalar(c.KagariVal out, KagariType type, Object? value) {
  out
    ..tag = type._code
    ..reserved = 0;
  final p = out.payload;
  switch (type) {
    case KagariType.unit:
      if (value != null) _invalid('Expected Unit (null)');
      p.u64 = 0;
    case KagariType.boolean:
      if (value is! bool) _invalid('Expected bool');
      p.u64 = value ? 1 : 0;
    case KagariType.char:
      if (value is! String ||
          value.runes.length != 1 ||
          !_scalar(value.runes.first))
        _invalid('Expected one Unicode scalar');
      p.u64 = value.runes.first;
    case KagariType.f32:
      p.f32 = _float(type, value);
    case KagariType.f64:
      p.f64 = _float(type, value);
    case KagariType.i8 || KagariType.i16 || KagariType.i32 || KagariType.i64:
      p.i64 = _integer(type, value);
    case KagariType.u8 || KagariType.u16 || KagariType.u32 || KagariType.u64:
      p.u64 = _integer(type, value);
    default:
      _invalid('Expected detached scalar');
  }
}

Object? _readScalar(c.KagariVal v) {
  final p = v.payload;
  return switch (v.tag) {
    c.VAL_UNIT => null,
    c.VAL_BOOL => switch (p.u64) {
      0 => false,
      1 => true,
      _ => _invalid('Invalid bool'),
    },
    c.VAL_CHAR =>
      _scalar(p.u64)
          ? String.fromCharCode(p.u64)
          : _invalid('Invalid Unicode scalar'),
    c.VAL_F32 => p.f32,
    c.VAL_F64 => p.f64,
    c.VAL_U64 => BigInt.from(p.u64).toUnsigned(64),
    c.VAL_I8 ||
    c.VAL_I16 ||
    c.VAL_I32 ||
    c.VAL_I64 => _integer(KagariType._of(v.tag), p.i64),
    c.VAL_U8 ||
    c.VAL_U16 ||
    c.VAL_U32 => _integer(KagariType._of(v.tag), p.u64),
    c.VAL_BYTES => _text(p.bytes),
    _ => _invalid('Not a scalar tag: ${v.tag}'),
  };
}

extension _Values on _Frame {
  void write(
    c.KagariVal out,
    KagariType type,
    Object? value, [
    KagariContext? ctx,
  ]) {
    if (type == KagariType.string && value is String) {
      final root = actor!._string(this, value, ctx);
      if (ctx == null) _temps.add(root);
      value = root;
    }
    if (value is KagariRoot) {
      if (value._tag != type._tag) _invalid('Wrong root kind for $type');
      out
        ..tag = type._tag
        ..reserved = 0;
      out.payload.root = value._encode(this, ctx);
    } else {
      _writeScalar(out, type, value);
    }
  }

  Pointer<c.KagariVal> arguments(
    List<Object?> args,
    List<KagariType> params, {
    KagariContext? ctx,
    int skip = 0,
  }) {
    if (args.length + skip != params.length)
      _invalid('Argument count mismatch');
    final ptr = alloc<c.KagariVal>(sizeOf<c.KagariVal>(), params.length - skip);
    for (var i = skip; i < params.length; i++) {
      write(ptr[i - skip], params[i], args[i - skip], ctx);
    }
    return ptr;
  }

  T result<T>(
    c.KagariVal val, {
    KagariContext? ctx,
    KagariSignature? callback,
  }) {
    final Object? obj;
    if (val.tag == c.VAL_ROOT ||
        val.tag == c.VAL_HOST_OBJ ||
        val.tag == c.VAL_CALLBACK) {
      final r = KagariRoot._(actor!, val.tag, val.payload.root, ctx, callback);
      if (T == String) {
        try {
          return actor!._copyString(this, r, ctx) as T;
        } finally {
          if (ctx == null) r._drop(this);
        }
      }
      if (r is! T) {
        if (ctx == null) r._drop(this);
        _invalid('Expected $T, got root');
      }
      obj = r;
    } else {
      final scalar = _readScalar(val);
      obj = T == KagariU64 && scalar is BigInt ? KagariU64(scalar) : scalar;
    }
    if (obj is! T) _invalid('Expected $T, got ${obj.runtimeType}');
    return obj;
  }
}

/// An owned actor lease, or a temporary valid only inside its provider context.
final class KagariRoot implements KagariResource {
  final KagariRuntime _actor;
  final int _tag, _actorId, _slot, _generation;
  final KagariContext? _ctx;
  bool _closed = false;
  factory KagariRoot._(
    KagariRuntime actor,
    int tag,
    c.KagariRoot r, [
    KagariContext? ctx,
    KagariSignature? callback,
  ]) => tag == c.VAL_CALLBACK
      ? KagariCallbackRoot._(actor, r, ctx, callback)
      : KagariRoot._lease(actor, tag, r, ctx);

  KagariRoot._lease(this._actor, this._tag, c.KagariRoot r, this._ctx)
    : _actorId = r.actorId,
      _slot = r.slot,
      _generation = r.generation;
  @override
  bool get isDisposed =>
      _closed || _actor.isDisposed || (_ctx != null && !_ctx._active);

  c.KagariRoot _encode(_Frame f, [KagariContext? ctx]) {
    if (isDisposed || _actor != f.actor || ctx != _ctx)
      _state('Foreign or expired root');
    ctx?._live();
    return f.alloc<c.KagariRoot>(sizeOf<c.KagariRoot>()).ref
      ..actorId = _actorId
      ..slot = _slot
      ..generation = _generation;
  }

  KagariRoot clone() => _actor._enter((f) {
    f.check(f.api.rootClone(_actor._ptr, _encode(f), f.root, f.error));
    return _owned(f.root.ref);
  });
  KagariRoot _owned(c.KagariRoot root) => KagariRoot._(_actor, _tag, root);

  String copyString() => _actor.copyString(this);
  T field<T>(String name) => _actor.getStructField<T>(this, name);
  void _drop(_Frame f) {
    if (_actor._poison == null)
      f.check(f.api.rootDrop(_actor._ptr, _encode(f)));
    _closed = true;
  }

  @override
  void dispose() {
    if (isDisposed) return;
    if (_ctx != null || _actor._poison != null) {
      _closed = true;
      return;
    }
    _actor._enter(_drop);
  }
}

/// A script closure. Provider arguments borrow the current context; use
/// KagariContext.retain to call one after that context returns.
final class KagariCallbackRoot extends KagariRoot {
  /// Present for callback parameters with an explicit provider descriptor.
  final KagariSignature? signature;

  KagariCallbackRoot._(
    KagariRuntime actor,
    c.KagariRoot root,
    KagariContext? ctx,
    this.signature,
  ) : super._lease(actor, c.VAL_CALLBACK, root, ctx);

  @override
  KagariCallbackRoot _owned(c.KagariRoot root) =>
      KagariCallbackRoot._(_actor, root, null, signature);

  @override
  KagariCallbackRoot clone() => super.clone() as KagariCallbackRoot;
}
