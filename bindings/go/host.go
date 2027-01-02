package kagari

// #include "bridge.h"
import "C"

import (
	"context"
	"reflect"
	"slices"
	"unsafe"
)

// Field writes have a fallible, read-only Prepare and an infallible Commit
// after receiver revalidation. DropPrepared runs on cancellation and success.
// Leave all three nil for a read-only field. Never reenter during object access.
type Field struct {
	Name         string
	Type         Type
	Get          func(receiver any) (any, error)
	Prepare      func(receiver, value any) (any, error)
	Commit       func(receiver, state any)
	DropPrepared func(state any)
}

type Access uint32

const (
	Shared Access = C.KAGARI_HOST_SHARED
	Unique Access = C.KAGARI_HOST_UNIQUE
)

// Method excludes the receiver from Signature. Only Unique may mutate it.
type Method struct {
	Name      string
	Signature Signature
	Access    Access
	Invoke    func(receiver any, args []any) (any, error)
}

type schema struct {
	fields  []Field
	methods []Method
}

type schemas map[string]*schema
type HostType struct {
	*binding[*C.KagariHostTypeId]
	schema *schema
}

// RegisteredHost is a revocation token. Close frees the token without revoking.
type RegisteredHost struct {
	*owner[*C.KagariRegisteredHost]
}

type instance struct {
	runtime *Runtime
	schema  *schema
	payload any
}

type prepared struct {
	state  any
	commit func(any, any)
	drop   func(any)
}

// AddHostType registers a nominal declaration. The static C bridge supports
// 256 fields and 256 methods per type; slots are reused across all types.
func (m *ModuleBuilder) AddHostType(name string, fields []Field) error {
	var a arena
	defer a.free()
	fs := alloc[C.KagariFieldDesc](&a, len(fields))
	for i, f := range fields {
		if f.Get == nil || (f.Prepare == nil) != (f.Commit == nil) || (f.Prepare == nil && f.DropPrepared != nil) {
			return failure(InvalidArgument, "incomplete field adapters")
		}
		fs[i].name = a.str(f.Name)
		fs[i].value_type = C.uint32_t(f.Type)
		if !C.kg_field(&fs[i], C.size_t(i), C.bool(f.Prepare != nil)) {
			return failure(Unsupported, "no C trampoline for field")
		}
	}
	d := C.KagariHostTypeDesc{name: a.str(name), fields: unsafe.SliceData(fs), field_count: C.size_t(len(fs))}
	var e *C.KagariError
	s := C.kagari_module_add_host_type(m.ptr, &d, &e)
	if err := check(s, e); err != nil {
		return err
	}
	m.hosts[name] = &schema{fields: slices.Clone(fields)}
	return nil
}

func (m *ModuleBuilder) AddHostMethod(receiver string, method Method) error {
	h := m.hosts[receiver]
	if h == nil || method.Invoke == nil {
		return failure(InvalidArgument, "missing receiver or method adapter")
	}
	var a arena
	defer a.free()
	d := C.KagariHostMethodDesc{receiver: a.str(receiver), name: a.str(method.Name), signature: method.Signature.desc(&a), access: C.uint32_t(method.Access)}
	if !C.kg_method(&d, C.size_t(len(h.methods))) {
		return failure(Unsupported, "no C trampoline for method")
	}
	var e *C.KagariError
	s := C.kagari_module_add_host_method(m.ptr, &d, &e)
	if err := check(s, e); err != nil {
		return err
	}
	h.methods = append(h.methods, method)
	return nil
}

func (p *Program) BindHostType(path string) (*HostType, error) {
	var a arena
	defer a.free()
	var id *C.KagariHostTypeId
	var e *C.KagariError
	s := C.kagari_program_bind_host_type(p.ptr, a.str(path), &id, &e)
	if err := check(s, e); err != nil {
		return nil, err
	}
	h := p.hosts[path]
	if h == nil {
		C.kagari_host_type_id_free(id)
		return nil, failure(BindError, "no Go adapters for Host type")
	}
	return &HostType{newBinding(id, func(id *C.KagariHostTypeId) { C.kagari_host_type_id_free(id) }), h}, nil
}

func (r *Runtime) payload(id *HostType, value any) (unsafe.Pointer, error) {
	v := reflect.ValueOf(value)
	if v.Kind() != reflect.Pointer || v.IsNil() {
		return nil, failure(InvalidArgument, "expected non-nil Host pointer")
	}
	if r.registered[value] {
		return nil, failure(InvalidState, "Host pointer already registered")
	}
	return box(&instance{r, id.schema, value}), nil
}

