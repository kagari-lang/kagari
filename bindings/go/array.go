package kagari

// #include "bridge.h"
import "C"

import "unsafe"

type Number interface {
	int8 | int16 | int32 | int64 | uint8 | uint16 | uint32 | uint64 | float32 | float64
}

// NumericSlice is a zero-copy BX01 view valid only within the visitor on the
// calling goroutine. Copies share invalidation; no raw slice can escape.
type NumericSlice[T Number] struct{ loan *loan[T] }

type loan[T Number] struct {
	values   []T
	writable bool
}

func (s NumericSlice[T]) Len() int { return len(s.loan.values) }

func (s NumericSlice[T]) At(i int) T { return s.loan.values[i] }

func (s NumericSlice[T]) Set(i int, v T) {
	if !s.loan.writable {
		panic("kagari: read-only loan")
	}
	s.loan.values[i] = v
}

func (s NumericSlice[T]) CopyTo(dst []T) int { return copy(dst, s.loan.values) }

func (s NumericSlice[T]) CopyFrom(src []T) int {
	if !s.loan.writable {
		panic("kagari: read-only loan")
	}
	return copy(s.loan.values, src)
}

type visitor func(unsafe.Pointer, C.size_t) error

// WithSlice holds exclusive actor admission even for empty arrays. Writes
// already made remain visible if visit fails or panics.
func WithSlice[T Number](r *Runtime, root Root, writable bool, visit func(NumericSlice[T]) error) error {
	if err := r.enter(); err != nil {
		return err
	}
	defer r.leave()
	var zero T
	kind, _ := encode(zero)
	var visitErr error
	data := box(visitor(func(p unsafe.Pointer, n C.size_t) error {
		view := &loan[T]{unsafe.Slice((*T)(p), n), writable}
		defer func() { *view = loan[T]{} }()
		visitErr = visit(NumericSlice[T]{view})
		return visitErr
	}))
	defer C.kg_drop(data)
	var e *C.KagariError
	s := C.kg_array(r.id, root.id, kind.tag, C.bool(writable), data, &e)
	err := r.check(s, e)
	if visitErr != nil && s == C.KAGARI_ERR_HOST_CALLBACK {
		return failure(HostCallbackError, visitErr.Error())
	}
	return err
}

//export kgGoVisit
func kgGoVisit(id C.uintptr_t, p unsafe.Pointer, n C.size_t) (status C.KagariStatus) {
	defer recoverStatus(&status)
	if unbox(id).(visitor)(p, n) != nil {
		return C.KAGARI_ERR_HOST_CALLBACK
	}
	return C.KAGARI_OK
}
