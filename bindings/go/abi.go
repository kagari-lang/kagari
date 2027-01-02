// Package kagari embeds Kagari via the public C ABI. Set CGO_LDFLAGS=-L...
// and the platform's dynamic library search path. Windows uses the DLL import
// library, not the adjacent MSVC static archive.
// Close all owning handles explicitly. Engines, programs and functions can be
// shared; finish all uses before Close. Builders and drafts have one owner.
// Use each Runtime, its tasks and roots from one goroutine at a time. Sequential
// transfers are fine; no OS thread affinity is required.
package kagari

/*
#cgo CFLAGS: -I${SRCDIR}/../../crates/kagari-capi/include
#cgo windows LDFLAGS: -l:kagari_capi.dll.lib
#cgo !windows LDFLAGS: -lkagari_capi
#include <kagari.h>

// Empty Rust slices may have dangling sentinel addresses such as 1. Keep
// these out of GC-scanned pointer slots, just like opaque actor IDs.
static inline KagariSlice kg_normalize(KagariSlice s) {
    if (!s.len) s.ptr = NULL;
    return s;
}
static inline KagariSlice kg_bytes_slice(const KagariBytes *p) { return kg_normalize(kagari_bytes_slice(p)); }
static inline KagariSlice kg_error_code(const KagariError *e) { return kg_normalize(kagari_error_code(e)); }
static inline KagariSlice kg_error_message(const KagariError *e) { return kg_normalize(kagari_error_message(e)); }
static inline KagariSlice kg_error_location(const KagariError *e) { return kg_normalize(kagari_error_location(e)); }
static inline KagariSlice kg_error_backtrace(const KagariError *e) { return kg_normalize(kagari_error_backtrace(e)); }
static inline KagariSlice kg_error_conversion_stage(const KagariError *e) { return kg_normalize(kagari_error_conversion_stage(e)); }
*/
import "C"

import (
	"context"
	"fmt"
	"unsafe"
)

const HeaderVersion = C.KAGARI_CAPI_ABI_VERSION

func ABIVersion() uint32 { return uint32(C.kagari_abi_version()) }

type Capability uint32

const (
	Source       Capability = C.KAGARI_CAP_SOURCE
	JIT          Capability = C.KAGARI_CAP_JIT
	Stdlib       Capability = C.KAGARI_CAP_STDLIB
	Cancellation Capability = C.KAGARI_CAP_CANCELLATION
)

func Capabilities() Capability { return Capability(C.kagari_capabilities()) }

func (c Capability) Has(features Capability) bool { return c&features == features }

type Status uint32

const (
	InvalidArgument   Status = C.KAGARI_ERR_INVALID_ARGUMENT
	InvalidState      Status = C.KAGARI_ERR_INVALID_STATE
	ConfigError       Status = C.KAGARI_ERR_CONFIG
	CompileError      Status = C.KAGARI_ERR_COMPILE
	VerifyError       Status = C.KAGARI_ERR_VERIFY
	LinkError         Status = C.KAGARI_ERR_LINK
	BindError         Status = C.KAGARI_ERR_BIND
	ReloadConflict    Status = C.KAGARI_ERR_RELOAD_CONFLICT
	RuntimeFault      Status = C.KAGARI_ERR_RUNTIME_FAULT
	Cancelled         Status = C.KAGARI_ERR_CANCELLED
	HostCallbackError Status = C.KAGARI_ERR_HOST_CALLBACK
	Unsupported       Status = C.KAGARI_ERR_UNSUPPORTED
	Panic             Status = C.KAGARI_ERR_PANIC
)

// Error owns a copy of the native diagnostic, including embedded NULs.
type Error struct {
	Kind                                                Status
	Code, Message, Location, Backtrace, ConversionStage string
}

func (e *Error) Error() string { return fmt.Sprintf("kagari (%d): %s", e.Kind, e.Message) }

func failure(kind Status, msg string) error { return &Error{Kind: kind, Message: msg} }

func check(status C.KagariStatus, diag *C.KagariError) error {
	if diag != nil {
		defer C.kagari_error_free(diag)
		return &Error{
			Kind: Status(C.kagari_error_kind(diag)), Code: text(C.kg_error_code(diag)),
			Message: text(C.kg_error_message(diag)), Location: text(C.kg_error_location(diag)),
			Backtrace: text(C.kg_error_backtrace(diag)), ConversionStage: text(C.kg_error_conversion_stage(diag)),
		}
	}
	if status != C.KAGARI_OK {
		return failure(Status(status), "operation failed without a diagnostic")
	}
	return nil
}

func bytesView(v C.KagariSlice) []byte { return unsafe.Slice((*byte)(unsafe.Pointer(v.ptr)), v.len) }

func text(v C.KagariSlice) string { return string(bytesView(v)) }

func takeBytes(b *C.KagariBytes) []byte {
	if b == nil {
		return nil
	}
	defer C.kagari_bytes_free(b)
	return append([]byte{}, bytesView(C.kg_bytes_slice(b))...)
}

// Nested descriptors must never contain unpinned Go pointers. The arena owns
// their C backing stores only until the copying ABI call returns.
type arena []unsafe.Pointer

func (a *arena) free() {
	for _, p := range *a {
		C.free(p)
	}
}

func (a *arena) bytes(b []byte) C.KagariSlice {
	if len(b) == 0 {
		return C.KagariSlice{}
	}
	p := C.CBytes(b)
	*a = append(*a, p)
	return C.KagariSlice{ptr: (*C.uint8_t)(p), len: C.size_t(len(b))}
}

func (a *arena) str(s string) C.KagariSlice {
	return a.bytes(unsafe.Slice(unsafe.StringData(s), len(s)))
}

func alloc[T any](a *arena, n int) []T {
	if n == 0 {
		return nil
	}
	var t T
	p := C.calloc(C.size_t(n), C.size_t(unsafe.Sizeof(t)))
	if p == nil {
		panic("kagari: descriptor allocation failed")
	}
	*a = append(*a, p)
	return unsafe.Slice((*T)(p), n)
}

func trigger(token *C.KagariCancel) { C.kagari_cancel_trigger(token) }

// AfterFunc's stop does not wait for a callback already in flight. Join it
// before freeing the token, including on failed admission and early returns.
func watch(ctx context.Context) (*C.KagariCancel, func()) {
	if ctx.Done() == nil {
		return nil, func() {}
	}
	token := C.kagari_cancel_new()
	if token == nil {
		panic("kagari: cancellation token allocation failed")
	}
	if ctx.Err() != nil {
		trigger(token)
		return token, func() { C.kagari_cancel_free(token) }
	}
	done := make(chan struct{})
	stop := context.AfterFunc(ctx, func() {
		defer close(done)
		trigger(token)
	})
	return token, func() {
		if !stop() {
			<-done
		}
		C.kagari_cancel_free(token)
	}
}

// Handle copies share a single close/consume operation.
type owner[T comparable] struct {
	ptr     T
	destroy func(T)
}

func (o *owner[T]) take() T {
	p := o.ptr
	var zero T
	o.ptr = zero
	return p
}

func (o *owner[T]) Close() {
	var zero T
	if o != nil && o.ptr != zero {
		o.destroy(o.take())
	}
}