// RegisterHost transfers exclusive use of a Go pointer until removal or runtime
// close. It must match the adapters and cannot alias another actor's payload.
func (r *Runtime) RegisterHost(id *HostType, value any) (*RegisteredHost, error) {
	if err := r.enter(); err != nil {
		return nil, err
	}
	defer r.leave()
	data, err := r.payload(id, value)
	if err != nil {
		return nil, err
	}
	var reg *C.KagariRegisteredHost
	var e *C.KagariError
	ptr := id.borrow()
	defer id.release()
	s := C.kg_register(r.id, ptr, data, &reg, &e)
	if s != C.KAGARI_OK {
		C.kg_drop(data)
		return nil, r.check(s, e)
	}
	r.registered[value] = true
	return &RegisteredHost{&owner[*C.KagariRegisteredHost]{reg, func(reg *C.KagariRegisteredHost) { C.kagari_registered_host_free(reg) }}}, nil
}

func (r *Runtime) RemoveHost(reg *RegisteredHost) error {
	if err := r.enter(); err != nil {
		return err
	}
	defer r.leave()
	var e *C.KagariError
	s := C.kg_remove(r.id, reg.ptr, &e)
	return r.check(s, e)
}

func (r *Runtime) RootHost(reg *RegisteredHost) (Root, error) {
	if err := r.enter(); err != nil {
		return Root{}, err
	}
	defer r.leave()
	var v C.KagariRoot
	var e *C.KagariError
	s := C.kg_proxy(r.id, reg.ptr, &v, &e)
	return Root{v, C.KAGARI_VAL_HOST_OBJ}, r.check(s, e)
}

// CallScoped exclusively lends an unregistered receiver for this call only.
func (r *Runtime) CallScoped(ctx context.Context, f *Func, id *HostType, value any, args ...any) (any, error) {
	cancel, stop := watch(ctx)
	defer stop()
	return r.callScoped(cancel, f, id, value, args...)
}

func (r *Runtime) callScoped(cancel *C.KagariCancel, f *Func, id *HostType, value any, args ...any) (any, error) {
	if err := r.enter(); err != nil {
		return nil, err
	}
	defer r.leave()
	data, err := r.payload(id, value)
	if err != nil {
		return nil, err
	}
	defer C.kg_drop(data)
	vs, err := arguments(args)
	if err != nil {
		return nil, err
	}
	var v C.KagariVal
	var e *C.KagariError
	fn, typ := f.borrow(), id.borrow()
	defer f.release()
	defer id.release()
	s := C.kg_scoped(r.id, fn, typ, data, unsafe.SliceData(vs), C.size_t(len(vs)), cancel, &v, &e)
	return result(v, r.check(s, e))
}

//export kgGoGet
func kgGoGet(id C.uintptr_t, i C.size_t, out *C.KagariVal) (status C.KagariStatus) {
	defer recoverStatus(&status)
	obj := unbox(id).(*instance)
	if obj.runtime.poisoned != nil {
		return C.KAGARI_ERR_HOST_CALLBACK
	}
	x, err := obj.schema.fields[i].Get(obj.payload)
	if reply(out, x, err) != nil {
		return C.KAGARI_ERR_HOST_CALLBACK
	}
	return C.KAGARI_OK
}

//export kgGoPrepare
func kgGoPrepare(id C.uintptr_t, i C.size_t, v *C.KagariVal, out *unsafe.Pointer) (status C.KagariStatus) {
	defer recoverStatus(&status)
	obj := unbox(id).(*instance)
	if obj.runtime.poisoned != nil {
		return C.KAGARI_ERR_HOST_CALLBACK
	}
	f := obj.schema.fields[i]
	state, err := f.Prepare(obj.payload, decode(*v))
	if err != nil {
		return C.KAGARI_ERR_HOST_CALLBACK
	}
	*out = box(&prepared{state, f.Commit, f.DropPrepared})
	return C.KAGARI_OK
}

//export kgGoCommit
func kgGoCommit(id, state C.uintptr_t) {
	var obj *instance
	// A void C commit cannot report failure. Do not let the enclosing operation
	// report success or allow further execution on a possibly partial mutation.
	defer func() {
		if recover() != nil && obj != nil {
			obj.runtime.poisoned = failure(HostCallbackError, "panic in infallible Host commit")
		}
	}()
	obj = unbox(id).(*instance)
	change := unbox(state).(*prepared)
	change.commit(obj.payload, change.state)
}

//export kgGoMethod
func kgGoMethod(id C.uintptr_t, i C.size_t, args *C.KagariVal, n C.size_t, out *C.KagariVal) (status C.KagariStatus) {
	defer recoverStatus(&status)
	obj := unbox(id).(*instance)
	if obj.runtime.poisoned != nil {
		return C.KAGARI_ERR_HOST_CALLBACK
	}
	x, err := obj.schema.methods[i].Invoke(obj.payload, snapshot(args, n))
	if reply(out, x, err) != nil {
		return C.KAGARI_ERR_HOST_CALLBACK
	}
	return C.KAGARI_OK
}
