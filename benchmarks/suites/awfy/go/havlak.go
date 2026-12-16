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
// Copyright 2011 Google Inc.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

// Go adaptation of the pinned AWFY Java sources. See README.md.
package main

type block struct {
	name    int
	in, out *vector[*block]
}

func (b *block) customHash() uint32 { return uint32(b.name) }

type edge struct{ from, to *block }

type cfg struct {
	blocks vector[*block]
	edges  vector[*edge]
	start  *block
}

func (g *cfg) node(i int) *block {
	if i >= len(g.blocks.data) || g.blocks.data[i] == nil {
		g.blocks.put(i, &block{i, newVector[*block](2), newVector[*block](2)})
	}
	b := g.blocks.data[i]
	if len(g.blocks.data) == 1 {
		g.start = b
	}
	return b
}

func (g *cfg) connect(from, to int) {
	a, b := g.node(from), g.node(to)
	a.out.append(b)
	b.in.append(a)
	g.edges.append(&edge{a, b})
}

func (g *cfg) diamond(i int) int {
	g.connect(i, i+1)
	g.connect(i, i+2)
	g.connect(i+1, i+3)
	g.connect(i+2, i+3)
	return i + 3
}

func (g *cfg) straight(i int) int {
	g.connect(i, i+1)
	return i + 1
}

func (g *cfg) baseLoop(i int) int {
	header := g.straight(i)
	first := g.diamond(header)
	next := g.straight(first)
	second := g.diamond(next)
	footer := g.straight(second)
	g.connect(second, next)
	g.connect(first, header)
	g.connect(footer, i)
	return g.straight(footer)
}

func (g *cfg) construct() {
	n := 2
	for range 10 {
		g.node(n + 1)
		g.connect(2, n+1)
		n++
		for range 10 {
			top := n
			n = g.straight(n)
			for range 5 {
				n = g.baseLoop(n)
			}
			bottom := g.straight(n)
			g.connect(n, top)
			n = bottom
		}
		g.connect(n, 1)
	}
}

type loop struct {
	blocks                  *vector[*block]
	children                *vector[*loop]
	parent                  *loop
	header                  *block
	reducible               bool
	counter, depth, nesting int
}

func (l *loop) setParent(parent *loop) {
	l.parent = parent
	parent.children.add(l)
}

func (l *loop) calculate(depth int) {
	l.depth = depth
	for _, child := range l.children.items() {
		child.calculate(depth + 1)
		l.nesting = max(l.nesting, child.nesting+1)
	}
}

type loopGraph struct {
	root  *loop
	loops vector[*loop]
}

func newLoopGraph() *loopGraph {
	g := new(loopGraph)
	g.root = g.create(nil, true)
	return g
}

func (g *loopGraph) create(header *block, reducible bool) *loop {
	l := &loop{header: header, reducible: reducible, counter: len(g.loops.data),
		blocks: newVector[*block](10), children: newVector[*loop](10)}
	if header != nil {
		l.blocks.add(header)
	}
	g.loops.append(l)
	return l
}

func (g *loopGraph) calculateNesting() {
	for _, l := range g.loops.items() {
		if l != g.root && l.parent == nil {
			l.setParent(g.root)
		}
	}
	g.root.calculate(0)
}

type unionNode struct {
	parent *unionNode
	bb     *block
	loop   *loop
	dfs    int
}

func (n *unionNode) findSet() *unionNode {
	var path vector[*unionNode]
	root := n
	for root != root.parent {
		if root.parent != root.parent.parent {
			path.append(root)
		}
		root = root.parent
	}
	// AWFY links to the receiver's parent, even when the root is higher.
	for _, node := range path.items() {
		node.parent = n.parent
	}
	return root
}

type blockClass uint8

const (
	nonHeader blockClass = iota
	reducible
	selfLoop
	irreducible
	dead
	unvisited = 1<<31 - 1
)

type loopFinder struct {
	nonBack, back vector[*vector[int]]
	number        *dictionary[*block, int]
	header, last  []int
	class         []blockClass
	nodes         []*unionNode
}

func (f *loopFinder) visit(b *block, i int) int {
	node := f.nodes[i]
	node.parent, node.bb, node.dfs = node, b, i
	f.number.put(b, i)
	last := i
	for _, to := range b.out.items() {
		if f.number.get(to) == unvisited {
			last = f.visit(to, last+1)
		}
	}
	f.last[i] = last
	return last
}

func (f *loopFinder) ancestor(w, v int) bool { return w <= v && v <= f.last[w] }

func (f *loopFinder) identifyEdges() {
	for w, node := range f.nodes {
		f.header[w], f.class[w] = 0, nonHeader
		if node.bb == nil {
			f.class[w] = dead
			continue
		}
		for _, from := range node.bb.in.items() {
			v := f.number.get(from)
			if v == unvisited {
				continue
			}
			if f.ancestor(w, v) {
				f.back.data[w].append(v)
			} else {
				f.nonBack.data[w].add(v)
			}
		}
	}
}

func (f *loopFinder) process(w int, graph *loopGraph) {
	var pool, work vector[*unionNode]
	for _, v := range f.back.data[w].items() {
		if v != w {
			pool.append(f.nodes[v].findSet())
		} else {
			f.class[w] = selfLoop
		}
	}
	for _, n := range pool.items() {
		work.append(n)
	}
	if len(pool.items()) > 0 {
		f.class[w] = reducible
	}
	for len(work.items()) > 0 {
		x := work.popFront()
		preds := f.nonBack.data[x.dfs]
		if len(preds.items()) > 32*1024 {
			panic("too many non-back predecessors")
		}
		for _, i := range preds.items() {
			y := f.nodes[i].findSet()
			if !f.ancestor(w, y.dfs) {
				f.class[w] = irreducible
				f.nonBack.data[w].add(y.dfs)
			} else if y.dfs != w && !pool.contains(y) {
				work.append(y)
				pool.append(y)
			}
		}
	}
	if len(pool.items()) == 0 && f.class[w] != selfLoop {
		return
	}
	header := f.nodes[w]
	l := graph.create(header.bb, f.class[w] != irreducible)
	header.loop = l
	for _, n := range pool.items() {
		f.header[n.dfs] = w
		n.parent = header
		if n.loop != nil {
			n.loop.setParent(l)
		} else {
			l.blocks.add(n.bb)
		}
	}
}

func (g *cfg) findLoops(graph *loopGraph) {
	size := len(g.blocks.data)
	f := loopFinder{number: newDictionary[*block, int](), header: make([]int, size),
		last: make([]int, size), class: make([]blockClass, size), nodes: make([]*unionNode, size)}
	for i := range size {
		f.nonBack.append(newVector[int](10))
		f.back.append(newVector[int](0))
		f.nodes[i] = new(unionNode)
	}
	for _, b := range g.blocks.items() {
		f.number.put(b, unvisited)
	}
	f.visit(g.start, 0)
	f.identifyEdges()
	for w := size - 1; w >= 0; w-- {
		if f.nodes[w].bb != nil {
			f.process(w, graph)
		}
	}
}

func runHavlak(n int32) bool {
	g := new(cfg)
	graph := newLoopGraph()
	g.node(0)
	g.baseLoop(0)
	g.node(1)
	g.connect(0, 2)
	for range n {
		g.findLoops(graph)
	}
	g.construct()
	g.findLoops(graph)
	// The extra full traversals use independent loop graphs.
	for range 50 {
		g.findLoops(newLoopGraph())
	}
	graph.calculateNesting()
	return len(graph.loops.data) == 6102 && len(g.blocks.data) == 5213
}
