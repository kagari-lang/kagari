package kagari

// #include "bridge.h"
import "C"

import "sync"

// PendingFunc receives detached scalars and copied Go strings. Call Retain
// before handing the endpoint to each worker, then Close that worker's copy.
// Returning without a reply or retained worker cancels the pending operation.
type PendingFunc func(args []any, done *Completer) error

type Outcome uint32

const (
	Accepted         Outcome = C.KAGARI_COMPLETE_ACCEPTED
	AlreadyCompleted Outcome = C.KAGARI_COMPLETE_ALREADY_COMPLETED
	Retired          Outcome = C.KAGARI_COMPLETE_RETIRED
)

// Completer and its cloned producer token are independent of the actor's
// lifetime. No actor-local values are accepted by Resolve.
type Completer struct{ *endpoint }

type endpoint struct {
	mu     sync.RWMutex
	ptr    *C.KagariCompleter
	cancel *C.KagariCancel
}

func retain(ptr *C.KagariCompleter, cancel *C.KagariCancel) (*Completer, error) {
	if ptr == nil {
		return nil, failure(InvalidState, "closed completer")
	}
	ep := &endpoint{ptr: C.kagari_completer_retain(ptr), cancel: C.kagari_cancel_clone(cancel)}
	if ep.ptr == nil || ep.cancel == nil {
		C.kagari_completer_release(ep.ptr)
		C.kagari_cancel_free(ep.cancel)
		return nil, failure(InvalidState, "cannot retain producer")
	}
	return &Completer{ep}, nil
}

func (c *Completer) Retain() (*Completer, error) {
	c.mu.RLock()
	defer c.mu.RUnlock()
	return retain(c.ptr, c.cancel)
}

func (c *Completer) IsCancelled() bool {
	c.mu.RLock()
	defer c.mu.RUnlock()
	return c.cancel == nil || bool(C.kagari_cancel_is_cancelled(c.cancel))
}

func (c *Completer) Close() {
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.ptr == nil {
		return
	}
	C.kagari_completer_release(c.ptr)
	C.kagari_cancel_free(c.cancel)
	c.ptr = nil
	c.cancel = nil
}

func (c *Completer) Resolve(x any) (Outcome, error) {
	c.mu.RLock()
	defer c.mu.RUnlock()
	if c.ptr == nil {
		return 0, failure(InvalidState, "closed completer")
	}
	var out C.KagariCompleteOutcome
	var e *C.KagariError
	var status C.KagariStatus
	if str, ok := x.(string); ok {
		var a arena
		defer a.free()
		status = C.kagari_completer_resolve_bytes(c.ptr, a.str(str), &out, &e)
	} else {
		v, err := encode(x)
		if err != nil {
			return 0, err
		}
		status = C.kagari_completer_resolve_val(c.ptr, v, &out, &e)
	}
	return Outcome(out), check(status, e)
}

func (c *Completer) Reject(message string) (Outcome, error) {
	c.mu.RLock()
	defer c.mu.RUnlock()
	if c.ptr == nil {
		return 0, failure(InvalidState, "closed completer")
	}
	var a arena
	defer a.free()
	var out C.KagariCompleteOutcome
	var e *C.KagariError
	s := C.kagari_completer_reject(c.ptr, a.str(message), &out, &e)
	return Outcome(out), check(s, e)
}

func (c *Completer) Cancel() (Outcome, error) {
	c.mu.RLock()
	defer c.mu.RUnlock()
	if c.ptr == nil {
		return 0, failure(InvalidState, "closed completer")
	}
	var out C.KagariCompleteOutcome
	var e *C.KagariError
	s := C.kagari_completer_cancel(c.ptr, &out, &e)
	return Outcome(out), check(s, e)
}

//export kgGoPending
func kgGoPending(id C.uintptr_t, args *C.KagariVal, n C.size_t, cancel *C.KagariCancel, ptr *C.KagariCompleter) (status C.KagariStatus) {
	defer recoverStatus(&status)
	done, err := retain(ptr, cancel)
	if err != nil {
		return C.KAGARI_ERR_HOST_CALLBACK
	}
	defer done.Close()
	if err = unbox(id).(PendingFunc)(snapshot(args, n), done); err != nil {
		if outcome, e := done.Reject(err.Error()); e != nil || outcome != Accepted {
			return C.KAGARI_ERR_HOST_CALLBACK
		}
	}
	return C.KAGARI_OK
}
