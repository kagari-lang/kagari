/*
 * This benchmark is derived from Mario Wolczko's Java and Smalltalk version of
 * Richards.
 *
 * It is modified based on the SOM version and to use Java 8 features.
 * License details:
 *   http://web.archive.org/web/20050825101121/http://www.sunlabs.com/people/mario/java_benchmarking/index.html
 */

// Go adaptation of the pinned AWFY Java sources. See README.md.
package main

const (
	idle = iota
	worker
	handlerA
	handlerB
	deviceA
	deviceB
)

type packet struct {
	link  *packet
	id    int
	work  bool
	datum int32
	data  []int32
}

func packetQueue(n, id int, work bool) *packet {
	var q *packet
	for range n {
		q = &packet{link: q, id: id, work: work, data: make([]int32, 4)}
	}
	return q
}

func (p *packet) appendTo(q *packet) *packet {
	p.link = nil
	if q == nil {
		return p
	}
	tail := q
	for tail.link != nil {
		tail = tail.link
	}
	tail.link = p
	return q
}

type process func(*scheduler, *task, *packet) *task

type task struct {
	link                      *task
	id, priority              int
	input                     *packet
	pending, waiting, holding bool
	run                       process
}

type scheduler struct {
	tasks        [6]*task
	head         *task
	queued, held int32
}

func (s *scheduler) add(id, priority int, q *packet, run process) {
	s.head = &task{link: s.head, id: id, priority: priority, input: q, pending: q != nil, waiting: id != idle, run: run}
	s.tasks[id] = s.head
}

func (t *task) wait() *task {
	t.waiting = true
	return t
}

func (s *scheduler) hold(t *task) *task {
	s.held++
	t.holding = true
	return t.link
}

func (s *scheduler) release(t *task, id int) *task {
	dest := s.tasks[id]
	dest.holding = false
	if dest.priority > t.priority {
		return dest
	}
	return t
}

func (s *scheduler) queue(t *task, p *packet) *task {
	dest := s.tasks[p.id]
	s.queued++
	p.link, p.id = nil, t.id
	if dest.input == nil {
		dest.input, dest.pending = p, true
		if dest.priority > t.priority {
			return dest
		}
	} else {
		dest.input = p.appendTo(dest.input)
	}
	return t
}

func idleProcess() process {
	control, count := int32(1), int32(10000)
	return func(s *scheduler, t *task, _ *packet) *task {
		count--
		if count == 0 {
			return s.hold(t)
		}
		if control&1 == 0 {
			control /= 2
			return s.release(t, deviceA)
		}
		control = (control / 2) ^ 53256
		return s.release(t, deviceB)
	}
}

func workerProcess() process {
	dest := handlerA
	var count int32
	return func(s *scheduler, t *task, p *packet) *task {
		if p == nil {
			return t.wait()
		}
		if dest == handlerA {
			dest = handlerB
		} else {
			dest = handlerA
		}
		p.id, p.datum = dest, 0
		for i := range p.data {
			count++
			if count > 26 {
				count = 1
			}
			p.data[i] = 'A' + count - 1
		}
		return s.queue(t, p)
	}
}

func handlerProcess() process {
	var work, device *packet
	return func(s *scheduler, t *task, p *packet) *task {
		if p != nil {
			if p.work {
				work = p.appendTo(work)
			} else {
				device = p.appendTo(device)
			}
		}
		if work == nil {
			return t.wait()
		}
		if work.datum >= 4 {
			done := work
			work = work.link
			return s.queue(t, done)
		}
		if device == nil {
			return t.wait()
		}
		out := device
		device = device.link
		out.datum = work.data[work.datum]
		work.datum++
		return s.queue(t, out)
	}
}

func deviceProcess() process {
	var pending *packet
	return func(s *scheduler, t *task, p *packet) *task {
		if p != nil {
			pending = p
			return s.hold(t)
		}
		if pending == nil {
			return t.wait()
		}
		out := pending
		pending = nil
		return s.queue(t, out)
	}
}

func (s *scheduler) schedule() {
	s.add(idle, 0, nil, idleProcess())
	s.add(worker, 1000, packetQueue(2, worker, true), workerProcess())
	s.add(handlerA, 2000, packetQueue(3, deviceA, false), handlerProcess())
	s.add(handlerB, 3000, packetQueue(3, deviceB, false), handlerProcess())
	s.add(deviceA, 4000, nil, deviceProcess())
	s.add(deviceB, 5000, nil, deviceProcess())
	for t := s.head; t != nil; {
		if t.holding || (t.waiting && !t.pending) {
			t = t.link
			continue
		}
		var msg *packet
		if t.waiting && t.pending {
			msg = t.input
			t.input = msg.link
			t.pending, t.waiting = t.input != nil, false
		}
		t = t.run(s, t, msg)
	}
}

func runRichards(n int32) bool {
	for range n {
		s := new(scheduler)
		s.schedule()
		if s.queued != 23246 || s.held != 9297 {
			return false
		}
	}
	return true
}
