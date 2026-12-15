// This benchmark has been modified based on the SOM benchmark.
//
// Copyright (C) 2004-2013 Brent Fulgham
//
// All rights reserved.
//
// Redistribution and use in source and binary forms, with or without
// modification, are permitted provided that the following conditions are met:
//
//   * Redistributions of source code must retain the above copyright notice,
//     this list of conditions and the following disclaimer.
//
//   * Redistributions in binary form must reproduce the above copyright notice,
//     this list of conditions and the following disclaimer in the documentation
//     and/or other materials provided with the distribution.
//
//   * Neither the name of "The Computer Language Benchmarks Game" nor the name
//     of "The Computer Language Shootout Benchmarks" nor the names of its
//     contributors may be used to endorse or promote products derived from this
//     software without specific prior written permission.
//
// THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
// AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
// IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
// DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT OWNER OR CONTRIBUTORS BE LIABLE
// FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
// DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
// SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
// CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY,
// OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
// OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.

// The Computer Language Benchmarks Game
// http://benchmarksgame.alioth.debian.org
//
//  contributed by Karl von Laudermann
//  modified by Jeremy Echols
//  modified by Detlef Reichl
//  modified by Joseph LaFata
//  modified by Peter Zotov

// http://benchmarksgame.alioth.debian.org/u64q/program.php?test=mandelbrot&lang=yarv&id=3

// Local Go adaptations of Mandelbrot and NBody. See README.md.
package main

import "math"

// Force IEEE binary64 rounding before a subsequent addition. Go permits
// fused multiply-add unless an explicit conversion requires rounding.
func product(x, y float64) float64 { return float64(x * y) }

func runMandelbrot(size int32) bool {
	var sum, acc, bits int32
	for y := int32(0); y < size; y++ {
		ci := 2*float64(y)/float64(size) - 1
		for x := int32(0); x < size; x++ {
			var rr, zi, ii float64
			cr := 2*float64(x)/float64(size) - 1.5
			var escape int32
			for z := 0; z < 50 && escape == 0; z++ {
				zr := rr - ii + cr
				zi = product(2*zr, zi) + ci
				rr = product(zr, zr)
				ii = product(zi, zi)
				if rr+ii > 4 {
					escape = 1
				}
			}
			acc = (acc << 1) + escape
			bits++
			if bits == 8 {
				sum += acc
				acc, bits = 0, 0
			} else if x == size-1 {
				sum += acc << (8 - bits)
				acc, bits = 0, 0
			}
		}
	}
	return size == 500 && sum == 3233055
}

/* The Computer Language Benchmarks Game
 * http://shootout.alioth.debian.org/
 *
 * Based on nbody.java and adapted based on the SOM version.
 */
// Revised BSD license and attribution in ../../../upstream/awfy/LICENSE.md.
type body struct {
	x, y, z, vx, vy, vz, mass float64
}

type system []*body

func newSystem() system {
	pi := 3.141592653589793
	solarMass := 4 * pi * pi
	planet := func(x, y, z, vx, vy, vz, mass float64) *body {
		return &body{x, y, z, product(vx, 365.24), product(vy, 365.24), product(vz, 365.24), product(mass, solarMass)}
	}
	bodies := system{
		planet(0, 0, 0, 0, 0, 0, 1),
		planet(
			4.84143144246472090e+00,
			-1.16032004402742839e+00,
			-1.03622044471123109e-01,
			1.66007664274403694e-03,
			7.69901118419740425e-03,
			-6.90460016972063023e-05,
			9.54791938424326609e-04),
		planet(
			8.34336671824457987e+00,
			4.12479856412430479e+00,
			-4.03523417114321381e-01,
			-2.76742510726862411e-03,
			4.99852801234917238e-03,
			2.30417297573763929e-05,
			2.85885980666130812e-04),
		planet(
			1.28943695621391310e+01,
			-1.51111514016986312e+01,
			-2.23307578892655734e-01,
			2.96460137564761618e-03,
			2.37847173959480950e-03,
			-2.96589568540237556e-05,
			4.36624404335156298e-05),
		planet(
			1.53796971148509165e+01,
			-2.59193146099879641e+01,
			1.79258772950371181e-01,
			2.68067772490389322e-03,
			1.62824170038242295e-03,
			-9.51592254519715870e-05,
			5.15138902046611451e-05),
	}
	var px, py, pz float64
	for _, b := range bodies {
		px += product(b.vx, b.mass)
		py += product(b.vy, b.mass)
		pz += product(b.vz, b.mass)
	}
	sun := bodies[0]
	sun.vx, sun.vy, sun.vz = -(px / solarMass), -(py / solarMass), -(pz / solarMass)
	return bodies
}

func squared(x, y, z float64) float64 {
	return product(x, x) + product(y, y) + product(z, z)
}

func (s system) advance(dt float64) {
	for i, a := range s {
		for j := i + 1; j < len(s); j++ {
			b := s[j]
			dx, dy, dz := a.x-b.x, a.y-b.y, a.z-b.z
			d2 := squared(dx, dy, dz)
			distance := math.Sqrt(d2)
			mag := dt / (d2 * distance)
			a.vx -= product(dx*b.mass, mag)
			a.vy -= product(dy*b.mass, mag)
			a.vz -= product(dz*b.mass, mag)
			b.vx += product(dx*a.mass, mag)
			b.vy += product(dy*a.mass, mag)
			b.vz += product(dz*a.mass, mag)
		}
	}
	for _, b := range s {
		b.x += product(dt, b.vx)
		b.y += product(dt, b.vy)
		b.z += product(dt, b.vz)
	}
}

func (s system) energy() float64 {
	var energy float64
	for i, a := range s {
		energy += product(0.5*a.mass, squared(a.vx, a.vy, a.vz))
		for j := i + 1; j < len(s); j++ {
			b := s[j]
			distance := math.Sqrt(squared(a.x-b.x, a.y-b.y, a.z-b.z))
			energy -= (a.mass * b.mass) / distance
		}
	}
	return energy
}

func runNBody(n int32) bool {
	bodies := newSystem()
	for i := int32(0); i < n; i++ {
		bodies.advance(0.01)
	}
	return n == 250000 && bodies.energy() == -0.1690859889909308
}
