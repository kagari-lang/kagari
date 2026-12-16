/*******************************************************************************
 * Copyright (c) 2015 Stefan Marr
 *
 * Permission is hereby granted, free of charge, to any person obtaining a copy
 * of this software and associated documentation files (the "Software"), to deal
 * in the Software without restriction, including without limitation the rights
 * to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
 * copies of the Software, and to permit persons to whom the Software is
 * furnished to do so, subject to the following conditions:
 *
 * The above copyright notice and this permission notice shall be included in all
 * copies or substantial portions of the Software.
 *
 * THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
 * IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
 * FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
 * AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
 * LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
 * OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
 * SOFTWARE.
 ******************************************************************************/
/*******************************************************************************
 * Copyright (c) 2013, 2015 EclipseSource.
 *
 * Permission is hereby granted, free of charge, to any person obtaining a copy
 * of this software and associated documentation files (the "Software"), to deal
 * in the Software without restriction, including without limitation the rights
 * to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
 * copies of the Software, and to permit persons to whom the Software is
 * furnished to do so, subject to the following conditions:
 *
 * The above copyright notice and this permission notice shall be included in all
 * copies or substantial portions of the Software.
 *
 * THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
 * IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
 * FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
 * AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
 * LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
 * OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
 * SOFTWARE.
 ******************************************************************************/

// Go adaptation of the pinned AWFY Java sources. See README.md.
package main

var rapInput string

// The benchmark uses ASCII strings. Keep one-character substrings, the
// capture buffer and the complete object tree, including numeric lexemes.
type jsonNumber struct{ text string }
type jsonString struct{ text string }
type jsonArray struct{ values vector[any] }
type jsonObject struct {
	names  vector[string]
	values vector[any]
	table  [32]int32
}

func jsonSlot(name string) int { return len(name) * 1402589 & 31 }

func (o *jsonObject) add(name string, value any) {
	i := len(o.names.data)
	var index int32
	if i < 255 {
		index = int32(i + 1)
	}
	o.table[jsonSlot(name)] = index
	o.names.append(name)
	o.values.append(value)
}

func (o *jsonObject) get(name string) any {
	i := o.table[jsonSlot(name)] - 1
	if i < 0 || o.names.data[i] != name {
		panic("missing JSON member")
	}
	return o.values.data[i]
}

type jsonParser struct {
	input, current string
	pos            int
}

func (p *jsonParser) read() {
	p.pos++
	if p.pos < len(p.input) {
		p.current = p.input[p.pos : p.pos+1]
	} else {
		p.current = ""
	}
}

func (p *jsonParser) take(ch string) bool {
	if p.current != ch {
		return false
	}
	p.read()
	return true
}

func (p *jsonParser) require(ch string) {
	if !p.take(ch) {
		panic("expected " + ch)
	}
}

func (p *jsonParser) space() {
	for p.current == " " || p.current == "\n" || p.current == "\r" || p.current == "\t" {
		p.read()
	}
}

func (p *jsonParser) quoted() string {
	p.require("\"")
	start := p.pos
	buf := ""
	for p.current != "\"" {
		switch p.current {
		case "":
			panic("unterminated string")
		case "\\":
			buf += p.input[start:p.pos]
			p.read()
			switch p.current {
			case "\"", "/", "\\":
				buf += p.current
			case "b":
				buf += "\b"
			case "f":
				buf += "\f"
			case "n":
				buf += "\n"
			case "r":
				buf += "\r"
			case "t":
				buf += "\t"
			default:
				panic("invalid escape")
			}
			p.read()
			start = p.pos
		default:
			p.read()
		}
	}
	text := p.input[start:p.pos]
	if buf != "" {
		text = buf + text
	}
	p.read()
	return text
}

func (p *jsonParser) digits() {
	start := p.pos
	for p.current >= "0" && p.current <= "9" {
		p.read()
	}
	if start == p.pos {
		panic("expected digit")
	}
}

func (p *jsonParser) number() *jsonNumber {
	start := p.pos
	p.take("-")
	if !p.take("0") {
		p.digits()
	}
	if p.take(".") {
		p.digits()
	}
	if p.take("e") || p.take("E") {
		if !p.take("+") {
			p.take("-")
		}
		p.digits()
	}
	return &jsonNumber{p.input[start:p.pos]}
}

func (p *jsonParser) array() *jsonArray {
	p.read()
	a := new(jsonArray)
	p.space()
	if !p.take("]") {
		for {
			p.space()
			a.values.append(p.value())
			p.space()
			if !p.take(",") {
				break
			}
		}
		p.require("]")
	}
	return a
}

func (p *jsonParser) object() *jsonObject {
	p.read()
	o := new(jsonObject)
	p.space()
	if !p.take("}") {
		for {
			p.space()
			key := p.quoted()
			p.space()
			p.require(":")
			p.space()
			o.add(key, p.value())
			p.space()
			if !p.take(",") {
				break
			}
		}
		p.require("}")
	}
	return o
}

func (p *jsonParser) value() any {
	switch p.current {
	case "{":
		return p.object()
	case "[":
		return p.array()
	case "\"":
		return &jsonString{p.quoted()}
	case "n":
		p.read()
		p.require("u")
		p.require("l")
		p.require("l")
		return nil
	case "t":
		p.read()
		p.require("r")
		p.require("u")
		p.require("e")
		return true
	case "f":
		p.read()
		p.require("a")
		p.require("l")
		p.require("s")
		p.require("e")
		return false
	default:
		return p.number()
	}
}

func runJSON(n int32) bool {
	for range n {
		p := jsonParser{input: rapInput, pos: -1}
		p.read()
		p.space()
		root, ok := p.value().(*jsonObject)
		p.space()
		if !ok || p.current != "" {
			return false
		}
		if _, ok := root.get("head").(*jsonObject); !ok {
			return false
		}
		if _, ok := root.get("operations").(*jsonArray); !ok {
			return false
		}
		if len(root.get("operations").(*jsonArray).values.data) != 156 {
			return false
		}
	}
	return true
}
