package kagari

import (
	"bytes"
	"context"
	"errors"
	"os"
	"path/filepath"
	"reflect"
	"testing"
)

var bg = context.Background()

const fixtures = "../../crates/kagari-capi/tests/fixtures/"

var limits = Limits{8 << 20, 64 << 20}

func must[T any](v T, err error) T {
	if err != nil {
		panic(err)
	}
	return v
}

func onlyErr[T any](_ T, err error) error { return err }

func ok(t *testing.T, err error) {
	t.Helper()
	if err != nil {
		t.Fatal(err)
	}
}

func want(t *testing.T, got, expected any) {
	t.Helper()
	if !reflect.DeepEqual(got, expected) {
		t.Fatalf("got %#v (%T), want %#v (%T)", got, got, expected, expected)
	}
}

func rejected(t *testing.T, err error, kind Status) *Error {
	t.Helper()
	var e *Error
	if !errors.As(err, &e) || e.Kind != kind || e.Message == "" {
		t.Fatalf("got %v, want status %d", err, kind)
	}
	return e
}

func own[T interface{ Close() }](t *testing.T, v T) T { t.Helper(); t.Cleanup(v.Close); return v }

func artifact(name string) []byte { return must(os.ReadFile("../../target/ffi01/" + name)) }

func fixture(name string) string { return string(must(os.ReadFile(fixtures + name + ".kgr"))) }

func sourceOnly(t *testing.T) {
	t.Helper()
	if !Capabilities().Has(Source) {
		t.Skip("requires source compiler")
	}
}

func configured(t *testing.T) *Engine {
	b := own(t, must(NewEngineBuilder()))
	ok(t, b.SetJIT(JITOff))
	ok(t, b.SetLimits(limits))
	ok(t, b.RequirePatchSupport(true))
	return own(t, must(b.Build()))
}

func install(t *testing.T, m *ModuleBuilder) *Engine {
	b := own(t, must(NewEngineBuilder()))
	ok(t, b.AddModule(m))
	return own(t, must(b.Build()))
}

func load(t *testing.T, name string) *Program {
	return own(t, must(configured(t).LoadBytes(bg, artifact(name))))
}

func actorFor(t *testing.T, p *Program) *Runtime { return runtimeWith(t, p, RuntimeOptions{}) }

func runtimeWith(t *testing.T, p *Program, options RuntimeOptions) *Runtime {
	r := must(p.NewRuntime(options))
	t.Cleanup(func() { ok(t, r.Close()) })
	return r
}

func bind(t *testing.T, p *Program, name string) *Func { return own(t, must(p.Bind(name, Sync, nil))) }

func stopped() context.Context { ctx, cancel := context.WithCancel(bg); cancel(); return ctx }

func TestConfigurationAndPackages(t *testing.T) {
	b := own(t, must(NewEngineBuilder()))
	rejected(t, b.SetJIT(^JITMode(0)), InvalidArgument)
	rejected(t, b.EnableStd(^Std(0)), InvalidArgument)
	for _, mode := range []JITMode{JITTiered, JITEager} {
		err := b.SetJIT(mode)
		if Capabilities().Has(JIT) {
			ok(t, err)
		} else {
			rejected(t, err, Unsupported)
		}
	}
	if Capabilities().Has(Stdlib) {
		ok(t, b.EnableStd(StdMath|StdCollections))
		ok(t, b.EnableStd(StdAll))
	} else {
		rejected(t, b.EnableStd(StdAll), Unsupported)
	}
	first := own(t, must(b.Build()))
	eng := own(t, must(first.Clone()))
	first.Close()
	rejected(t, onlyErr(eng.LoadBytes(bg, nil)), VerifyError)
	app := own(t, must(eng.LoadBytes(bg, artifact("graph.kapp"))))
	base := artifact("graph-0.kbc")
	rejected(t, onlyErr(eng.LoadPackage(bg, base)), VerifyError)
	p := own(t, must(eng.LoadPackage(bg, base, artifact("graph-3.kbc"), artifact("graph-2.kbc"), artifact("graph-1.kbc"))))
	a := actorFor(t, app)
	r := runtimeWith(t, p, RuntimeOptions{Limits: &limits, FixedRevision: true})
	for _, actor := range []*Runtime{a, r} {
		v, failed, err := actor.RunEntry(bg)
		ok(t, err)
		want(t, failed, false)
		want(t, v, int32(42))
	}
	score := own(t, must(p.Bind("score", Sync, &Signature{Return: I32})))
	rejected(t, onlyErr(a.Call(bg, score)), InvalidState)
	want(t, must(r.Call(bg, score)), int32(42))
}

