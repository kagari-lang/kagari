package kagari

import (
	"context"
	"math"
	"strings"
	"testing"
	"time"
	"unsafe"
)

func TestBindAndWidths(t *testing.T) {
	p := load(t, "values.kbc")
	r := actorFor(t, p)
	if f, err := p.TryBind("missing", Sync, nil); f != nil || err != nil {
		t.Fatalf("optional missing: %v %v", f, err)
	}
	rejected(t, onlyErr(p.Bind("missing", Sync, nil)), BindError)
	rejected(t, onlyErr(p.TryBind("echo_i32", Async, nil)), BindError)
	rejected(t, onlyErr(p.TryBind("echo_i32", Sync, &Signature{[]Type{Bool}, I32})), BindError)
	rejected(t, onlyErr(p.Bind("echo_i32", Sync, &Signature{[]Type{I32}, U32})), BindError)
	for _, c := range []struct {
		name string
		kind Type
		x    any
	}{
		{"unit", TypeUnit, Unit{}}, {"bool", Bool, true}, {"bool", Bool, false}, {"char", TypeChar, Char(0x10ffff)},
		{"i8", I8, int8(math.MinInt8)}, {"i16", I16, int16(math.MinInt16)}, {"i32", I32, int32(math.MinInt32)}, {"i64", I64, int64(math.MinInt64)},
		{"u8", U8, uint8(math.MaxUint8)}, {"u16", U16, uint16(math.MaxUint16)}, {"u32", U32, uint32(math.MaxUint32)}, {"u64", U64, uint64(math.MaxUint64)},
		{"f32", F32, float32(-13.25)}, {"f64", F64, math.Nextafter(1, 2)}, {"f32", F32, float32(math.Copysign(0, -1))}, {"f64", F64, math.Copysign(0, -1)},
	} {
		sig := Signature{[]Type{c.kind}, c.kind}
		f := own(t, must(p.TryBind("echo_"+c.name, Sync, &sig)))
		want(t, f.Signature(), sig)
		got := must(r.Call(bg, f, c.x))
		want(t, got, c.x)
		switch v := got.(type) {
		case float32:
			want(t, math.Float32bits(v), math.Float32bits(c.x.(float32)))
		case float64:
			want(t, math.Float64bits(v), math.Float64bits(c.x.(float64)))
		}
	}
	rejected(t, onlyErr(r.Call(bg, bind(t, p, "echo_char"), Char(0xd800))), InvalidArgument)
	rejected(t, onlyErr(r.Call(bg, bind(t, p, "echo_i32"), 1)), InvalidArgument)
	rejected(t, onlyErr(r.Call(bg, bind(t, p, "echo_i8"), int16(128))), InvalidArgument)
}

// The public API cannot construct malformed scalars. Corrupt the actual wire
// records to verify that the C boundary still rejects them without narrowing.
func TestMalformedValues(t *testing.T) {
	p := load(t, "values.kbc")
	r := actorFor(t, p)
	f := bind(t, p, "echo_i32")
	vs := must(arguments([]any{int32(1)}))
	vs[0].reserved = 1
	rejected(t, onlyErr(r.call(bg, f, vs)), InvalidArgument)
	vs[0].reserved = 0
	vs[0].tag = math.MaxUint32
	rejected(t, onlyErr(r.call(bg, f, vs)), InvalidArgument)
	vs[0] = must(encode(true))
	*(*uint64)(unsafe.Pointer(&vs[0].as)) = 2
	rejected(t, onlyErr(r.call(bg, bind(t, p, "echo_bool"), vs)), InvalidArgument)
	vs[0] = must(encode(int8(1)))
	*(*int64)(unsafe.Pointer(&vs[0].as)) = 128
	rejected(t, onlyErr(r.call(bg, bind(t, p, "echo_i8"), vs)), InvalidArgument)
}

