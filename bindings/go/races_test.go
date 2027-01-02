package kagari

import "testing"

type completion struct {
	outcome Outcome
	err     error
}

func compete(start <-chan struct{}, ep *Completer, cancel bool) <-chan completion {
	done := make(chan completion, 1)
	go func() {
		<-start
		var v Outcome
		var err error
		if cancel {
			v, err = ep.Cancel()
		} else {
			v, err = ep.Resolve(int32(40))
		}
		ep.Close()
		done <- completion{v, err}
	}()
	return done
}

func TestCompleterRace(t *testing.T) {
	h, p, fetch := setupAsync(t, fixture("async"))
	r := actorFor(t, p)
	for i := int32(0); i < 32; i++ {
		task, ep := park(t, r, fetch, h, i)
		start := make(chan struct{})
		rpc := compete(start, must(ep.Retain()), false)
		watchdog := compete(start, must(ep.Retain()), true)
		ep.Close()
		close(start)
		reply, stop := <-rpc, <-watchdog
		ok(t, reply.err)
		ok(t, stop.err)
		drive(t, r, Idle)
		if reply.outcome == Accepted {
			want(t, stop.outcome, AlreadyCompleted)
			want(t, must(task.TakeResult()), int32(41))
		} else {
			want(t, stop.outcome, Accepted)
			want(t, reply.outcome, AlreadyCompleted)
			rejected(t, onlyErr(task.TakeResult()), Cancelled)
		}
	}
}

func TestRetirementRace(t *testing.T) {
	h, p, fetch := setupAsync(t, fixture("async"))
	for i := int32(0); i < 64; i++ {
		r := actorFor(t, p)
		task, ep := park(t, r, fetch, h, i)
		must(r.ArmWaker())
		start := make(chan struct{})
		rpc := compete(start, must(ep.Retain()), false)
		close(start)
		if i%2 == 0 {
			ok(t, r.Close())
			rejected(t, onlyErr(task.Poll()), InvalidState)
		} else {
			ok(t, task.Cancel())
			drive(t, r, Idle)
			rejected(t, onlyErr(task.TakeResult()), Cancelled)
		}
		reply := <-rpc
		ok(t, reply.err)
		if reply.outcome != Accepted {
			want(t, reply.outcome, Retired)
			want(t, ep.IsCancelled(), true)
		}
		ep.Close()
		ok(t, r.Close())
	}
}
