package kagari

import (
	"context"
	"errors"
	"runtime"
	"runtime/cgo"
	"strings"
	"testing"
	"time"
)

func game(t *testing.T) *ModuleBuilder { return own(t, must(NewModuleBuilder("game"))) }

func requireDeleted(t *testing.T, h cgo.Handle) {
	t.Helper()
	if h == 0 {
		t.Fatal("missing handle")
	}
	defer func() {
		if recover() == nil {
			t.Fatal("cgo handle still live")
		}
	}()
	_ = h.Value()
}

func TestDynamicProvider(t *testing.T) {
	m := game(t)
	var r *Runtime
	var retained Root
	var saved *Context
	var actorData cgo.Handle
	var greet *Func
	var nested error
	var stop context.CancelFunc
	visits := 0
	sig := Signature{[]Type{String}, String}
	decorate := func(c *Context, args []any) (any, error) {
		saved = c
		actorData = c.dataHandle()
		visits++
		x := args[0].(Root)
		s := must(c.CopyString(x))
		if s != "hello" || c.IsCancelled() {
			panic("wrong input")
		}
		nested = onlyErr(r.NewString("busy"))
		var suffix string
		if err := c.WithActorData(func(v any) error { suffix = v.(string); return nil }); err != nil {
			return nil, err
		}
		switch visits {
		case 1:
			retained = must(c.Retain(x))
			panic("decoration panic")
		case 2:
			return nil, errors.New("decoration refused")
		case 3:
			if err := c.SetError("explicit error"); err != nil {
				return nil, err
			}
		case 4:
			stop()
			deadline := time.Now().Add(time.Second)
			for !c.IsCancelled() {
				if time.Now().After(deadline) {
					panic("cancel not delivered")
				}
				runtime.Gosched()
			}
		case 5:
			_, _ = c.NewString(strings.Repeat("x", 16384))
		case 6:
			greet.Close() // Must not free the active native borrower.
		}
		return c.NewString(s + suffix)
	}
	ok(t, m.AddFunc("decorate", sig, decorate))
	rejected(t, m.AddFunc("decorate", sig, decorate), ConfigError)
	eng := install(t, m)
	p := own(t, must(eng.LoadBytes(bg, artifact("provider.kbc"))))
	eng.Close()
	greet = bind(t, p, "greet")
	r = runtimeWith(t, p, RuntimeOptions{ActorData: "?", Limits: &Limits{8 << 20, 12 << 10}})
	p.Close()
	runtime.GC()
	expect := func(msg string) {
		t.Helper()
		e := rejected(t, onlyErr(r.Call(bg, greet)), HostCallbackError)
		if !strings.Contains(e.Message, msg) {
			t.Fatal(e)
		}
	}
	expect("decoration panic")
	want(t, must(r.CopyString(retained)), "hello")
	rejected(t, nested, InvalidState)
	rejected(t, onlyErr(saved.CopyString(retained)), InvalidState)
	ok(t, r.SetActorData("!"))
	requireDeleted(t, actorData)
	expect("decoration refused")
	expect("explicit error")
	ctx, cancel := context.WithCancel(bg)
	defer cancel()
	stop = cancel
	rejected(t, onlyErr(r.Call(ctx, greet)), Cancelled)
	rejected(t, onlyErr(r.Call(bg, greet)), RuntimeFault)
	got := must(r.Call(bg, greet)).(Root)
	want(t, must(r.CopyString(got)), "hello!")
	want(t, visits, 6)
	rejected(t, onlyErr(r.Call(bg, greet)), InvalidArgument)
	ok(t, r.Close())
	requireDeleted(t, actorData)
}

