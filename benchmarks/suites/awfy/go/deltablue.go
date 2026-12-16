/*
 * This benchmark is derived from Mario Wolczko's Java and Smalltalk version of
 * DeltaBlue.
 *
 * It is modified to use the SOM class library and Java 8 features.
 * License details:
 *   http://web.archive.org/web/20050825101121/http://www.sunlabs.com/people/mario/java_benchmarking/index.html
 */

// Go adaptation of the pinned AWFY Java sources. See README.md.
package main

type symbol struct{ hash uint32 }

func (s *symbol) customHash() uint32 { return s.hash }

type strength struct {
	symbol *symbol
	value  int32
}

var (
	required        = &symbol{1}
	preferred       = &symbol{3}
	strongDefault   = &symbol{4}
	normal          = &symbol{5}
	weakest         = &symbol{7}
	strengths       = makeStrengths()
	absoluteWeakest = strengths.get(weakest)
)

func makeStrengths() *dictionary[*symbol, *strength] {
	table := newDictionary[*symbol, *strength]()
	keys := []*symbol{{0}, required, {2}, preferred, strongDefault, normal, {6}, weakest}
	for i, v := range []int32{-10000, -800, -600, -400, -200, 0, 500, 10000} {
		table.put(keys[i], &strength{keys[i], v})
	}
	return table
}

type variable struct {
	value, mark  int32
	constraints  *vector[*constraint]
	determinedBy *constraint
	walk         *strength
	stay         bool
}

func newVariable(value int32) *variable {
	return &variable{value: value, constraints: newVector[*constraint](2), walk: absoluteWeakest, stay: true}
}

func (v *variable) consumers(visit func(*constraint)) {
	for _, c := range v.constraints.items() {
		if c != v.determinedBy && c.method != unsatisfied {
			visit(c)
		}
	}
}

type relation uint8

const (
	stay relation = iota
	edit
	equality
	scaleBy
)

type direction uint8

const (
	unsatisfied direction = iota
	unary
	forward
	backward
)

type constraint struct {
	kind                         relation
	method                       direction
	strength                     *strength
	first, second, scale, offset *variable
}

func (c *constraint) variables(visit func(*variable)) {
	visit(c.first)
	if c.second != nil {
		visit(c.second)
	}
	if c.kind == scaleBy {
		visit(c.scale)
		visit(c.offset)
	}
}

func (c *constraint) remove() {
	c.variables(func(v *variable) {
		v.constraints.remove(c)
		if v.determinedBy == c {
			v.determinedBy = nil
		}
	})
	c.method = unsatisfied
}

func (c *constraint) choose(mark int32) direction {
	a, b := c.first, c.second
	s := c.strength.value
	if b == nil {
		if a.mark != mark && s < a.walk.value {
			return unary
		}
	} else if a.mark == mark {
		if b.mark != mark && s < b.walk.value {
			return forward
		}
	} else if b.mark == mark || a.walk.value > b.walk.value {
		if s < a.walk.value {
			return backward
		}
	} else if s < b.walk.value {
		return forward
	}
	return unsatisfied
}

func (c *constraint) output() *variable {
	if c.method == forward {
		return c.second
	}
	return c.first
}

func (c *constraint) input() *variable {
	if c.method == forward {
		return c.first
	}
	if c.method == backward {
		return c.second
	}
	return nil
}

func (c *constraint) execute() {
	switch c.kind {
	case equality:
		if c.method == forward {
			c.second.value = c.first.value
		} else {
			c.first.value = c.second.value
		}
	case scaleBy:
		if c.method == forward {
			c.second.value = c.first.value*c.scale.value + c.offset.value
		} else {
			c.first.value = (c.second.value - c.offset.value) / c.scale.value
		}
	}
}

func (c *constraint) recalculate() {
	out := c.output()
	out.walk = c.strength
	if in := c.input(); in != nil {
		if in.walk.value > out.walk.value {
			out.walk = in.walk
		}
		out.stay = in.stay
		if c.kind == scaleBy {
			out.stay = out.stay && c.scale.stay && c.offset.stay
		}
	} else {
		out.stay = c.kind != edit
	}
	if out.stay {
		c.execute()
	}
}

type planner struct{ mark int32 }

func (p *planner) add(c *constraint, s *symbol) *constraint {
	c.strength = strengths.get(s)
	c.variables(func(v *variable) { v.constraints.append(c) })
	p.incrementalAdd(c)
	return c
}

