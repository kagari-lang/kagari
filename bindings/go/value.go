package kagari

// #include <kagari.h>
import "C"

import "unsafe"

// Type codes describe signatures. String, StructRoot and ArrayRoot share the
// same wire tag; nominal types are checked by Kagari at each use.
type Type uint32

const (
	TypeUnit     Type = C.KAGARI_VAL_UNIT
	Bool         Type = C.KAGARI_VAL_BOOL
	I8           Type = C.KAGARI_VAL_I8
	I16          Type = C.KAGARI_VAL_I16
	I32          Type = C.KAGARI_VAL_I32
	I64          Type = C.KAGARI_VAL_I64
	U8           Type = C.KAGARI_VAL_U8
	U16          Type = C.KAGARI_VAL_U16
	U32          Type = C.KAGARI_VAL_U32
	U64          Type = C.KAGARI_VAL_U64
	F32          Type = C.KAGARI_VAL_F32
	F64          Type = C.KAGARI_VAL_F64
	TypeChar     Type = C.KAGARI_VAL_CHAR
	String       Type = C.KAGARI_TYPE_STRING
	StructRoot   Type = C.KAGARI_TYPE_STRUCT
	ArrayRoot    Type = C.KAGARI_TYPE_ARRAY
	CallbackRoot Type = C.KAGARI_VAL_CALLBACK
	HostRoot     Type = C.KAGARI_VAL_HOST_OBJ
)

type Unit struct{}

// Char distinguishes a Unicode scalar from Go's int32 (including rune).
type Char rune

// Root is an opaque actor-local lease. Copies borrow the same entry. Drop it
// once on its Runtime or clone it for independent ownership. Callback arguments
// instead expire on return unless promoted with Context.Retain.
type Root struct {
	id  C.KagariRoot
	tag C.KagariValTag
}

type Signature struct {
	Params []Type
	Return Type
}

func (s Signature) desc(a *arena) C.KagariSignatureDesc {
	params := alloc[C.uint32_t](a, len(s.Params))
	for i, t := range s.Params {
		params[i] = C.uint32_t(t)
	}
	return C.KagariSignatureDesc{params: unsafe.SliceData(params), param_count: C.size_t(len(params)), return_type: C.uint32_t(s.Return)}
}

// cgo exposes the C union as bytes. Only access the member selected by tag.
func encode(x any) (C.KagariVal, error) {
	var v C.KagariVal
	p := unsafe.Pointer(&v.as)
	switch x := x.(type) {
	case Unit:
		v.tag = C.KAGARI_VAL_UNIT
	case bool:
		v.tag = C.KAGARI_VAL_BOOL
		if x {
			*(*uint64)(p) = 1
		}
	case Char:
		v.tag = C.KAGARI_VAL_CHAR
		*(*uint64)(p) = uint64(x)
	case int8:
		v.tag = C.KAGARI_VAL_I8
		*(*int64)(p) = int64(x)
	case int16:
		v.tag = C.KAGARI_VAL_I16
		*(*int64)(p) = int64(x)
	case int32:
		v.tag = C.KAGARI_VAL_I32
		*(*int64)(p) = int64(x)
	case int64:
		v.tag = C.KAGARI_VAL_I64
		*(*int64)(p) = x
	case uint8:
		v.tag = C.KAGARI_VAL_U8
		*(*uint64)(p) = uint64(x)
	case uint16:
		v.tag = C.KAGARI_VAL_U16
		*(*uint64)(p) = uint64(x)
	case uint32:
		v.tag = C.KAGARI_VAL_U32
		*(*uint64)(p) = uint64(x)
	case uint64:
		v.tag = C.KAGARI_VAL_U64
		*(*uint64)(p) = x
	case float32:
		v.tag = C.KAGARI_VAL_F32
		*(*float32)(p) = x
	case float64:
		v.tag = C.KAGARI_VAL_F64
		*(*float64)(p) = x
	case Root:
		if x.tag == 0 {
			return v, failure(InvalidState, "empty root")
		}
		v.tag = x.tag
		*(*C.KagariRoot)(p) = x.id
	default:
		return v, failure(InvalidArgument, "expected Unit, bool, Char, fixed-width number or Root")
	}
	return v, nil
}

func decode(v C.KagariVal) any {
	p := unsafe.Pointer(&v.as)
	switch v.tag {
	case C.KAGARI_VAL_UNIT:
		return Unit{}
	case C.KAGARI_VAL_BOOL:
		return *(*uint64)(p) != 0
	case C.KAGARI_VAL_CHAR:
		return Char(*(*uint64)(p))
	case C.KAGARI_VAL_I8:
		return int8(*(*int64)(p))
	case C.KAGARI_VAL_I16:
		return int16(*(*int64)(p))
	case C.KAGARI_VAL_I32:
		return int32(*(*int64)(p))
	case C.KAGARI_VAL_I64:
		return *(*int64)(p)
	case C.KAGARI_VAL_U8:
		return uint8(*(*uint64)(p))
	case C.KAGARI_VAL_U16:
		return uint16(*(*uint64)(p))
	case C.KAGARI_VAL_U32:
		return uint32(*(*uint64)(p))
	case C.KAGARI_VAL_U64:
		return *(*uint64)(p)
	case C.KAGARI_VAL_F32:
		return *(*float32)(p)
	case C.KAGARI_VAL_F64:
		return *(*float64)(p)
	case C.KAGARI_VAL_ROOT, C.KAGARI_VAL_CALLBACK, C.KAGARI_VAL_HOST_OBJ:
		return Root{*(*C.KagariRoot)(p), v.tag}
	case C.KAGARI_VAL_BYTES:
		s := (*C.KagariSlice)(p)
		if s.len == 0 {
			return ""
		}
		return text(*s)
	default:
		panic("kagari: unknown result tag")
	}
}

func arguments(xs []any) ([]C.KagariVal, error) {
	vs := make([]C.KagariVal, len(xs))
	for i, x := range xs {
		v, err := encode(x)
		if err != nil {
			return nil, err
		}
		vs[i] = v
	}
	return vs, nil
}

func snapshot(args *C.KagariVal, n C.size_t) []any {
	xs := make([]any, n)
	for i, v := range unsafe.Slice(args, n) {
		xs[i] = decode(v)
	}
	return xs
}

func result(v C.KagariVal, err error) (any, error) {
	if err != nil {
		return nil, err
	}
	return decode(v), nil
}