func TestRetainedCallbackReentry(t *testing.T) {
	sourceOnly(t)
	m := game(t)
	var borrowed, retained Root
	var nested, terminal error
	count := 0
	visit := func(c *Context, args []any) (any, error) {
		borrowed = args[0].(Root)
		if retained == (Root{}) {
			retained = must(c.Retain(borrowed))
		}
		alias := *c
		err := c.WithActorData(func(data any) error {
			n := data.(*int)
			*n++
			nested = onlyErr(alias.CallCallback(borrowed, args[1]))
			return nil
		})
		if err != nil {
			return nil, err
		}
		runtime.GC()
		v, err := c.CallCallback(borrowed, args[1])
		if err != nil {
			terminal = err
			return int32(99), nil
		}
		return v, nil
	}
	sig := Signature{[]Type{CallbackRoot, I32}, I32}
	rejected(t, m.AddFunc("visit", sig, visit), InvalidArgument)
	ok(t, m.AddFunc("visit", sig, visit, Signature{[]Type{I32}, I32}))
	src := fixture("callback")
	p := own(t, must(install(t, m).CompileSource(bg, src)))
	r := runtimeWith(t, p, RuntimeOptions{Limits: &Limits{65536, 65536}, ActorData: &count})
	other := actorFor(t, p)
	run := bind(t, p, "run")
	live := must(r.NewString("preserved"))
	alias := must(r.CloneRoot(live))
	want(t, must(r.Call(bg, run, int32(2))), int32(13))
	want(t, count, 1)
	rejected(t, nested, InvalidState)
	want(t, must(r.CopyString(alias)), "preserved")
	rejected(t, onlyErr(r.CallCallback(bg, borrowed, int32(2))), InvalidState)
	rejected(t, onlyErr(other.CallCallback(bg, retained, int32(2))), InvalidState)
	copy := must(r.CloneRoot(retained))
	want(t, must(r.CallCallback(bg, copy, int32(2))), int32(13))
	src = strings.Replace(src, "    1", "    2", 1)
	src = strings.Replace(src, "10 + version()", "30 + version()", 1)
	ok(t, p.ReloadSource(bg, src))
	want(t, must(r.CallCallback(bg, retained, int32(2))), int32(14))
	want(t, must(r.Call(bg, run, int32(2))), int32(34))
	rejected(t, onlyErr(r.Call(bg, run, int32(1000000))), RuntimeFault)
	rejected(t, terminal, RuntimeFault)
	want(t, count, 3)
	want(t, must(r.CopyString(live)), "preserved")
	ok(t, r.DropRoot(retained))
	rejected(t, onlyErr(r.CallCallback(bg, retained, int32(2))), InvalidState)
}

type player struct {
	hp      int32
	commits int
	fail    string
}

