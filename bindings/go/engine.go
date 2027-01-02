package kagari

// #include <kagari.h>
import "C"

import (
	"context"
	"unsafe"
)

type JITMode uint32

const (
	JITOff    JITMode = C.KAGARI_JIT_OFF
	JITTiered JITMode = C.KAGARI_JIT_TIERED
	JITEager  JITMode = C.KAGARI_JIT_EAGER
)

type Std uint32

const (
	StdCollections Std = C.KAGARI_STD_COLLECTIONS
	StdMath        Std = C.KAGARI_STD_MATH
	StdRandom      Std = C.KAGARI_STD_RANDOM
	StdJSON        Std = C.KAGARI_STD_JSON
	StdIO          Std = C.KAGARI_STD_IO
	StdDebug       Std = C.KAGARI_STD_DEBUG
	StdAll         Std = C.KAGARI_STD_ALL
)

type Limits struct{ MaxStackBytes, MaxHeapBytes uint }

func (l *Limits) native() *C.KagariRuntimeLimits {
	if l == nil {
		return nil
	}
	return &C.KagariRuntimeLimits{max_stack_bytes: C.size_t(l.MaxStackBytes), max_heap_bytes: C.size_t(l.MaxHeapBytes)}
}

type EngineBuilder struct {
	*owner[*C.KagariEngineBuilder]
	hosts schemas
}

type Engine struct {
	*owner[*C.KagariEngine]
	hosts schemas
}

func NewEngineBuilder() (*EngineBuilder, error) {
	if ABIVersion() != HeaderVersion {
		return nil, failure(Unsupported, "library and header ABI versions differ")
	}
	p := C.kagari_engine_builder_new()
	if p == nil {
		return nil, failure(InvalidState, "cannot create engine builder")
	}
	return &EngineBuilder{&owner[*C.KagariEngineBuilder]{p, func(p *C.KagariEngineBuilder) { C.kagari_engine_builder_free(p) }}, make(schemas)}, nil
}

func (b *EngineBuilder) SetJIT(mode JITMode) error {
	var e *C.KagariError
	s := C.kagari_engine_builder_set_jit(b.ptr, C.uint32_t(mode), &e)
	return check(s, e)
}

func (b *EngineBuilder) EnableStd(groups Std) error {
	var e *C.KagariError
	s := C.kagari_engine_builder_enable_std(b.ptr, C.uint32_t(groups), &e)
	return check(s, e)
}

func (b *EngineBuilder) SetLimits(l Limits) error {
	var e *C.KagariError
	s := C.kagari_engine_builder_set_limits(b.ptr, l.native(), &e)
	return check(s, e)
}

func (b *EngineBuilder) RequirePatchSupport(required bool) error {
	var e *C.KagariError
	s := C.kagari_engine_builder_require_patch_support(b.ptr, C.bool(required), &e)
	return check(s, e)
}

// AddModule consumes m even on error.
func (b *EngineBuilder) AddModule(m *ModuleBuilder) error {
	var e *C.KagariError
	s := C.kagari_engine_builder_add_module(b.ptr, m.take(), &e)
	if err := check(s, e); err != nil {
		return err
	}
	for name, schema := range m.hosts {
		b.hosts[m.path+"::"+name] = schema
	}
	return nil
}

// Build consumes the builder even on error.
func (b *EngineBuilder) Build() (*Engine, error) {
	var e *C.KagariError
	var p *C.KagariEngine
	s := C.kagari_engine_build(b.take(), &p, &e)
	if err := check(s, e); err != nil {
		return nil, err
	}
	return engine(p, b.hosts), nil
}

func engine(p *C.KagariEngine, h schemas) *Engine {
	return &Engine{&owner[*C.KagariEngine]{p, func(p *C.KagariEngine) { C.kagari_engine_free(p) }}, h}
}

func (eng *Engine) Clone() (*Engine, error) {
	p := C.kagari_engine_clone(eng.ptr)
	if p == nil {
		return nil, failure(InvalidState, "cannot clone engine")
	}
	return engine(p, eng.hosts), nil
}

func (eng *Engine) ExportDeclarations(dir string) error {
	var a arena
	defer a.free()
	var e *C.KagariError
	s := C.kagari_engine_export_declarations(eng.ptr, a.str(dir), &e)
	return check(s, e)
}

func (eng *Engine) LoadBytes(ctx context.Context, data []byte) (*Program, error) {
	var a arena
	defer a.free()
	cancel, stop := watch(ctx)
	defer stop()
	var p *C.KagariSharedProgram
	var e *C.KagariError
	s := C.kagari_engine_load_bytes(eng.ptr, a.bytes(data), cancel, &p, &e)
	return program(p, eng.hosts, check(s, e))
}

func (eng *Engine) LoadPackage(ctx context.Context, base []byte, companions ...[]byte) (*Program, error) {
	var a arena
	defer a.free()
	cancel, stop := watch(ctx)
	defer stop()
	deps := alloc[C.KagariSlice](&a, len(companions))
	for i, b := range companions {
		deps[i] = a.bytes(b)
	}
	var p *C.KagariSharedProgram
	var e *C.KagariError
	s := C.kagari_engine_load_package(eng.ptr, a.bytes(base), unsafe.SliceData(deps), C.size_t(len(deps)), cancel, &p, &e)
	return program(p, eng.hosts, check(s, e))
}

func (eng *Engine) CompileSource(ctx context.Context, source string) (*Program, error) {
	var a arena
	defer a.free()
	cancel, stop := watch(ctx)
	defer stop()
	var p *C.KagariSharedProgram
	var e *C.KagariError
	s := C.kagari_engine_compile_source(eng.ptr, a.str(source), cancel, &p, &e)
	return program(p, eng.hosts, check(s, e))
}

func (eng *Engine) CompileFile(ctx context.Context, path string) (*Program, error) {
	var a arena
	defer a.free()
	cancel, stop := watch(ctx)
	defer stop()
	var p *C.KagariSharedProgram
	var e *C.KagariError
	s := C.kagari_engine_compile_file(eng.ptr, a.str(path), cancel, &p, &e)
	return program(p, eng.hosts, check(s, e))
}