func TestEntryErrIsNotTrap(t *testing.T) {
	r := actorFor(t, load(t, "entry.kbc"))
	value, failed, err := r.RunEntry(bg)
	ok(t, err)
	want(t, value, int32(42))
	want(t, failed, false)
	msg, failed, err := r.RunEntry(bg)
	ok(t, err)
	want(t, failed, true)
	_, _, err = r.RunEntry(bg)
	trap := rejected(t, err, RuntimeFault)
	want(t, trap.Backtrace, "")
	want(t, must(r.CopyString(msg.(Root))), "rejected")
	ok(t, r.DropRoot(msg.(Root)))
	value, failed, err = r.RunEntry(bg)
	ok(t, err)
	want(t, value, int32(1))
	want(t, failed, false)
}

func TestSourceAndDeclarations(t *testing.T) {
	e := configured(t)
	dir := must(os.MkdirTemp(must(filepath.Abs("../../target")), "go-declarations-"))
	defer os.RemoveAll(dir)
	err := e.ExportDeclarations(filepath.Join(dir, "declarations"))
	p, fileErr := e.CompileFile(bg, fixtures+"v1.kgr")
	if !Capabilities().Has(Source) {
		rejected(t, err, Unsupported)
		rejected(t, fileErr, Unsupported)
		rejected(t, onlyErr(e.CompileSource(bg, fixture("v1"))), Unsupported)
		return
	}
	ok(t, err)
	ok(t, fileErr)
	own(t, p)
	if len(must(os.ReadFile(filepath.Join(dir, "std-profile.toml")))) == 0 {
		t.Fatal("empty std profile")
	}
	rejected(t, onlyErr(e.CompileSource(bg, "pub fn (")), CompileError)
	want(t, must(actorFor(t, p).Call(bg, bind(t, p, "version"))), int32(1))
}

func TestPatchContinuity(t *testing.T) {
	for _, name := range []string{"loaded", "reloaded"} {
		t.Run(name, func(t *testing.T) {
			e := configured(t)
			var p *Program
			initial := int32(2)
			if name == "reloaded" {
				sourceOnly(t)
				p = own(t, must(e.CompileSource(bg, fixture("v1"))))
				initial = 1
			} else {
				p = own(t, must(e.LoadBytes(bg, artifact("v2.kbc"))))
			}
			alias := own(t, must(p.Clone()))
			other := own(t, must(e.LoadBytes(bg, artifact("v2.kbc"))))
			r := actorFor(t, p)
			fixed := runtimeWith(t, p, RuntimeOptions{FixedRevision: true})
			version := bind(t, p, "version")
			saved := bind(t, p, "saved")
			want(t, must(r.Call(bg, version)), initial)
			want(t, must(r.Call(bg, saved)), 11*initial)
			if initial == 1 {
				rejected(t, alias.ReloadSource(bg, "pub fn ("), CompileError)
				want(t, must(r.Call(bg, version)), initial)
				ok(t, alias.ReloadSource(bg, fixture("v2")))
				want(t, must(r.Call(bg, saved)), int32(12))
			}
			digest := artifact(name + ".predecessor")
			want(t, must(p.PatchPredecessor()), digest)
			patch := artifact(name + ".patch")
			owner := ModuleIdentity{PackageID: string(artifact("owner"))}
			for _, wrong := range [][]ModuleIdentity{nil, {{PackageID: "unauthorized"}}, {{PackageID: owner.PackageID, Segments: []string{"wrong"}}}} {
				rejected(t, onlyErr(p.PreparePatch(bg, patch, wrong...)), ReloadConflict)
			}
			rejected(t, onlyErr(p.PreparePatch(bg, patch, ModuleIdentity{owner.PackageID, make([]string, 65)})), InvalidArgument)
			rejected(t, onlyErr(p.PreparePatch(bg, artifact("v2.kbc"), owner)), ReloadConflict)
			prepare := func() *PreparedUpdate { return own(t, must(p.PreparePatch(bg, patch, owner))) }
			prepare().Close()
			rejected(t, other.Publish(bg, prepare()), ReloadConflict)
			rejected(t, onlyErr(p.PreparePatch(stopped(), patch, owner)), Cancelled)
			d := prepare()
			rejected(t, alias.Publish(stopped(), d), Cancelled)
			rejected(t, p.Publish(bg, d), InvalidArgument)
			want(t, must(r.Call(bg, version)), int32(2))
			want(t, must(p.PatchPredecessor()), digest)
			stale, winner := prepare(), prepare()
			clear(patch)
			ok(t, alias.Publish(bg, winner))
			rejected(t, p.Publish(bg, stale), ReloadConflict)
			after := must(p.PatchPredecessor())
			if len(after) != 32 || bytes.Equal(after, digest) {
				t.Fatal("predecessor did not advance")
			}
			want(t, must(r.Call(bg, version)), int32(3))
			want(t, must(r.Call(bg, saved)), initial*10+3)
			want(t, must(fixed.Call(bg, version)), initial)
			expected := Unsupported
			if Capabilities().Has(Source) {
				expected = InvalidState
			}
			rejected(t, p.ReloadSource(bg, fixture("v2")), expected)
		})
	}
}
