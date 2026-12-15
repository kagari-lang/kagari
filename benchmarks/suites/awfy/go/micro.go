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

// Local Go adaptations of AWFY Java and som/Random. See README.md.
package main

import "runtime"

type random int32

func (r *random) next() int32 {
	*r = (*r*1309 + 13849) & 65535
	return int32(*r)
}

func sieve(flags []bool, size int32) int32 {
	var count int32
	for i := int32(2); i <= size; i++ {
		if flags[i-1] {
			count++
			for k := i + i; k <= size; k += i {
				flags[k-1] = false
			}
		}
	}
	return count
}

func runSieve(n int32) bool {
	for ; n > 0; n-- {
		flags := make([]bool, 5000)
		for i := range flags {
			flags[i] = true
		}
		if sieve(flags, 5000) != 669 {
			return false
		}
	}
	return true
}

type board struct {
	freeRows, freeMaxs, freeMins []bool
	queenRows                    []int32
}

func free(n int) []bool {
	rows := make([]bool, n)
	for i := range rows {
		rows[i] = true
	}
	return rows
}

func (b *board) set(r, c int32, value bool) {
	b.freeRows[r] = value
	b.freeMaxs[c+r] = value
	b.freeMins[c-r+7] = value
}

func (b *board) place(c int32) bool {
	for r := int32(0); r < 8; r++ {
		if b.freeRows[r] && b.freeMaxs[c+r] && b.freeMins[c-r+7] {
			b.queenRows[r] = c
			b.set(r, c, false)
			if c == 7 || b.place(c+1) {
				return true
			}
			b.set(r, c, true)
		}
	}
	return false
}

func runQueens(n int32) bool {
	var b board
	for ; n > 0; n-- {
		for i := 0; i < 10; i++ {
			b.freeRows, b.freeMaxs, b.freeMins = free(8), free(16), free(16)
			b.queenRows = make([]int32, 8)
			for r := range b.queenRows {
				b.queenRows[r] = -1
			}
			if !b.place(0) {
				return false
			}
		}
	}
	return true
}

type permutation struct {
	count  int32
	values []int32
}

func (p *permutation) swap(i, j int32) {
	p.values[i], p.values[j] = p.values[j], p.values[i]
}

func (p *permutation) permute(n int32) {
	p.count++
	if n != 0 {
		k := n - 1
		p.permute(k)
		for i := k; i >= 0; i-- {
			p.swap(k, i)
			p.permute(k)
			p.swap(k, i)
		}
	}
}

func runPermute(n int32) bool {
	for ; n > 0; n-- {
		p := permutation{values: make([]int32, 6)}
		p.permute(6)
		if p.count != 8660 {
			return false
		}
	}
	return true
}

type element struct {
	value int32
	next  *element
}

func makeList(n int32) *element {
	if n == 0 {
		return nil
	}
	return &element{n, makeList(n - 1)}
}

func (x *element) sum() int32 {
	if x.next == nil {
		return x.value
	}
	return x.value + x.next.sum()
}

func (x *element) length() int32 {
	if x.next == nil {
		return 1
	}
	return 1 + x.next.length()
}

func shorter(x, y *element) bool {
	for y != nil {
		if x == nil {
			return true
		}
		x, y = x.next, y.next
	}
	return false
}

type list struct{ count int32 }

func (l *list) tak(x, y, z *element) *element {
	l.count++
	if shorter(y, x) {
		return l.tak(l.tak(x.next, y, z), l.tak(y.next, z, x), l.tak(z.next, x, y))
	}
	return z
}

func runList(n int32) bool {
	for ; n > 0; n-- {
		var l list
		x := l.tak(makeList(15), makeList(10), makeList(6))
		if x.length()+x.sum() != 65 || l.count != 2809 {
			return false
		}
	}
	return true
}

type disk struct {
	size int32
	next *disk
}

type towers struct {
	piles []*disk
	moves int32
}

func (t *towers) push(d *disk, pile int32) {
	top := t.piles[pile]
	if top != nil && d.size >= top.size {
		panic("invalid disk order")
	}
	d.next = top
	t.piles[pile] = d
}

func (t *towers) pop(pile int32) *disk {
	top := t.piles[pile]
	if top == nil {
		panic("empty pile")
	}
	t.piles[pile] = top.next
	top.next = nil
	return top
}

