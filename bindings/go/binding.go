package kagari

import "sync"

// A provider may close the binding that brought it into Go. Defer destruction
// until the last native borrower returns, without locking across callbacks.
type binding[T comparable] struct {
	mu     sync.Mutex
	handle owner[T]
	users  int
	closed bool
}

func newBinding[T comparable](p T, destroy func(T)) *binding[T] {
	return &binding[T]{handle: owner[T]{p, destroy}}
}

func (b *binding[T]) borrow() T {
	b.mu.Lock()
	defer b.mu.Unlock()
	b.users++
	if b.closed {
		var zero T
		return zero
	}
	return b.handle.ptr
}

func (b *binding[T]) release() {
	b.mu.Lock()
	defer b.mu.Unlock()
	b.users--
	if b.closed && b.users == 0 {
		b.handle.Close()
	}
}

func (b *binding[T]) Close() {
	b.mu.Lock()
	defer b.mu.Unlock()
	b.closed = true
	if b.users == 0 {
		b.handle.Close()
	}
}
