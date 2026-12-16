/*
 * Copyright (c) 2001-2016 Stefan Marr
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

import (
	"cmp"
	"math"
)

// The two child indices let the red-black tree share mirrored rotations.
type rbNode[K, V any] struct {
	key    K
	value  V
	child  [2]*rbNode[K, V]
	parent *rbNode[K, V]
	red    bool
}

type rbTree[K interface{ compare(K) int }, V any] struct{ root *rbNode[K, V] }

func (x *rbNode[K, V]) side() int {
	if x.parent.child[0] == x {
		return 0
	}
	return 1
}

func (t *rbTree[K, V]) replace(x, y *rbNode[K, V]) {
	if x.parent == nil {
		t.root = y
	} else {
		x.parent.child[x.side()] = y
	}
	if y != nil {
		y.parent = x.parent
	}
}

// Promote the child on side d.
func (t *rbTree[K, V]) rotate(x *rbNode[K, V], d int) {
	y := x.child[d]
	x.child[d] = y.child[1-d]
	if x.child[d] != nil {
		x.child[d].parent = x
	}
	t.replace(x, y)
	y.child[1-d] = x
	x.parent = y
}

func (t *rbTree[K, V]) put(key K, value V) V {
	var parent *rbNode[K, V]
	link := &t.root
	for *link != nil {
		parent = *link
		switch key.compare(parent.key) {
		case -1:
			link = &parent.child[0]
		case 1:
			link = &parent.child[1]
		default:
			old := parent.value
			parent.value = value
			return old
		}
	}
	x := &rbNode[K, V]{key: key, value: value, parent: parent, red: true}
	*link = x
	for x != t.root && x.parent.red {
		p := x.parent
		g := p.parent
		d := p.side()
		uncle := g.child[1-d]
		if uncle != nil && uncle.red {
			p.red, uncle.red, g.red = false, false, true
			x = g
			continue
		}
		if x.side() != d {
			x = p
			t.rotate(x, 1-d)
		}
		x.parent.red = false
		g.red = true
		t.rotate(g, d)
	}
	t.root.red = false
	var zero V
	return zero
}

func (t *rbTree[K, V]) get(key K) V {
	for x := t.root; x != nil; {
		switch key.compare(x.key) {
		case -1:
			x = x.child[0]
		case 1:
			x = x.child[1]
		default:
			return x.value
		}
	}
	var zero V
	return zero
}

func (x *rbNode[K, V]) minimum() *rbNode[K, V] {
	for x != nil && x.child[0] != nil {
		x = x.child[0]
	}
	return x
}

func (x *rbNode[K, V]) successor() *rbNode[K, V] {
	if x.child[1] != nil {
		return x.child[1].minimum()
	}
	for x.parent != nil && x.side() == 1 {
		x = x.parent
	}
	return x.parent
}

func (t *rbTree[K, V]) each(visit func(K, V)) {
	for x := t.root.minimum(); x != nil; x = x.successor() {
		visit(x.key, x.value)
	}
}

type callSign struct{ id int32 }

func (s *callSign) compare(o *callSign) int { return cmp.Compare(s.id, o.id) }

type vec2 struct{ x, y float64 }

func (v *vec2) compare(w *vec2) int {
	if c := cmp.Compare(v.x, w.x); c != 0 {
		return c
	}
	return cmp.Compare(v.y, w.y)
}

func (v *vec2) plus(w *vec2) *vec2  { return &vec2{v.x + w.x, v.y + w.y} }
func (v *vec2) minus(w *vec2) *vec2 { return &vec2{v.x - w.x, v.y - w.y} }

type vec3 struct{ x, y, z float64 }

func (v *vec3) plus(w *vec3) *vec3  { return &vec3{v.x + w.x, v.y + w.y, v.z + w.z} }
func (v *vec3) minus(w *vec3) *vec3 { return &vec3{v.x - w.x, v.y - w.y, v.z - w.z} }
func (v *vec3) times(s float64) *vec3 {
	return &vec3{float64(v.x * s), float64(v.y * s), float64(v.z * s)}
}
func (v *vec3) dot(w *vec3) float64 {
	return float64(v.x*w.x) + float64(v.y*w.y) + float64(v.z*w.z)
}
func (v *vec3) squared() float64 { return v.dot(v) }

type aircraft struct {
	id  *callSign
	pos *vec3
}
type motion struct {
	id         *callSign
	start, end *vec3
}
type collision struct {
	first, second *callSign
	pos           *vec3
}

func overlaps(low, high float64) bool {
	return (low <= 1 && 1 <= high) || (low <= 0 && 0 <= high) || (0 <= low && high <= 1)
}

func (m *motion) intersection(other *motion) *vec3 {
	p, q := m.start, other.start
	u, v := m.end.minus(p), other.end.minus(q)
	a := v.minus(u).squared()
	if a == 0 {
		if math.Sqrt(q.minus(p).squared()) <= 1 {
			return p.plus(q).times(0.5)
		}
		return nil
	}
	b := 2 * p.minus(q).dot(u.minus(v))
	c := -1 + q.minus(p).squared()
	discr := float64(b*b) - float64(4*a*c)
	if discr < 0 {
		return nil
	}
	low := (-b - math.Sqrt(discr)) / (2 * a)
	high := (-b + math.Sqrt(discr)) / (2 * a)
	if low <= high && overlaps(low, high) {
		t := low
		if t <= 0 {
			t = 0
		}
		first, second := p.plus(u.times(t)), q.plus(v.times(t))
		hit := first.plus(second).times(0.5)
		if hit.x >= 0 && hit.x <= 1000 && hit.y >= 0 && hit.y <= 1000 && hit.z >= 0 && hit.z <= 10 {
			return hit
		}
	}
	return nil
}

const voxelSize = 2.0

func inVoxel(v *vec2, m *motion) bool {
	if v.x > 1000 || v.x < 0 || v.y > 1000 || v.y < 0 {
		return false
	}
	const r = 0.5
	x, y := m.start.x, m.start.y
	dx, dy := m.end.x-x, m.end.y-y
	lx, hx := (v.x-r-x)/dx, (v.x+voxelSize+r-x)/dx
	if dx < 0 {
		lx, hx = hx, lx
	}
	ly, hy := (v.y-r-y)/dy, (v.y+voxelSize+r-y)/dy
	if dy < 0 {
		ly, hy = hy, ly
	}
	return ((dx == 0 && v.x <= x+r && x-r <= v.x+voxelSize) || overlaps(lx, hx)) &&
		((dy == 0 && v.y <= y+r && y-r <= v.y+voxelSize) || overlaps(ly, hy)) &&
		(dx == 0 || dy == 0 || (ly <= hx && hx <= hy) || (ly <= lx && lx <= hy) || (lx <= ly && hy <= hx))
}

func voxelHash(p *vec3) *vec2 {
	x := voxelSize * float64(int32(p.x/voxelSize))
	y := voxelSize * float64(int32(p.y/voxelSize))
	if p.x < 0 {
		x -= voxelSize
	}
	if p.y < 0 {
		y -= voxelSize
	}
	return &vec2{x, y}
}

var horizontal = &vec2{voxelSize, 0}
var vertical = &vec2{0, voxelSize}

type voxelMap = rbTree[*vec2, *vector[*motion]]

func recurse(voxels *voxelMap, seen *rbTree[*vec2, bool], v *vec2, m *motion) {
	if !inVoxel(v, m) || seen.put(v, true) {
		return
	}
	group := voxels.get(v)
	if group == nil {
		group = new(vector[*motion])
		voxels.put(v, group)
	}
	group.append(m)
	recurse(voxels, seen, v.minus(horizontal), m)
	recurse(voxels, seen, v.plus(horizontal), m)
	recurse(voxels, seen, v.minus(vertical), m)
	recurse(voxels, seen, v.plus(vertical), m)
	recurse(voxels, seen, v.minus(horizontal).minus(vertical), m)
	recurse(voxels, seen, v.minus(horizontal).plus(vertical), m)
	recurse(voxels, seen, v.plus(horizontal).minus(vertical), m)
	recurse(voxels, seen, v.plus(horizontal).plus(vertical), m)
}

func reduceMotions(motions *vector[*motion]) *vector[*vector[*motion]] {
	var voxels voxelMap
	for _, m := range motions.items() {
		recurse(&voxels, new(rbTree[*vec2, bool]), voxelHash(m.start), m)
	}
	var result vector[*vector[*motion]]
	voxels.each(func(_ *vec2, group *vector[*motion]) {
		if len(group.items()) > 1 {
			result.append(group)
		}
	})
	return &result
}

type detector struct{ state rbTree[*callSign, *vec3] }

func (d *detector) handle(frame *vector[*aircraft]) *vector[*collision] {
	var motions vector[*motion]
	var seen rbTree[*callSign, bool]
	for _, a := range frame.items() {
		old := d.state.put(a.id, a.pos)
		seen.put(a.id, true)
		if old == nil {
			old = a.pos
		}
		motions.append(&motion{a.id, old, a.pos})
	}
	// Every simulated frame has the same fleet. Keep the full ordered
	// scan and membership checks, rejecting any unexpected disappearance.
	var missing vector[*callSign]
	d.state.each(func(id *callSign, _ *vec3) {
		if !seen.get(id) {
			missing.append(id)
		}
	})
	if len(missing.items()) != 0 {
		panic("incomplete CD frame")
	}
	var hits vector[*collision]
	for _, group := range reduceMotions(&motions).items() {
		for i, a := range group.items() {
			for _, b := range group.data[i+1:] {
				if pos := a.intersection(b); pos != nil {
					hits.append(&collision{a.id, b.id, pos})
				}
			}
		}
	}
	return &hits
}

func simulate(ids *vector[*callSign], t float64) *vector[*aircraft] {
	var frame vector[*aircraft]
	for i := 0; i < len(ids.data); i += 2 {
		frame.append(&aircraft{ids.data[i], &vec3{t, float64(math.Cos(t)*2) + float64(i*3), 10}})
		frame.append(&aircraft{ids.data[i+1], &vec3{t, float64(math.Sin(t)*2) + float64(i*3), 10}})
	}
	return &frame
}

func runCD(n int32) bool {
	var ids vector[*callSign]
	for i := range n {
		ids.append(&callSign{i})
	}
	var d detector
	var count int32
	for i := range 200 {
		hits := d.handle(simulate(&ids, float64(i)/10))
		count += int32(len(hits.items()))
	}
	return count == 10830
}