func TestRootsAndFields(t *testing.T) {
	p := load(t, "values.kbc")
	a, b := actorFor(t, p), actorFor(t, p)
	makePlayer := bind(t, p, "player")
	f := own(t, must(p.Bind("f", Sync, &Signature{[]Type{StructRoot, StructRoot}, I32})))
	x := must(a.Call(bg, makePlayer)).(Root)
	y := must(b.Call(bg, makePlayer)).(Root)
	if x.id.actor_id == y.id.actor_id || x.id.slot != y.id.slot || x.id.generation != y.id.generation {
		t.Fatal("expected matching slot and generation on distinct actors")
	}
	rejected(t, onlyErr(b.Call(bg, f, x, x)), InvalidState)
	rejected(t, onlyErr(b.CloneRoot(x)), InvalidState)
	rejected(t, b.DropRoot(x), InvalidState)
	rejected(t, onlyErr(a.CopyString(x)), InvalidArgument)
	want(t, must(a.Call(bg, f, x, x)), int32(41))
	alias := must(a.CloneRoot(x))
	want(t, must(a.Call(bg, f, x, alias)), int32(42))
	ok(t, a.DropRoot(x))
	rejected(t, a.DropRoot(x), InvalidState)
	newer := must(a.Call(bg, makePlayer)).(Root)
	if newer.id.slot != x.id.slot || newer.id.generation <= x.id.generation {
		t.Fatal("missing generation change")
	}
	rejected(t, onlyErr(a.Call(bg, f, x, alias)), InvalidState)
	want(t, must(a.Call(bg, f, alias, alias)), int32(43))
	rejected(t, onlyErr(a.Call(bg, f, alias, must(a.Call(bg, bind(t, p, "team"))))), InvalidArgument)
	profile := must(a.Call(bg, bind(t, p, "profile"))).(Root)
	want(t, must(a.GetField(profile, "rank")), int32(7))
	want(t, must(a.GetField(profile, "empty")), Unit{})
	owner := must(a.GetField(profile, "owner")).(Root)
	name := must(a.GetField(profile, "name")).(Root)
	rejected(t, onlyErr(b.GetField(profile, "rank")), InvalidState)
	rejected(t, onlyErr(a.GetField(profile, "private_id")), BindError)
	rejected(t, onlyErr(a.GetField(profile, "history")), Unsupported)
	ok(t, a.DropRoot(profile))
	want(t, must(a.CopyString(name)), "Kagari")
	want(t, must(a.GetField(owner, "score")), int32(40))
	ok(t, b.Close())
	rejected(t, b.DropRoot(y), InvalidState)
}

func TestStringsAndLimits(t *testing.T) {
	p := load(t, "values.kbc")
	r := actorFor(t, p)
	echo := own(t, must(p.Bind("echo_string", Sync, &Signature{[]Type{String}, String})))
	rejected(t, onlyErr(r.NewString("\xff")), InvalidArgument)
	for _, s := range []string{"", "a\x00猫"} {
		x := must(r.NewString(s))
		v := must(r.Call(bg, echo, x)).(Root)
		ok(t, r.DropRoot(x))
		want(t, must(r.CopyString(v)), s)
	}
	tight := runtimeWith(t, p, RuntimeOptions{Limits: &Limits{8 << 20, 12 << 10}})
	large := strings.Repeat("x", 8192)
	live := must(tight.NewString(large))
	rejected(t, onlyErr(tight.NewString(large)), RuntimeFault)
	want(t, must(tight.CopyString(live)), large)
}

func TestContextCancellation(t *testing.T) {
	p := load(t, "values.kbc")
	r := actorFor(t, p)
	spin := bind(t, p, "spin")
	started := bind(t, p, "started")
	rejected(t, onlyErr(r.Call(stopped(), spin, int32(3))), Cancelled)
	want(t, must(r.Call(bg, started)), false)
	if Capabilities().Has(Cancellation) {
		ctx, cancel := context.WithTimeout(bg, 50*time.Millisecond)
		defer cancel()
		rejected(t, onlyErr(r.Call(ctx, spin, int32(100000000))), Cancelled)
		want(t, must(r.Call(bg, started)), true)
	}
	want(t, must(r.Call(bg, spin, int32(3))), int32(3))
	for i := 0; i < 100; i++ {
		ctx, cancel := context.WithCancel(bg)
		finished := make(chan struct{})
		go func() { cancel(); close(finished) }()
		v, err := r.Call(ctx, spin, int32(2))
		<-finished
		if err != nil {
			rejected(t, err, Cancelled)
		} else {
			want(t, v, int32(2))
		}
	}
}

