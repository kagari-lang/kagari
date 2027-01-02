part of '../kagari.dart';

/// Revocable numeric loan. Never exposes a native view, including via copies.
final class KagariSlice {
  final KagariType kind;
  final bool writable;
  final int _length;
  final Pointer<Void> _ptr;
  bool _active = true;
  KagariSlice._(this.kind, this.writable, this._length, this._ptr);
  int get length {
    if (!_active) throw StateError('Slice expired');
    return _length;
  }

  Object operator [](int i) {
    RangeError.checkValidIndex(i, this, 'index', length);
    return switch (kind) {
      KagariType.i8 => _ptr.cast<Int8>()[i],
      KagariType.i16 => _ptr.cast<Int16>()[i],
      KagariType.i32 => _ptr.cast<Int32>()[i],
      KagariType.i64 => _ptr.cast<Int64>()[i],
      KagariType.u8 => _ptr.cast<Uint8>()[i],
      KagariType.u16 => _ptr.cast<Uint16>()[i],
      KagariType.u32 => _ptr.cast<Uint32>()[i],
      KagariType.u64 => BigInt.from(_ptr.cast<Uint64>()[i]).toUnsigned(64),
      KagariType.f32 => _ptr.cast<Float>()[i],
      KagariType.f64 => _ptr.cast<Double>()[i],
      _ => _invalid('Non-numeric slice'),
    };
  }

  void operator []=(int i, Object value) {
    RangeError.checkValidIndex(i, this, 'index', length);
    if (!writable) _state('Readonly slice');
    switch (kind) {
      case KagariType.i8:
        _ptr.cast<Int8>()[i] = _integer(kind, value);
      case KagariType.i16:
        _ptr.cast<Int16>()[i] = _integer(kind, value);
      case KagariType.i32:
        _ptr.cast<Int32>()[i] = _integer(kind, value);
      case KagariType.i64:
        _ptr.cast<Int64>()[i] = _integer(kind, value);
      case KagariType.u8:
        _ptr.cast<Uint8>()[i] = _integer(kind, value);
      case KagariType.u16:
        _ptr.cast<Uint16>()[i] = _integer(kind, value);
      case KagariType.u32:
        _ptr.cast<Uint32>()[i] = _integer(kind, value);
      case KagariType.u64:
        _ptr.cast<Uint64>()[i] = _integer(kind, value);
      case KagariType.f32:
        _ptr.cast<Float>()[i] = _float(kind, value);
      case KagariType.f64:
        _ptr.cast<Double>()[i] = _float(kind, value);
      default:
        _invalid('Non-numeric slice');
    }
  }

  /// Uint64List preserves raw bits; use [] for unsigned BigInt values.
  TypedData toTypedList() {
    final n = length;
    final TypedData copy = switch (kind) {
      KagariType.i8 => Int8List(n),
      KagariType.i16 => Int16List(n),
      KagariType.i32 => Int32List(n),
      KagariType.i64 => Int64List(n),
      KagariType.u8 => Uint8List(n),
      KagariType.u16 => Uint16List(n),
      KagariType.u32 => Uint32List(n),
      KagariType.u64 => Uint64List(n),
      KagariType.f32 => Float32List(n),
      KagariType.f64 => Float64List(n),
      _ => _invalid('Non-numeric slice'),
    };
    if (n != 0)
      copy.buffer.asUint8List().setAll(
        0,
        _ptr.cast<Uint8>().asTypedList(copy.lengthInBytes),
      );
    return copy;
  }
}

extension KagariArrays on KagariRuntime {
  void withSlice(
    KagariRoot array,
    KagariType kind,
    void Function(KagariSlice) visit, {
    bool writable = false,
  }) => _enter((f) {
    if (kind._code < c.VAL_I8 || kind._code > c.VAL_F64)
      _invalid('Expected numeric element type');
    final visitor = NativeCallable<c.KagariArrayVisitor>.isolateLocal((
      Pointer<Void> _,
      Pointer<Void> ro,
      Pointer<Void> rw,
      int count,
    ) {
      final loan = KagariSlice._(kind, writable, count, writable ? rw : ro);
      try {
        visit(loan);
        return c.OK;
      } catch (_) {
        return c.ERR_HOST_CALLBACK;
      } finally {
        loan._active = false;
      }
    }, exceptionalReturn: c.ERR_HOST_CALLBACK);
    try {
      f.check(
        _api.arrayWithSlice(
          _ptr,
          array._encode(f),
          kind._code,
          writable,
          visitor.nativeFunction,
          nullptr,
          f.error,
        ),
      );
    } finally {
      visitor.close();
    }
  });
}
