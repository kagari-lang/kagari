package kagari

// #include "bridge.h"
import "C"

import (
	"context"
	"sync/atomic"
	"unsafe"
)

type RuntimeOptions struct {
	Limits        *Limits
	FixedRevision bool
	ActorData     any
}

type Runtime struct{ *actor }

type actor struct {
	id         C.kg_id
	busy       atomic.Bool
	poisoned   error
	wakeCh     chan struct{}
	registered map[any]bool
}

func (p *Program) NewRuntime(options RuntimeOptions) (*Runtime, error) {
	data := box(options.ActorData)
	id := C.kg_create(p.ptr, options.Limits.native(), C.bool(options.FixedRevision), data)
	if id == 0 {
		C.kg_drop(data)
		return nil, failure(InvalidState, "cannot create runtime")
	}
	return &Runtime{&actor{id: id, wakeCh: make(chan struct{}, 1), registered: make(map[any]bool)}}, nil
}

// The gate rejects nested actor access (especially destruction), including
// during empty array loans. Only Context may reenter from a provider.
func (r *Runtime) enter() error {
	if !r.busy.CompareAndSwap(false, true) {
		return failure(InvalidState, "runtime already active")
	}
	if r.id == 0 {
		r.leave()
		return failure(InvalidState, "runtime closed")
	}
	if err := r.poisoned; err != nil {
		r.leave()
		return err
	}
	return nil
}

func (r *Runtime) leave() { r.busy.Store(false) }

func (r *Runtime) check(s C.KagariStatus, e *C.KagariError) error {
	err := check(s, e)
	if s == C.KAGARI_ERR_PANIC {
		r.poisoned = err
	}
	if r.poisoned != nil {
		return r.poisoned
	}
	return err
}

// Close releases outstanding roots, tasks and registrations. It cannot run
// during a call, callback, drive or array visitor.
func (r *Runtime) Close() error {
	if !r.busy.CompareAndSwap(false, true) {
		return failure(InvalidState, "runtime already active")
	}
	defer r.leave()
	if r.id != 0 {
		C.kg_free(r.id)
		r.id = 0
		r.registered = nil
	}
	return nil
}

func (r *Runtime) SetActorData(value any) error {
	if err := r.enter(); err != nil {
		return err
	}
	defer r.leave()
	data := box(value)
	var e *C.KagariError
	s := C.kg_set_data(r.id, data, &e)
	if s != C.KAGARI_OK {
		C.kg_drop(data)
	}
	return r.check(s, e)
}

// Call borrows its arguments. Use fixed-width Go numbers, bool, Char, Unit{}
// and Root (including strings created with NewString). Returned roots are owned.
func (r *Runtime) Call(ctx context.Context, f *Func, args ...any) (any, error) {
	vs, err := arguments(args)
	if err != nil {
		return nil, err
	}
	return r.call(ctx, f, vs)
}

func (r *Runtime) call(ctx context.Context, f *Func, vs []C.KagariVal) (any, error) {
	if err := r.enter(); err != nil {
		return nil, err
	}
	defer r.leave()
	cancel, stop := watch(ctx)
	defer stop()
	ptr := f.borrow()
	defer f.release()
	var v C.KagariVal
	var e *C.KagariError
	s := C.kg_call(r.id, ptr, unsafe.SliceData(vs), C.size_t(len(vs)), cancel, &v, &e)
	return result(v, r.check(s, e))
}

func (r *Runtime) CallCallback(ctx context.Context, cb Root, args ...any) (any, error) {
	if err := r.enter(); err != nil {
		return nil, err
	}
	defer r.leave()
	vs, err := arguments(args)
	if err != nil {
		return nil, err
	}
	cancel, stop := watch(ctx)
	defer stop()
	var v C.KagariVal
	var e *C.KagariError
	s := C.kg_callback(r.id, cb.id, unsafe.SliceData(vs), C.size_t(len(vs)), cancel, &v, &e)
	return result(v, r.check(s, e))
}

// RunEntry unwraps one outer Result. Script Err is a normal return, not a trap.
func (r *Runtime) RunEntry(ctx context.Context) (value any, scriptErr bool, err error) {
	if err = r.enter(); err != nil {
		return
	}
	defer r.leave()
	cancel, stop := watch(ctx)
	defer stop()
	var v C.KagariVal
	var failed C.bool
	var e *C.KagariError
	s := C.kg_entry(r.id, cancel, &v, &failed, &e)
	value, err = result(v, r.check(s, e))
	return value, bool(failed), err
}

func (r *Runtime) NewString(value string) (Root, error) {
	if err := r.enter(); err != nil {
		return Root{}, err
	}
	defer r.leave()
	var a arena
	defer a.free()
	var v C.KagariRoot
	var e *C.KagariError
	s := C.kg_string(r.id, a.str(value), &v, &e)
	return Root{v, C.KAGARI_VAL_ROOT}, r.check(s, e)
}

func (r *Runtime) CopyString(root Root) (string, error) {
	if err := r.enter(); err != nil {
		return "", err
	}
	defer r.leave()
	var b *C.KagariBytes
	var e *C.KagariError
	s := C.kg_copy(r.id, root.id, &b, &e)
	return string(takeBytes(b)), r.check(s, e)
}

func (r *Runtime) CloneRoot(x Root) (Root, error) {
	if err := r.enter(); err != nil {
		return Root{}, err
	}
	defer r.leave()
	var v C.KagariRoot
	var e *C.KagariError
	s := C.kg_clone(r.id, x.id, &v, &e)
	return Root{v, x.tag}, r.check(s, e)
}

func (r *Runtime) DropRoot(x Root) error {
	if err := r.enter(); err != nil {
		return err
	}
	defer r.leave()
	return r.check(C.kg_drop_root(r.id, x.id), nil)
}

func (r *Runtime) GetField(x Root, field string) (any, error) {
	if err := r.enter(); err != nil {
		return nil, err
	}
	defer r.leave()
	var a arena
	defer a.free()
	var v C.KagariVal
	var e *C.KagariError
	s := C.kg_get(r.id, x.id, a.str(field), &v, &e)
	return result(v, r.check(s, e))
}