func TestHostLifecycle(t *testing.T) {
	sourceOnly(t)
	m := game(t)
	drops := 0
	var cancelPrepare func()
	get := func(v any) (any, error) {
		p := v.(*player)
		if p.fail == "get" {
			panic("get")
		}
		return p.hp, nil
	}
	hp := Field{Name: "hp", Type: I32, Get: get,
		Prepare: func(v, x any) (any, error) {
			if cancelPrepare != nil {
				cancelPrepare()
			}
			if v.(*player).fail == "prepare" {
				panic("prepare")
			}
			if x.(int32) < 0 {
				return nil, errors.New("negative")
			}
			return x, nil
		},
		Commit: func(v, x any) {
			p := v.(*player)
			if p.fail == "commit" {
				panic("commit")
			}
			p.hp = x.(int32)
			p.commits++
		},
		DropPrepared: func(any) { drops++ },
	}
	ok(t, m.AddHostType("Actor", []Field{hp}))
	rejected(t, m.AddHostType("Actor", []Field{hp}), ConfigError)
	ok(t, m.AddHostType("Meter", []Field{{Name: "hp", Type: I32, Get: get}}))
	ok(t, m.AddHostMethod("Actor", Method{"add", Signature{[]Type{I32}, TypeUnit}, Unique, func(v any, args []any) (any, error) {
		p := v.(*player)
		if p.fail == "method" {
			panic("method")
		}
		p.hp += args[0].(int32)
		return Unit{}, nil
	}}))
	ok(t, m.AddHostMethod("Actor", Method{"read", Signature{Return: I32}, Shared, func(v any, _ []any) (any, error) { return get(v) }}))
	ok(t, m.AddHostMethod("Meter", Method{"read", Signature{Return: I32}, Shared, func(v any, _ []any) (any, error) { return v.(*player).hp + 100, nil }}))
	e := install(t, m)
	p := own(t, must(e.CompileSource(bg, fixture("host"))))
	other := actorFor(t, own(t, must(e.CompileSource(bg, fixture("host")))))
	r, b := actorFor(t, p), actorFor(t, p)
	rejected(t, onlyErr(p.BindHostType("game::Missing")), BindError)
	id, meter := own(t, must(p.BindHostType("game::Actor"))), own(t, must(p.BindHostType("game::Meter")))
	read, echo, readMeter := bind(t, p, "read"), bind(t, p, "echo"), bind(t, p, "other")
	update := own(t, must(p.Bind("update", Sync, &Signature{[]Type{HostRoot, I32}, I32})))
	scoped := own(t, must(p.Bind("update", Scoped, nil)))
	escape := own(t, must(p.Bind("echo", Scoped, nil)))
	obj := &player{hp: 4}
	rejected(t, onlyErr(other.RegisterHost(id, obj)), InvalidState)
	reg := own(t, must(r.RegisterHost(id, obj)))
	rejected(t, onlyErr(b.RootHost(reg)), InvalidState)
	rejected(t, b.RemoveHost(reg), InvalidState)
	ok(t, r.DropRoot(must(r.RootHost(reg))))
	proxy := must(r.RootHost(reg))
	rejected(t, onlyErr(b.Call(bg, read, proxy)), InvalidState)
	rejected(t, onlyErr(r.Call(bg, readMeter, proxy)), InvalidArgument)
	want(t, must(r.Call(bg, update, proxy, int32(18))), int32(20))
	want(t, drops, 1)
	alias := must(r.Call(bg, echo, proxy)).(Root)
	rejected(t, onlyErr(r.Call(bg, update, proxy, int32(-1))), HostCallbackError)
	want(t, must(r.Call(bg, read, alias)), int32(20))
	want(t, drops, 1)
	temp := &player{hp: 7}
	rejected(t, onlyErr(r.CallScoped(bg, scoped, id, obj, int32(1))), InvalidState)
	rejected(t, onlyErr(r.CallScoped(bg, scoped, meter, temp, int32(1))), InvalidArgument)
	rejected(t, onlyErr(r.CallScoped(bg, update, id, temp, int32(1))), BindError)
	rejected(t, onlyErr(r.CallScoped(bg, escape, id, temp)), HostCallbackError)
	want(t, must(r.CallScoped(bg, scoped, id, temp, int32(12))), int32(14))
	want(t, temp.commits, 1)
	want(t, drops, 2)
	if Capabilities().Has(Cancellation) {
		ctx, cancel := context.WithCancel(bg)
		defer cancel()
		// Trigger synchronously at the precise boundary between prepare and
		// receiver revalidation. Context watcher delivery is tested separately.
		token, stop := watch(ctx)
		defer stop()
		cancelPrepare = func() { trigger(token) }
		rejected(t, onlyErr(r.callScoped(token, scoped, id, temp, int32(99))), Cancelled)
		cancelPrepare = nil
		want(t, temp.hp, int32(14))
		want(t, temp.commits, 1)
		want(t, drops, 3)
	}
	ok(t, r.RemoveHost(reg))
	want(t, obj.hp, int32(20))
	want(t, obj.commits, 1)
	rejected(t, r.RemoveHost(reg), InvalidState)
	rejected(t, onlyErr(r.RootHost(reg)), InvalidState)
	for _, root := range []Root{proxy, alias} {
		rejected(t, onlyErr(r.Call(bg, read, root)), InvalidState)
	}
	replacement := own(t, must(r.RegisterHost(meter, &player{hp: 3})))
	meterRoot := must(r.RootHost(replacement))
	replacement.Close()
	want(t, must(r.Call(bg, readMeter, meterRoot)), int32(103))
	for _, fail := range []string{"get", "prepare", "method", "commit"} {
		temp.fail = fail
		rejected(t, onlyErr(r.CallScoped(bg, scoped, id, temp, int32(8))), HostCallbackError)
	}
	rejected(t, onlyErr(r.Call(bg, readMeter, meterRoot)), HostCallbackError)
}
