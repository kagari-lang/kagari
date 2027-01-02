package kagari

// #include <kagari.h>
import "C"

import (
	"context"
	"unsafe"
)

type Program struct {
	*owner[*C.KagariSharedProgram]
	hosts schemas
}

type PreparedUpdate struct {
	*owner[*C.KagariPreparedUpdate]
}

type ModuleIdentity struct {
	PackageID string
	Segments  []string
}

func program(p *C.KagariSharedProgram, h schemas, err error) (*Program, error) {
	if err != nil {
		return nil, err
	}
	if p == nil {
		return nil, failure(InvalidState, "no program")
	}
	return &Program{&owner[*C.KagariSharedProgram]{p, func(p *C.KagariSharedProgram) { C.kagari_program_free(p) }}, h}, nil
}

func (p *Program) Clone() (*Program, error) {
	return program(C.kagari_program_clone(p.ptr), p.hosts, nil)
}

// PatchPredecessor returns a nil digest for an execution-only program.
func (p *Program) PatchPredecessor() ([]byte, error) {
	var b *C.KagariBytes
	var e *C.KagariError
	s := C.kagari_program_patch_predecessor(p.ptr, &b, &e)
	return takeBytes(b), check(s, e)
}

func (p *Program) ReloadSource(ctx context.Context, source string) error {
	var a arena
	defer a.free()
	cancel, stop := watch(ctx)
	defer stop()
	var e *C.KagariError
	s := C.kagari_program_reload_source(p.ptr, a.str(source), cancel, &e)
	return check(s, e)
}

func (p *Program) PreparePatch(ctx context.Context, patch []byte, owners ...ModuleIdentity) (*PreparedUpdate, error) {
	var a arena
	defer a.free()
	cancel, stop := watch(ctx)
	defer stop()
	ids := alloc[C.KagariModuleIdentity](&a, len(owners))
	for i, id := range owners {
		segments := alloc[C.KagariSlice](&a, len(id.Segments))
		for j, seg := range id.Segments {
			segments[j] = a.str(seg)
		}
		ids[i] = C.KagariModuleIdentity{package_id: a.str(id.PackageID), segments: unsafe.SliceData(segments), segment_count: C.size_t(len(segments))}
	}
	var d *C.KagariPreparedUpdate
	var e *C.KagariError
	s := C.kagari_program_prepare_patch(p.ptr, a.bytes(patch), unsafe.SliceData(ids), C.size_t(len(ids)), cancel, &d, &e)
	if err := check(s, e); err != nil {
		return nil, err
	}
	return &PreparedUpdate{&owner[*C.KagariPreparedUpdate]{d, func(d *C.KagariPreparedUpdate) { C.kagari_prepared_update_free(d) }}}, nil
}

// Publish consumes d on every outcome including cancellation and conflict.
func (p *Program) Publish(ctx context.Context, d *PreparedUpdate) error {
	cancel, stop := watch(ctx)
	defer stop()
	var e *C.KagariError
	s := C.kagari_program_publish(p.ptr, d.take(), cancel, &e)
	return check(s, e)
}

type CallKind uint32

const (
	Sync   CallKind = C.KAGARI_CALL_SYNC
	Async  CallKind = C.KAGARI_CALL_ASYNC
	Scoped CallKind = C.KAGARI_CALL_SCOPED
)

type Func struct{ *binding[*C.KagariFunc] }

// Bind checks expected when non-nil. The handle follows compatible reloads.
func (p *Program) Bind(path string, kind CallKind, expected *Signature) (*Func, error) {
	return p.bind(path, kind, expected, false)
}

// TryBind returns (nil,nil) only for absent exports, not mismatched signatures.
func (p *Program) TryBind(path string, kind CallKind, expected *Signature) (*Func, error) {
	return p.bind(path, kind, expected, true)
}

func (p *Program) bind(path string, kind CallKind, expected *Signature, optional bool) (*Func, error) {
	var a arena
	defer a.free()
	var sig *C.KagariSignatureDesc
	if expected != nil {
		d := expected.desc(&a)
		sig = &d
	}
	var f *C.KagariFunc
	var e *C.KagariError
	var s C.KagariStatus
	if optional {
		s = C.kagari_program_try_bind_func(p.ptr, a.str(path), C.uint32_t(kind), sig, &f, &e)
	} else {
		s = C.kagari_program_bind_func(p.ptr, a.str(path), C.uint32_t(kind), sig, &f, &e)
	}
	if err := check(s, e); err != nil || f == nil {
		return nil, err
	}
	return &Func{newBinding(f, func(f *C.KagariFunc) { C.kagari_func_free(f) })}, nil
}

func (f *Func) Signature() Signature {
	ptr := f.borrow()
	defer f.release()
	out := Signature{Params: make([]Type, C.kagari_func_param_count(ptr)), Return: Type(C.kagari_func_return_type(ptr))}
	for i := range out.Params {
		out.Params[i] = Type(C.kagari_func_param_type(ptr, C.size_t(i)))
	}
	return out
}