func (t *towers) moveTop(from, to int32) {
	t.push(t.pop(from), to)
	t.moves++
}

func (t *towers) move(n, from, to int32) {
	if n == 1 {
		t.moveTop(from, to)
	} else {
		other := 3 - from - to
		t.move(n-1, from, other)
		t.moveTop(from, to)
		t.move(n-1, other, to)
	}
}

func runTowers(n int32) bool {
	for ; n > 0; n-- {
		t := towers{piles: make([]*disk, 3)}
		// AWFY pushes disks 13 through 0 but moves only 13.
		for i := int32(13); i >= 0; i-- {
			t.push(&disk{size: i}, 0)
		}
		t.move(13, 0, 1)
		if t.moves != 8191 {
			return false
		}
	}
	return true
}

type ball struct {
	x, y, vx, vy int32
}

func abs(x int32) int32 {
	if x < 0 {
		return -x
	}
	return x
}

func (b *ball) bounce() bool {
	bounced := false
	b.x += b.vx
	b.y += b.vy
	if b.x > 500 {
		b.x, b.vx, bounced = 500, -abs(b.vx), true
	}
	if b.x < 0 {
		b.x, b.vx, bounced = 0, abs(b.vx), true
	}
	if b.y > 500 {
		b.y, b.vy, bounced = 500, -abs(b.vy), true
	}
	if b.y < 0 {
		b.y, b.vy, bounced = 0, abs(b.vy), true
	}
	return bounced
}

func runBounce(n int32) bool {
	for ; n > 0; n-- {
		rng := random(74755)
		balls := make([]*ball, 100)
		for i := range balls {
			balls[i] = &ball{rng.next() % 500, rng.next() % 500, rng.next()%300 - 150, rng.next()%300 - 150}
		}
		var bounces int32
		for i := 0; i < 50; i++ {
			for _, b := range balls {
				if b.bounce() {
					bounces++
				}
			}
		}
		if bounces != 1331 {
			return false
		}
	}
	return true
}

type storage struct{ count int32 }

type tree []tree

func (s *storage) build(depth int32, rng *random) tree {
	s.count++
	if depth == 1 {
		return make(tree, rng.next()%10+1)
	}
	children := make(tree, 4)
	for i := range children {
		children[i] = s.build(depth-1, rng)
	}
	return children
}

func runStorage(n int32) bool {
	for ; n > 0; n-- {
		rng := random(74755)
		var s storage
		root := s.build(7, &rng)
		runtime.KeepAlive(root)
		if s.count != 5461 {
			return false
		}
	}
	return true
}

// A separate diagnostic has one pointer per slot and an extra slice
// descriptor per node. Only the cold builds include the switch.
type refs []*refs

const coldWidth = 0

func (s *storage) buildRefs(depth int32, rng *random) *refs {
	s.count++
	if depth == 1 {
		pick := rng.next()%10 + 1
		if coldWidth == 0 {
			leaf := make(refs, pick)
			return &leaf
		}
		switch pick {
		case 0:
			leaf := make(refs, coldWidth)
			return &leaf
		case 1:
			return &refs{nil}
		case 2:
			return &refs{nil, nil}
		case 3:
			return &refs{nil, nil, nil}
		case 4:
			return &refs{nil, nil, nil, nil}
		case 5:
			return &refs{nil, nil, nil, nil, nil}
		case 6:
			return &refs{nil, nil, nil, nil, nil, nil}
		case 7:
			return &refs{nil, nil, nil, nil, nil, nil, nil}
		case 8:
			return &refs{nil, nil, nil, nil, nil, nil, nil, nil}
		case 9:
			return &refs{nil, nil, nil, nil, nil, nil, nil, nil, nil}
		default:
			return &refs{nil, nil, nil, nil, nil, nil, nil, nil, nil, nil}
		}
	}
	children := make(refs, 4)
	for i := range children {
		children[i] = s.buildRefs(depth-1, rng)
	}
	return &children
}

func runRefs(n int32) bool {
	for ; n > 0; n-- {
		rng := random(74755)
		var s storage
		root := s.buildRefs(7, &rng)
		runtime.KeepAlive(root)
		if s.count != 5461 {
			return false
		}
	}
	return true
}
