package kagari

import (
	"context"
	"errors"
	"runtime"
	"strings"
	"testing"
	"time"
)

type requests struct {
	slots     map[int32]*Completer
	text      string
	translate *Completer
}

func (h *requests) start(args []any, done *Completer) error {
	id := args[0].(int32)
	switch id {
	case -1:
		panic("startup failed")
	case -2:
		return errors.New("startup rejected")
	case -3:
		return nil
	}
	h.slots[id] = must(done.Retain())
	return nil
}

func (h *requests) reply(args []any, done *Completer) error {
	h.text = args[0].(string)
	h.translate = must(done.Retain())
	return nil
}

func asyncProgram(t *testing.T, source string, request, translate PendingFunc) *Program {
	sourceOnly(t)
	m := game(t)
	ok(t, m.AddPendingFunc("request", Signature{[]Type{I32}, I32}, request))
	ok(t, m.AddPendingFunc("translate", Signature{[]Type{String}, String}, translate))
	return own(t, must(install(t, m).CompileSource(bg, source)))
}

func setupAsync(t *testing.T, source string) (*requests, *Program, *Func) {
	h := &requests{slots: make(map[int32]*Completer)}
	t.Cleanup(func() {
		for _, ep := range h.slots {
			ep.Close()
		}
		if h.translate != nil {
			h.translate.Close()
		}
	})
	p := asyncProgram(t, source, h.start, h.reply)
	fetch := own(t, must(p.Bind("fetch", Async, &Signature{[]Type{I32}, I32})))
	return h, p, fetch
}

func drive(t *testing.T, r *Runtime, expected DriveStatus) {
	t.Helper()
	deadline := time.Now().Add(3 * time.Second)
	for time.Now().Before(deadline) {
		state := must(r.DriveReady())
		switch state {
		case Runnable:
			continue
		case Waiting, Idle:
			want(t, state, expected)
			return
		default:
			t.Fatalf("unknown drive state %d", state)
		}
	}
	t.Fatal("driver remained runnable")
}

func wake(t *testing.T, ch <-chan struct{}) {
	t.Helper()
	select {
	case <-ch:
	case <-time.After(3 * time.Second):
		t.Fatal("lost wake")
	}
}

func park(t *testing.T, r *Runtime, f *Func, h *requests, id int32) (*Task, *Completer) {
	t.Helper()
	task := must(r.Submit(bg, f, id))
	drive(t, r, Waiting)
	want(t, must(task.Poll()), false)
	ep := h.slots[id]
	if ep == nil || ep.IsCancelled() {
		t.Fatal("missing live producer")
	}
	return task, ep
}

func TestOneShotWakeAndPartialReadiness(t *testing.T) {
	h, p, fetch := setupAsync(t, fixture("async"))
	r := actorFor(t, p)
	drive(t, r, Idle)
	rejected(t, onlyErr(r.Submit(stopped(), fetch, int32(0))), Cancelled)
	drive(t, r, Idle)
	ctx, cancel := context.WithCancel(bg)
	first := must(r.Submit(ctx, fetch, int32(0)))
	cancel()
	second := must(r.Submit(bg, fetch, int32(1)))
	third := must(r.Submit(bg, fetch, int32(2)))
	want(t, len(h.slots), 0)
	drive(t, r, Waiting)
	want(t, len(h.slots), 3)
	rejected(t, onlyErr(first.TakeResult()), InvalidState)
	ch := must(r.ArmWaker())
	want(t, cap(ch), 1)
	want(t, must(r.ArmWaker()), ch)
	want(t, must(h.slots[1].Resolve(int32(41))), Accepted)
	wake(t, ch)
	want(t, must(second.Poll()), false)
	want(t, must(h.slots[1].Cancel()), AlreadyCompleted)
	drive(t, r, Waiting)
	want(t, must(first.Poll()), false)
	want(t, must(second.Poll()), true)
	want(t, must(third.Poll()), false)
	want(t, must(second.TakeResult()), int32(42))
	rejected(t, onlyErr(second.TakeResult()), InvalidState)
	// Queued before rearm: immediate notification, coalesced if already full.
	want(t, must(h.slots[2].Resolve(int32(42))), Accepted)
	want(t, len(ch), 0)
	must(r.ArmWaker())
	must(r.ArmWaker())
	wake(t, ch)
	drive(t, r, Waiting)
	want(t, must(third.TakeResult()), int32(43))
	must(r.ArmWaker())
	drive(t, r, Waiting)
	want(t, must(h.slots[0].Resolve(int32(40))), Accepted)
	wake(t, ch)
	drive(t, r, Idle)
	want(t, must(first.TakeResult()), int32(41))
}

