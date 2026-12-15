// Stateful reference control for world.kgr. Keep persistent players behind pointers.
package main

import (
	"bufio"
	"fmt"
	"os"
	"runtime"
	"strconv"
	"time"
)

type player struct {
	base, gear, energy, buff int32
}

type update struct {
	energy, buff, points int32
}

type actor struct {
	rows                       []*player
	seed, reads, commits, last int32
}

func (p *player) resolve(pulse int32) update {
	buff := p.buff
	if (p.gear+pulse)%17 == 0 {
		buff = 10
	} else if buff > 0 {
		buff--
	}
	power := p.base + p.gear
	if buff > 0 {
		power += 13
	}
	energy := p.energy + power
	points := int32(0)
	if energy >= 200 {
		energy -= 200
		points = power + pulse
	}
	return update{energy, buff, points}
}

func (a *actor) tick() int32 {
	pulse := (a.seed + a.reads*7 + a.last) % 113
	a.reads++
	total := int32(0)
	for _, p := range a.rows {
		step := p.resolve(pulse)
		p.energy, p.buff = step.energy, step.buff
		total += step.points
	}
	a.last = total
	a.commits++
	return total
}

func number(i, min, max int) int {
	value, err := strconv.Atoi(os.Args[i])
	if err != nil || value < min || value > max {
		panic("invalid input")
	}
	return value
}

func main() {
	if len(os.Args) != 5 {
		panic("expected ACTORS PLAYERS TICKS SEED")
	}
	count, size := number(1, 1, 8), number(2, 1, 4096)
	ticks, seed := number(3, 1, 1000000), int32(number(4, 0, 1000000))
	start := time.Now()
	actors := make([]actor, count)
	for i := range actors {
		a := &actors[i]
		a.seed = seed + int32(i)*31
		a.rows = make([]*player, size)
		for k := range a.rows {
			slot := int32(k)
			a.rows[k] = &player{
				base:   20 + (a.seed+slot*7)%31,
				gear:   (a.seed + slot*3) % 10,
				energy: (a.seed + slot*13) % 200,
				buff:   slot % 5,
			}
		}
	}
	fmt.Fprintf(os.Stderr, "actors_ns,%d\n", time.Since(start).Nanoseconds())
	times := make([]int64, ticks)
	scores := make([]int32, ticks*count)
	var before *runtime.MemStats
	if os.Getenv("TICK_COUNTERS") == "1" {
		before = new(runtime.MemStats)
		runtime.ReadMemStats(before)
	}
	for frame := range times {
		start = time.Now()
		for i := range actors {
			scores[frame*count+i] = actors[i].tick()
		}
		times[frame] = time.Since(start).Nanoseconds()
	}
	if before != nil {
		var after runtime.MemStats
		runtime.ReadMemStats(&after)
		fmt.Fprintf(os.Stderr, "gc_cycles,%d\npause_ns,%d\nalloc_bytes,%d\n",
			after.NumGC-before.NumGC, after.PauseTotalNs-before.PauseTotalNs, after.TotalAlloc-before.TotalAlloc)
	}
	out := bufio.NewWriter(os.Stdout)
	fmt.Fprintln(out, "phase,id,ns,values")
	row := func(phase string, id int, ns int64, values []int32) {
		fmt.Fprintf(out, "%s,%d,%d,%d", phase, id, ns, values[0])
		for _, value := range values[1:] {
			fmt.Fprintf(out, " %d", value)
		}
		fmt.Fprintln(out)
	}
	for frame, ns := range times {
		row("tick", frame, ns, scores[frame*count:(frame+1)*count])
	}
	state := make([]int32, size)
	for i, a := range actors {
		if int(a.reads) != ticks || int(a.commits) != ticks {
			panic("missing tick")
		}
		for slot, p := range a.rows {
			state[slot] = p.energy + 200*(p.buff+11*(p.gear+10*p.base))
		}
		row("state", i, 0, state)
	}
	if err := out.Flush(); err != nil {
		panic(err)
	}
}