func width[T Number](t *testing.T, p *Program, r *Runtime, name string, first, last T) {
	f := own(t, must(p.Bind(name, Sync, &Signature{Return: ArrayRoot})))
	root := must(r.Call(bg, f)).(Root)
	var expired NumericSlice[T]
	ok(t, WithSlice(r, root, true, func(s NumericSlice[T]) error {
		expired = s
		if s.Len() != 2 || s.At(0) != first || s.At(1) != last {
			panic("unexpected initial array contents")
		}
		s.Set(1, first)
		return nil
	}))
	want(t, expired.Len(), 0)
	dst := make([]T, 2)
	var copied int
	ok(t, WithSlice(r, root, false, func(s NumericSlice[T]) error {
		copied = s.CopyTo(dst)
		return nil
	}))
	want(t, copied, 2)
	want(t, dst, []T{first, first})
	rejected(t, WithSlice(r, root, false, func(s NumericSlice[T]) error { s.Set(0, last); return nil }), HostCallbackError)
	ok(t, r.DropRoot(root))
}

func TestBX01NumericLoans(t *testing.T) {
	sourceOnly(t)
	p := own(t, must(configured(t).CompileSource(bg, fixture("array"))))
	r, b := actorFor(t, p), actorFor(t, p)
	width[int8](t, p, r, "signed8", -1, 2)
	width[int16](t, p, r, "signed16", -1, 2)
	width[int32](t, p, r, "signed32", -1, 2)
	width[int64](t, p, r, "signed64", -1, 2)
	width[uint8](t, p, r, "unsigned8", 1, 2)
	width[uint16](t, p, r, "unsigned16", 1, 2)
	width[uint32](t, p, r, "unsigned32", 1, 2)
	width[uint64](t, p, r, "unsigned64", 1, 2)
	width[float32](t, p, r, "float32", 1.5, 2.5)
	width[float64](t, p, r, "float64", 1.5, 2.5)
	empty, update := bind(t, p, "empty_array"), bind(t, p, "update")
	v, _, err := r.RunEntry(bg)
	ok(t, err)
	for _, root := range []Root{v.(Root), must(r.Call(bg, empty)).(Root)} {
		alias := must(r.CloneRoot(root))
		rejected(t, WithSlice(r, root, true, func(NumericSlice[float32]) error { panic("wrong kind") }), InvalidArgument)
		never := func(NumericSlice[int32]) error { panic("unexpected visit") }
		rejected(t, WithSlice(b, root, true, never), InvalidState)
		var nested, drop, call, closeErr error
		rejected(t, WithSlice(r, root, true, func(s NumericSlice[int32]) error {
			nested = WithSlice(r, alias, false, never)
			drop = r.DropRoot(alias)
			call = onlyErr(r.Call(bg, empty))
			closeErr = r.Close()
			if s.Len() != 0 {
				s.Set(1, 41)
			}
			panic("visitor failed")
		}), HostCallbackError)
		for _, err := range []error{nested, drop, call, closeErr} {
			rejected(t, err, InvalidState)
		}
		if root == v.(Root) {
			want(t, must(r.Call(bg, update, root, alias)), int32(42))
		}
	}
}

// Keep the ABI payload layout check independent of the production decoder.
func TestWireWidth(t *testing.T) {
	v := must(encode(uint64(math.MaxUint64)))
	want(t, unsafe.Sizeof(v), uintptr(24))
	want(t, unsafe.Sizeof(Root{}.id), uintptr(16))
}