func (p *planner) incrementalAdd(c *constraint) {
	p.mark++
	mark := p.mark
	for c != nil {
		c.method = c.choose(mark)
		if c.method == unsatisfied {
			if c.strength.symbol == required {
				panic("unsatisfied required constraint")
			}
			return
		}
		if in := c.input(); in != nil {
			in.mark = mark
		}
		if c.kind == scaleBy {
			c.scale.mark, c.offset.mark = mark, mark
		}
		out := c.output()
		overridden := out.determinedBy
		if overridden != nil {
			overridden.method = unsatisfied
		}
		out.determinedBy = c
		p.propagate(c, mark)
		out.mark = mark
		c = overridden
	}
}

func (p *planner) propagate(c *constraint, mark int32) {
	todo := single(c)
	for len(todo.items()) > 0 {
		d := todo.popFront()
		out := d.output()
		if out.mark == mark {
			p.incrementalRemove(c)
			panic("constraint cycle")
		}
		d.recalculate()
		out.consumers(todo.append)
	}
}

func (p *planner) incrementalRemove(c *constraint) {
	out := c.output()
	c.remove()
	out.determinedBy, out.walk, out.stay = nil, absoluteWeakest, true
	var pending vector[*constraint]
	todo := single(out)
	for len(todo.items()) > 0 {
		v := todo.popFront()
		for _, other := range v.constraints.items() {
			if other.method == unsatisfied {
				pending.append(other)
			}
		}
		v.consumers(func(other *constraint) {
			other.recalculate()
			todo.append(other.output())
		})
	}
	// Same strongest-first reinsertion as the Kagari plan.
	for i, item := range pending.data {
		j := i
		for j > 0 && item.strength.value < pending.data[j-1].strength.value {
			pending.data[j] = pending.data[j-1]
			j--
		}
		pending.data[j] = item
	}
	for _, other := range pending.items() {
		p.incrementalAdd(other)
	}
}

func (p *planner) destroy(c *constraint) {
	if c.method != unsatisfied {
		p.incrementalRemove(c)
	}
	c.remove()
}

func (p *planner) plan(inputs *vector[*constraint]) *vector[*constraint] {
	var todo vector[*constraint]
	for _, c := range inputs.items() {
		if c.kind == edit && c.method != unsatisfied {
			todo.append(c)
		}
	}
	p.mark++
	steps := newVector[*constraint](15)
	for len(todo.items()) > 0 {
		c := todo.popFront()
		out, in := c.output(), c.input()
		// Scale marks all three inputs but inherits binary plan eligibility.
		if out.mark != p.mark && (in == nil || in.mark == p.mark || in.stay || in.determinedBy == nil) {
			steps.append(c)
			out.mark = p.mark
			out.consumers(todo.append)
		}
	}
	return steps
}

func (p *planner) change(v *variable, value int32) {
	c := p.add(&constraint{kind: edit, first: v}, preferred)
	plan := p.plan(single(c))
	for range 10 {
		v.value = value
		for _, step := range plan.items() {
			step.execute()
		}
	}
	p.destroy(c)
}

func chainTest(n int32) bool {
	p := planner{mark: 1}
	vars := make([]*variable, n+1)
	for i := range vars {
		vars[i] = newVariable(0)
	}
	for i := range n {
		p.add(&constraint{kind: equality, first: vars[i], second: vars[i+1]}, required)
	}
	p.add(&constraint{kind: stay, first: vars[n]}, strongDefault)
	c := p.add(&constraint{kind: edit, first: vars[0]}, preferred)
	plan := p.plan(single(c))
	for i := range int32(100) {
		vars[0].value = i
		for _, step := range plan.items() {
			step.execute()
		}
		if vars[n].value != i {
			return false
		}
	}
	p.destroy(c)
	return true
}

func projectionTest(n int32) bool {
	p := planner{mark: 1}
	scale, offset := newVariable(10), newVariable(1000)
	var src, dst *variable
	var dests vector[*variable]
	for i := int32(1); i <= n; i++ {
		src, dst = newVariable(i), newVariable(i)
		dests.append(dst)
		p.add(&constraint{kind: stay, first: src}, normal)
		p.add(&constraint{kind: scaleBy, first: src, second: dst, scale: scale, offset: offset}, required)
	}
	p.change(src, 17)
	if dst.value != 1170 {
		return false
	}
	p.change(dst, 1050)
	if src.value != 5 {
		return false
	}
	p.change(scale, 5)
	for i := range n - 1 {
		if dests.data[i].value != (i+1)*5+1000 {
			return false
		}
	}
	p.change(offset, 2000)
	for i := range n - 1 {
		if dests.data[i].value != (i+1)*5+2000 {
			return false
		}
	}
	return true
}

func runDeltaBlue(n int32) bool { return chainTest(n) && projectionTest(n) }
