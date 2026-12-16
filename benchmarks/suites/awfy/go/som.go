/* This code is based on the SOM class library.
 *
 * Copyright (c) 2001-2016 see AUTHORS.md file
 *
 * Permission is hereby granted, free of charge, to any person obtaining a copy
 * of this software and associated documentation files (the 'Software'), to deal
 * in the Software without restriction, including without limitation the rights
 * to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
 * copies of the Software, and to permit persons to whom the Software is
 * furnished to do so, subject to the following conditions:
 *
 * The above copyright notice and this permission notice shall be included in
 * all copies or substantial portions of the Software.
 *
 * THE SOFTWARE IS PROVIDED 'AS IS', WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
 * IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
 * FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
 * AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
 * LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
 * OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN
 * THE SOFTWARE.
 */

// Go adaptation of the pinned AWFY Java sources. See README.md.
package main

// Absolute indices survive FIFO removal. SOM doubles capacity and retains
// removed slots until the backing store is replaced.
type vector[T comparable] struct {
	data  []T
	first int
}

func newVector[T comparable](capacity int) *vector[T] {
	return &vector[T]{data: make([]T, 0, capacity)}
}

func single[T comparable](item T) *vector[T] {
	return &vector[T]{data: []T{item}}
}

func (v *vector[T]) items() []T { return v.data[v.first:] }

func (v *vector[T]) put(i int, item T) {
	if i >= cap(v.data) {
		size := cap(v.data)
		if size == 0 {
			size = max(i+1, 10)
		}
		for size <= i {
			size *= 2
		}
		next := make([]T, len(v.data), size)
		copy(next, v.data)
		v.data = next
	}
	if i >= len(v.data) {
		v.data = v.data[:i+1]
	}
	v.data[i] = item
}

func (v *vector[T]) append(item T) { v.put(len(v.data), item) }

func (v *vector[T]) popFront() T {
	item := v.data[v.first]
	v.first++
	return item
}

func (v *vector[T]) remove(item T) {
	if len(v.items()) == 0 {
		return
	}
	next := make([]T, 0, cap(v.data))
	for _, x := range v.items() {
		if x != item {
			next = append(next, x)
		}
	}
	v.data, v.first = next, 0
}

func (v *vector[T]) contains(item T) bool {
	for _, x := range v.items() {
		if x == item {
			return true
		}
	}
	return false
}

// SOM sets search linearly and start with ten slots.
func (v *vector[T]) add(item T) {
	if !v.contains(item) {
		v.append(item)
	}
}

type identityKey interface {
	comparable
	customHash() uint32
}

type entry[K identityKey, V any] struct {
	hash  uint32
	key   K
	value V
	next  *entry[K, V]
}

type dictionary[K identityKey, V any] struct {
	buckets []*entry[K, V]
	size    int
}

func newDictionary[K identityKey, V any]() *dictionary[K, V] {
	return &dictionary[K, V]{buckets: make([]*entry[K, V], 16)}
}

func (d *dictionary[K, V]) bucket(key K) (uint32, int) {
	hash := key.customHash()
	hash ^= hash >> 16
	return hash, int(hash) & (len(d.buckets) - 1)
}

func (d *dictionary[K, V]) get(key K) V {
	hash, i := d.bucket(key)
	for e := d.buckets[i]; e != nil; e = e.next {
		if e.hash == hash && e.key == key {
			return e.value
		}
	}
	panic("missing SOM dictionary key")
}

func (d *dictionary[K, V]) put(key K, value V) {
	hash, i := d.bucket(key)
	link := &d.buckets[i]
	for *link != nil {
		e := *link
		if e.hash == hash && e.key == key {
			e.value = value
			return
		}
		link = &e.next
	}
	*link = &entry[K, V]{hash: hash, key: key, value: value}
	d.size++
	if d.size > len(d.buckets) {
		d.resize()
	}
}

// Split each chain without reversing insertion order.
func (d *dictionary[K, V]) resize() {
	old := d.buckets
	d.buckets = make([]*entry[K, V], len(old)*2)
	for i, e := range old {
		lo, hi := &d.buckets[i], &d.buckets[i+len(old)]
		for e != nil {
			if int(e.hash)&len(old) == 0 {
				*lo = e
				lo = &e.next
			} else {
				*hi = e
				hi = &e.next
			}
			e = e.next
		}
		*lo, *hi = nil, nil
	}
}
