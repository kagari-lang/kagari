package kagari

// #include "bridge.h"
import "C"

import (
	"fmt"
	"runtime/cgo"
	"unsafe"
)

// C sees only a pointer to a C-owned integer. Even short-lived loans use the
// same representation. On failure the caller still owns and drops the box.
func box(value any) unsafe.Pointer {
	p := C.malloc(C.size_t(unsafe.Sizeof(C.uintptr_t(0))))
	*(*C.uintptr_t)(p) = C.uintptr_t(cgo.NewHandle(value))
	return p
}

func unbox(id C.uintptr_t) any { return cgo.Handle(id).Value() }

//export kgGoDrop
func kgGoDrop(id C.uintptr_t) {
	defer func() { recover() }()
	h := cgo.Handle(id)
	defer h.Delete()
	switch v := h.Value().(type) {
	case *instance:
		delete(v.runtime.registered, v.payload)
	case *prepared:
		if v.drop != nil {
			v.drop(v.state)
		}
	}
}

// Deferred directly at status-returning callback boundaries.
func recoverStatus(status *C.KagariStatus) {
	if recover() != nil {
		*status = C.KAGARI_ERR_HOST_CALLBACK
	}
}

type ModuleBuilder struct {
	*owner[*C.KagariModuleBuilder]
	path  string
	hosts schemas
}

func NewModuleBuilder(path string) (*ModuleBuilder, error) {
	if ABIVersion() != HeaderVersion {
		return nil, failure(Unsupported, "library and header ABI versions differ")
	}
	var a arena
	defer a.free()
	p := C.kagari_module_builder_new(a.str(path))
	if p == nil {
		return nil, failure(InvalidArgument, "invalid module path")
	}
	return &ModuleBuilder{&owner[*C.KagariModuleBuilder]{p, func(p *C.KagariModuleBuilder) { C.kagari_module_builder_free(p) }}, path, make(schemas)}, nil
}

// HostFunc runs synchronously. Providers may be called concurrently by
// different actors. Context and unretained roots must not escape the callback.
type HostFunc func(*Context, []any) (any, error)

// AddFunc takes one nested signature per CallbackRoot parameter, in order.
func (m *ModuleBuilder) AddFunc(name string, sig Signature, fn HostFunc, callbacks ...Signature) error {
	if fn == nil {
		return failure(InvalidArgument, "missing provider")
	}
	return m.add(name, sig, callbacks, fn, false)
}

func (m *ModuleBuilder) AddPendingFunc(name string, sig Signature, fn PendingFunc) error {
	if fn == nil {
		return failure(InvalidArgument, "missing async provider")
	}
	return m.add(name, sig, nil, fn, true)
}

func (m *ModuleBuilder) add(name string, sig Signature, callbacks []Signature, fn any, pending bool) error {
	var a arena
	defer a.free()
	cb := alloc[C.KagariSignatureDesc](&a, len(callbacks))
	for i, x := range callbacks {
		cb[i] = x.desc(&a)
	}
	d := C.KagariFnDesc{
		name: a.str(name), signature: sig.desc(&a), effects: C.KAGARI_EFFECT_CONTEXT,
		callbacks: unsafe.SliceData(cb), callback_count: C.size_t(len(cb)),
	}
	data := box(fn)
	var e *C.KagariError
	var s C.KagariStatus
	if pending {
		s = C.kagari_module_add_pending_fn(m.ptr, &d, (C.KagariAsyncHostFn)(C.kg_pending), data, (C.KagariDropFn)(C.kg_drop), &e)
	} else {
		s = C.kagari_module_add_fn(m.ptr, &d, (C.KagariHostFn)(C.kg_fn), data, (C.KagariDropFn)(C.kg_drop), &e)
	}
	if s != C.KAGARI_OK {
		C.kg_drop(data)
	}
	return check(s, e)
}

// Context is valid only on the current synchronous callback's goroutine.
type Context struct{ *frame }

type frame struct {
	id        C.kg_id
	borrowing bool
}

func (c *Context) IsCancelled() bool { return bool(C.kg_cancelled(c.id)) }

func (c *Context) SetError(message string) error {
	var a arena
	defer a.free()
	return check(C.kg_error(c.id, a.str(message)), nil)
}

func (c *Context) dataHandle() cgo.Handle {
	p := C.kg_data(c.id)
	if p == nil {
		return 0
	}
	return cgo.Handle(*(*C.uintptr_t)(p))
}

// WithActorData lends the current data without permitting synchronous reentry
// during the loan. Do not retain references to mutable state beyond visit.
func (c *Context) WithActorData(visit func(any) error) error {
	if c.borrowing {
		return failure(InvalidState, "actor data already borrowed")
	}
	h := c.dataHandle()
	if h == 0 {
		return failure(InvalidState, "inactive context")
	}
	c.borrowing = true
	defer func() { c.borrowing = false }()
	return visit(h.Value())
}

func (c *Context) NewString(value string) (Root, error) {
	var a arena
	defer a.free()
	var v C.KagariRoot
	var e *C.KagariError
	s := C.kg_ctx_string(c.id, a.str(value), &v, &e)
	return Root{v, C.KAGARI_VAL_ROOT}, check(s, e)
}

func (c *Context) CopyString(root Root) (string, error) {
	var b *C.KagariBytes
	var e *C.KagariError
	s := C.kg_ctx_copy(c.id, root.id, &b, &e)
	return string(takeBytes(b)), check(s, e)
}

// Retain promotes a temporary lease. Release it on the actor after the call.
func (c *Context) Retain(x Root) (Root, error) {
	var v C.KagariRoot
	var e *C.KagariError
	s := C.kg_retain(c.id, x.id, &v, &e)
	return Root{v, x.tag}, check(s, e)
}

func (c *Context) CallCallback(cb Root, args ...any) (any, error) {
	if c.borrowing {
		return nil, failure(InvalidState, "actor data borrowed")
	}
	vs, err := arguments(args)
	if err != nil {
		return nil, err
	}
	var v C.KagariVal
	var e *C.KagariError
	s := C.kg_reenter(c.id, cb.id, unsafe.SliceData(vs), C.size_t(len(vs)), &v, &e)
	return result(v, check(s, e))
}

func reply(out *C.KagariVal, x any, err error) error {
	if err != nil {
		return err
	}
	*out, err = encode(x)
	return err
}

//export kgGoFn
func kgGoFn(id C.uintptr_t, ctx C.kg_id, args *C.KagariVal, n C.size_t, out *C.KagariVal) (status C.KagariStatus) {
	defer recoverStatus(&status)
	c := &Context{&frame{id: ctx}}
	defer func() {
		if v := recover(); v != nil {
			status = C.KAGARI_ERR_HOST_CALLBACK
			_ = c.SetError(fmt.Sprintf("provider panic: %v", v))
		}
	}()
	x, err := unbox(id).(HostFunc)(c, snapshot(args, n))
	if err = reply(out, x, err); err != nil {
		_ = c.SetError(err.Error())
		return C.KAGARI_ERR_HOST_CALLBACK
	}
	return C.KAGARI_OK
}