func TestAsyncStringsAndFailures(t *testing.T) {
	h, p, fetch := setupAsync(t, fixture("async"))
	r := actorFor(t, p)
	reply := own(t, must(p.Bind("reply", Async, &Signature{[]Type{String}, String})))
	text := must(r.NewString("a\x00猫"))
	task := must(r.Submit(bg, reply, text))
	ok(t, r.DropRoot(text))
	drive(t, r, Waiting)
	runtime.GC()
	want(t, h.text, "a\x00猫")
	rejected(t, onlyErr(h.translate.Resolve("\xff")), InvalidArgument)
	rejected(t, onlyErr(h.translate.Resolve(text)), InvalidArgument)
	want(t, must(h.translate.Resolve("é\x00b")), Accepted)
	want(t, must(h.translate.Resolve("late")), AlreadyCompleted)
	drive(t, r, Idle)
	want(t, must(r.CopyString(must(task.TakeResult()).(Root))), "é\x00b")
	fail, ep := park(t, r, fetch, h, 0)
	rejected(t, onlyErr(ep.Resolve("bad")), InvalidArgument)
	want(t, must(ep.Reject("worker refused")), Accepted)
	drive(t, r, Idle)
	err := rejected(t, onlyErr(fail.TakeResult()), HostCallbackError)
	if !strings.Contains(err.Message, "worker refused") {
		t.Fatal(err)
	}
	rejected(t, onlyErr(fail.TakeResult()), InvalidState)
	for _, id := range []int32{-1, -2, -3} {
		task := must(r.Submit(bg, fetch, id))
		drive(t, r, Idle)
		expected := HostCallbackError
		if id == -3 {
			expected = Cancelled
		}
		rejected(t, onlyErr(task.TakeResult()), expected)
	}
}

func TestTaskCancellationAndDiscard(t *testing.T) {
	h, p, fetch := setupAsync(t, fixture("async"))
	r := actorFor(t, p)
	cold := must(r.Submit(bg, fetch, int32(0)))
	ok(t, cold.Cancel())
	drive(t, r, Idle)
	rejected(t, onlyErr(cold.TakeResult()), Cancelled)
	want(t, len(h.slots), 0)
	for id := int32(0); id < 5; id++ {
		task, producer := park(t, r, fetch, h, id)
		switch id {
		case 0:
			producer.Close()
		case 1:
			want(t, must(producer.Cancel()), Accepted)
			want(t, producer.IsCancelled(), true)
		case 2:
			want(t, must(producer.Resolve(int32(41))), Accepted)
			ok(t, task.Cancel())
		case 3:
			ok(t, task.Cancel())
		case 4:
			ok(t, task.Close())
			rejected(t, onlyErr(task.Poll()), InvalidState)
			want(t, must(producer.Resolve(int32(7))), Accepted)
			drive(t, r, Idle)
			continue
		}
		drive(t, r, Idle)
		rejected(t, onlyErr(task.TakeResult()), Cancelled)
		rejected(t, onlyErr(task.Poll()), InvalidState)
		if id == 3 {
			want(t, producer.IsCancelled(), true)
			want(t, must(producer.Resolve(int32(1))), Retired)
		}
	}
	task, ep := park(t, r, fetch, h, 6)
	ctx, cancel := context.WithTimeout(bg, 20*time.Millisecond)
	defer cancel()
	rejected(t, onlyErr(task.Await(ctx)), Cancelled)
	want(t, ep.IsCancelled(), true)
	drive(t, r, Idle)
}

func TestGoroutineRPC(t *testing.T) {
	sourceOnly(t)
	finished := make(chan completion, 1)
	start := make(chan struct{})
	request := func(args []any, c *Completer) error {
		worker := must(c.Retain())
		go func() {
			defer worker.Close()
			<-start
			v, err := worker.Resolve(args[0].(int32) + 1)
			finished <- completion{v, err}
		}()
		return nil
	}
	p := asyncProgram(t, fixture("async"), request, func([]any, *Completer) error { panic("unexpected translate") })
	fetch := own(t, must(p.Bind("fetch", Async, nil)))
	r := actorFor(t, p)
	ctx, cancel := context.WithTimeout(bg, 5*time.Second)
	defer cancel()
	for i := int32(0); i < 32; i++ {
		task := must(r.Submit(bg, fetch, i))
		drive(t, r, Waiting)
		// Alternate early and delayed delivery through the same actor wake channel.
		if i%2 == 0 {
			close(start)
		} else {
			ch := start
			time.AfterFunc(time.Millisecond, func() { close(ch) })
		}
		want(t, must(task.Await(ctx)), i+2)
		got := <-finished
		ok(t, got.err)
		want(t, got.outcome, Accepted)
		start = make(chan struct{})
	}
	drive(t, r, Idle)
}

func TestAdmittedBodyAfterReload(t *testing.T) {
	src := strings.Replace(fixture("async"), ".await + 1", ".await + 10 + current()", 1) + "\nfn current() -> i32 { 1 }\n"
	h, p, fetch := setupAsync(t, src)
	r := actorFor(t, p)
	original := must(r.Submit(bg, fetch, int32(0)))
	src = strings.Replace(src, "+ 10", "+ 30", 1)
	src = strings.Replace(src, "{ 1 }", "{ 2 }", 1)
	ok(t, p.ReloadSource(bg, src))
	fresh := must(r.Submit(bg, fetch, int32(1)))
	drive(t, r, Waiting)
	for _, ep := range h.slots {
		want(t, must(ep.Resolve(int32(0))), Accepted)
	}
	drive(t, r, Idle)
	want(t, must(original.TakeResult()), int32(12))
	want(t, must(fresh.TakeResult()), int32(32))
}
