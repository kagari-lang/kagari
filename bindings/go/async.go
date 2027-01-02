package kagari

// #include "bridge.h"
import "C"

import (
	"context"
	"unsafe"
)

type DriveStatus uint32

const (
	Idle     DriveStatus = C.KAGARI_DRIVE_IDLE
	Runnable DriveStatus = C.KAGARI_DRIVE_RUNNABLE
	Waiting  DriveStatus = C.KAGARI_DRIVE_WAITING
)

// Task observes a single submission. Use only on the runtime's goroutine.
type Task struct {
	rt *Runtime
	id C.kg_id
}

// Submit uses ctx for admission only. Use Cancel or Await for subsequent
// cancellation. No actor work runs on a producer goroutine.
func (r *Runtime) Submit(ctx context.Context, f *Func, args ...any) (*Task, error) {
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
	var id C.kg_id
	var e *C.KagariError
	ptr := f.borrow()
	defer f.release()
	s := C.kg_submit(r.id, ptr, unsafe.SliceData(vs), C.size_t(len(vs)), cancel, &id, &e)
	if err = r.check(s, e); err != nil {
		return nil, err
	}
	return &Task{r, id}, nil
}

func (r *Runtime) DriveReady() (DriveStatus, error) {
	if err := r.enter(); err != nil {
		return Idle, err
	}
	defer r.leave()
	var v C.KagariDriveStatus
	var e *C.KagariError
	s := C.kg_drive(r.id, &v, &e)
	return DriveStatus(v), r.check(s, e)
}

// ArmWaker installs a one-shot notification, which may fire synchronously.
// Re-arm, drive and re-check readiness before sleeping. The channel belongs
// to the actor; use a single consumer, and never close it.
func (r *Runtime) ArmWaker() (<-chan struct{}, error) {
	if err := r.enter(); err != nil {
		return nil, err
	}
	defer r.leave()
	data := box(r.wakeCh)
	var e *C.KagariError
	s := C.kg_arm(r.id, data, &e)
	if s != C.KAGARI_OK {
		C.kg_drop(data)
		return nil, r.check(s, e)
	}
	return r.wakeCh, nil
}

//export kgGoWake
func kgGoWake(id C.uintptr_t) {
	defer func() { recover() }()
	// A full channel already promises a drive. Never wait for the actor here.
	select {
	case unbox(id).(chan struct{}) <- struct{}{}:
	default:
	}
}

func (t *Task) Poll() (bool, error) {
	r := t.rt
	if err := r.enter(); err != nil {
		return false, err
	}
	defer r.leave()
	var ready C.bool
	var e *C.KagariError
	s := C.kg_poll(r.id, t.id, &ready, &e)
	return bool(ready), r.check(s, e)
}

func (t *Task) Cancel() error {
	r := t.rt
	if err := r.enter(); err != nil {
		return err
	}
	defer r.leave()
	var e *C.KagariError
	s := C.kg_cancel(r.id, t.id, &e)
	return r.check(s, e)
}

// Close discards observation without cancelling the work. A terminal take
// already consumed the task and the native free is then a no-op.
func (t *Task) Close() error {
	r := t.rt
	if err := r.enter(); err != nil {
		return err
	}
	defer r.leave()
	C.kg_discard(r.id, t.id)
	return nil
}

func (t *Task) TakeResult() (any, error) {
	r := t.rt
	if err := r.enter(); err != nil {
		return nil, err
	}
	defer r.leave()
	var v C.KagariVal
	var e *C.KagariError
	s := C.kg_take(r.id, t.id, &v, &e)
	return result(v, r.check(s, e))
}

// Await drives the actor until this task terminates, then consumes its outcome.
// On context cancellation, request cancellation and drive through retirement.
func (t *Task) Await(ctx context.Context) (any, error) {
	done := ctx.Done()
	for {
		ready, err := t.Poll()
		if err != nil {
			return nil, err
		}
		if ready {
			return t.TakeResult()
		}
		if done != nil && ctx.Err() != nil {
			if err = t.Cancel(); err != nil {
				return nil, err
			}
			done = nil
		}
		wake, err := t.rt.ArmWaker()
		if err != nil {
			return nil, err
		}
		state, err := t.rt.DriveReady()
		if err != nil {
			return nil, err
		}
		if state == Runnable {
			continue
		}
		ready, err = t.Poll()
		if err != nil {
			return nil, err
		}
		if ready {
			return t.TakeResult()
		}
		if state == Idle {
			return nil, failure(InvalidState, "idle driver with pending task")
		}
		select {
		case <-wake:
		case <-done:
		}
	}
}
