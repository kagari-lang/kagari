// Package main runs local Go ports of the AWFY cases at official sizes.
package main

import (
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"strconv"
	"time"
)

type benchmark struct {
	input int32
	run   func(int32) bool
}

func argument(s string) int32 {
	n, err := strconv.ParseInt(s, 10, 32)
	if err != nil || n < 0 {
		panic("invalid nonnegative integer")
	}
	return int32(n)
}

// The official node count cannot distinguish leaf sizes or catch a cold
// arm becoming reachable. Compare both layouts to an independent wide
// integer RNG walk, outside both timing and memory counters.
func checkStorage() {
	var s storage
	r := random(74755)
	root := s.build(7, &r)
	r = 74755
	other := s.buildRefs(7, &r)
	seed := int64(74755)
	var walk func(tree, *refs, int)
	walk = func(a tree, b *refs, depth int) {
		count := 4
		if depth == 1 {
			seed = (seed*1309 + 13849) % 65536
			count = int(seed%10) + 1
		}
		if b == nil || len(a) != count || len(*b) != count {
			panic("wrong Storage width")
		}
		for i := range a {
			if depth > 1 {
				walk(a[i], (*b)[i], depth-1)
			} else if a[i] != nil || (*b)[i] != nil {
				panic("nonempty leaf slot")
			}
		}
	}
	walk(root, other, 7)
}

func main() {
	if len(os.Args) != 5 {
		panic("expected CASE SIZE WARMUPS SAMPLES")
	}
	name := os.Args[1]
	size, warmups, samples := argument(os.Args[2]), argument(os.Args[3]), argument(os.Args[4])
	cases := map[string]benchmark{
		"sieve":        {3000, runSieve},
		"mandelbrot":   {500, runMandelbrot},
		"nbody":        {250000, runNBody},
		"queens":       {1000, runQueens},
		"permute":      {1000, runPermute},
		"list":         {1500, runList},
		"towers":       {600, runTowers},
		"bounce":       {1500, runBounce},
		"storage":      {1000, runStorage},
		"storage-refs": {1000, runRefs},
		"json":         {100, runJSON},
		"richards":     {100, runRichards},
		"deltablue":    {12000, runDeltaBlue},
		"cd":           {250, runCD},
		"havlak":       {1500, runHavlak},
	}
	if coldWidth != 0 {
		cases = map[string]benchmark{"storage-refs": {200, runRefs}}
	}
	b, ok := cases[name]
	if !ok || b.input != size {
		panic("unknown case or wrong input")
	}
	if name == "json" {
		exe, err := os.Executable()
		if err != nil {
			panic(err)
		}
		data, err := os.ReadFile(filepath.Join(filepath.Dir(exe), "rap.json"))
		if err != nil {
			panic(err)
		}
		rapInput = string(data)
	}
	invoke := func() {
		if !b.run(size) {
			panic("AWFY oracle failed for " + name)
		}
	}
	if samples == 0 {
		// The check-only process never contributes timing samples.
		var before, after runtime.MemStats
		runtime.ReadMemStats(&before)
		invoke()
		runtime.ReadMemStats(&after)
		if name == "storage" || name == "storage-refs" {
			checkStorage()
		}
		fmt.Fprintf(os.Stderr, "Mallocs,%d\nTotalAlloc,%d\nNumGC,%d\nPauseTotalNs,%d\n",
			after.Mallocs-before.Mallocs, after.TotalAlloc-before.TotalAlloc,
			after.NumGC-before.NumGC, after.PauseTotalNs-before.PauseTotalNs)
	} else {
		durations := make([]time.Duration, samples)
		for i := int32(0); i < warmups; i++ {
			invoke()
		}
		for i := range durations {
			start := time.Now()
			invoke()
			durations[i] = time.Since(start)
		}
		fmt.Println("BATCH,1")
		for i, d := range durations {
			fmt.Printf("SAMPLE,%d,%d,1\n", i, d.Nanoseconds())
		}
	}
	fmt.Println("OK")
}
