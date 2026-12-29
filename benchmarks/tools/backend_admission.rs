//! Proposal 12: reconcile packed, fixed-frame x64 fragments, never execute them.
//! A site's ordinal in its caller is its identity in this restricted grammar.
//! rustc --edition 2024 --test -D warnings benchmarks/tools/backend_admission.rs -o target/backend_admission_tests.exe

#![cfg(test)]

// Frozen function ordinal = fragment identity; each site's target is an ordinal.
// In this model a non-relocated mov eax, imm32 witnesses that identity in text.
type Calls = Vec<usize>;

#[derive(Debug)]
struct Row {
    start: usize,
    frame: u32,
    // One transient touch below entry RSP; not held across a call.
    probe: u32,
    // Function-relative opcode offsets indexed by site, from final placement.
    offsets: Vec<usize>,
}

#[derive(Debug)]
struct Image {
    text: Vec<u8>,
    rows: Vec<Row>, // indexed by physical function, not address order
}

#[derive(Debug, PartialEq)]
enum Reject {
    Coverage,
    Placement,
    Site,
    Target,
    Identity,
    Cycle,
    Overflow,
}

#[derive(Debug)]
struct Bound<'a> {
    image: &'a Image,
    peaks: Vec<u32>,
}

impl Bound<'_> {
    fn select(&self, id: usize, remaining: Option<u32>, margin: u32) -> Option<(&[u8], usize)> {
        let need = self.peaks.get(id)?.checked_add(margin)?;
        (remaining? >= need).then(|| (self.image.text.as_slice(), self.image.rows[id].start))
    }
}

fn reconcile<'a>(expected: &[Calls], image: &'a Image) -> Result<Bound<'a>, Reject> {
    let n = expected.len();
    if image.rows.len() != n {
        return Err(Reject::Coverage);
    }
    let mut order: Vec<_> = (0..n).collect();
    order.sort_unstable_by_key(|&i| image.rows[i].start);
    let mut callers = vec![Vec::new(); n];
    let mut cursor = 0;
    let mut rest = image.text.as_slice();
    for id in order {
        let row = &image.rows[id];
        if row.start != cursor || row.frame > i32::MAX as u32 || row.probe > i32::MAX as u32 {
            return Err(Reject::Placement);
        }
        // test byte ptr [rsp - probe], 0; sub rsp, frame
        let disp = -(row.probe as i32);
        rest = rest
            .strip_prefix(&[0xf6, 0x84, 0x24])
            .and_then(|s| s.strip_prefix(&disp.to_le_bytes()))
            .and_then(|s| s.strip_prefix(&[0, 0x48, 0x81, 0xec]))
            .and_then(|s| s.strip_prefix(&row.frame.to_le_bytes()))
            .ok_or(Reject::Placement)?;
        if expected[id].len() != row.offsets.len() {
            return Err(Reject::Coverage);
        }
        for (&child, &offset) in expected[id].iter().zip(&row.offsets) {
            let pc = image.text.len() - rest.len();
            if pc - row.start != offset || !rest.starts_with(&[0xe8]) {
                return Err(Reject::Site);
            }
            let (delta, next) = rest[1..].split_first_chunk::<4>().ok_or(Reject::Site)?;
            rest = next;
            let end = image.text.len() - rest.len();
            let linked = end.checked_add_signed(i32::from_le_bytes(*delta) as isize);
            let target = image.rows.get(child).ok_or(Reject::Target)?;
            if linked != Some(target.start) {
                return Err(Reject::Target);
            }
            callers[child].push(id);
        }
        // Neither the entry directory nor the call displacement supplies this ID.
        let ordinal = u32::try_from(id).map_err(|_| Reject::Overflow)?;
        rest = rest.strip_prefix(&[0xb8]).ok_or(Reject::Placement)?;
        rest = rest
            .strip_prefix(&ordinal.to_le_bytes())
            .ok_or(Reject::Identity)?;
        rest = rest
            .strip_prefix(&[0x48, 0x81, 0xc4])
            .and_then(|s| s.strip_prefix(&row.frame.to_le_bytes()))
            .and_then(|s| s.strip_prefix(&[0xc3]))
            .ok_or(Reject::Placement)?;
        cursor = image.text.len() - rest.len();
    }
    if !rest.is_empty() {
        return Err(Reject::Coverage);
    }

    // All transfers in this subset are unchecked. Count edges, not distinct children.
    let mut pending: Vec<_> = expected.iter().map(Vec::len).collect();
    let mut ready: Vec<_> = (0..n).filter(|&i| pending[i] == 0).collect();
    let mut peaks = vec![0; n];
    let mut done = 0;
    while let Some(id) = ready.pop() {
        let row = &image.rows[id];
        let nested = row.frame.checked_add(peaks[id]).ok_or(Reject::Overflow)?;
        peaks[id] = nested
            .max(row.probe)
            .checked_add(8)
            .ok_or(Reject::Overflow)?;
        done += 1;
        for &caller in &callers[id] {
            peaks[caller] = peaks[caller].max(peaks[id]);
            pending[caller] -= 1;
            if pending[caller] == 0 {
                ready.push(caller);
            }
        }
    }
    if done != n {
        return Err(Reject::Cycle);
    }
    Ok(Bound { image, peaks })
}

// Synthetic emitter/linker. The verifier gets no fixup list or emission order.
fn link(calls: &[Calls], sizes: &[(u32, u32)], order: &[usize]) -> Image {
    let mut text = Vec::new();
    let mut rows: Vec<_> = sizes
        .iter()
        .map(|&(frame, probe)| Row {
            start: usize::MAX,
            frame,
            probe,
            offsets: Vec::new(),
        })
        .collect();
    let mut fixups = Vec::new();
    for &id in order {
        let row = &mut rows[id];
        row.start = text.len();
        text.extend([0xf6, 0x84, 0x24]);
        text.extend((-(row.probe as i32)).to_le_bytes());
        text.extend([0, 0x48, 0x81, 0xec]);
        text.extend(row.frame.to_le_bytes());
        for &target in &calls[id] {
            row.offsets.push(text.len() - row.start);
            text.extend([0xe8, 0, 0, 0, 0]);
            fixups.push((text.len(), target));
        }
        text.push(0xb8);
        text.extend(u32::try_from(id).unwrap().to_le_bytes());
        text.extend([0x48, 0x81, 0xc4]);
        text.extend(row.frame.to_le_bytes());
        text.push(0xc3);
    }
    for (end, target) in fixups {
        let displacement = i32::try_from(rows[target].start as i64 - end as i64).unwrap();
        text[end - 4..end].copy_from_slice(&displacement.to_le_bytes());
    }
    Image { text, rows }
}

// Independent oracle for well-formed fixtures: walk actual instructions with a
// simulated RSP and a return stack, without the plan, reports or graph solver.
fn walk(text: &[u8], mut ip: usize) -> u32 {
    let mut returns = Vec::new();
    let mut sp = -8_i64; // caller's call pushed a return address
    let mut low = sp;
    let imm = |p| i64::from(i32::from_le_bytes(text[p..p + 4].try_into().unwrap()));
    loop {
        match text[ip] {
            0xf6 => {
                low = low.min(sp + imm(ip + 3));
                ip += 8;
            }
            0x48 => {
                let bytes = imm(ip + 3);
                match text[ip + 2] {
                    0xec => sp -= bytes,
                    0xc4 => sp += bytes,
                    _ => panic!("unknown RSP adjustment"),
                }
                ip += 7;
            }
            0xb8 => ip += 5, // mov eax, imm32 does not touch the stack
            0xe8 => {
                sp -= 8;
                returns.push(ip + 5);
                ip = usize::try_from(ip as i64 + 5 + imm(ip + 1)).unwrap();
            }
            0xc3 => {
                sp += 8;
                let Some(next) = returns.pop() else {
                    assert_eq!(sp, 0);
                    return u32::try_from(-low).unwrap();
                };
                ip = next;
            }
            _ => panic!("unknown instruction"),
        }
        low = low.min(sp);
    }
}

#[test]
fn all_forward_graphs_in_two_layouts_match_the_byte_walk() {
    const SIZES: [(u32, u32); 5] = [(40, 64), (88, 96), (40, 4096), (72, 80), (8232, 8240)];
    for mut mask in 0..1024 {
        let mut calls = vec![vec![]; 5];
        for (i, sites) in calls.iter_mut().enumerate() {
            for child in i + 1..5 {
                if mask & 1 != 0 {
                    sites.push(child);
                }
                mask >>= 1;
            }
        }
        for order in [[0, 1, 2, 3, 4], [3, 1, 4, 0, 2]] {
            let image = link(&calls, &SIZES, &order);
            let bound = reconcile(&calls, &image).unwrap();
            for (id, row) in image.rows.iter().enumerate() {
                let actual = walk(&image.text, row.start);
                assert_eq!(bound.peaks[id], actual);
                let (text, start) = bound.select(id, Some(actual + 128), 128).unwrap();
                assert_eq!(start, row.start);
                assert!(std::ptr::eq(text, image.text.as_slice()));
                assert!(bound.select(id, Some(actual + 127), 128).is_none());
            }
        }
    }
}

#[test]
fn transient_probe_is_not_live_across_sibling_calls() {
    let calls = [vec![1, 2, 1], vec![], vec![]];
    let image = link(&calls, &[(40, 4096), (8232, 0), (40, 0)], &[1, 0, 2]);
    let bound = reconcile(&calls, &image).unwrap();
    assert_eq!(bound.peaks, [8288, 8240, 48]);
    assert_eq!(walk(&image.text, image.rows[0].start), 8288);
    assert!(bound.select(0, None, 0).is_none());
    assert!(bound.select(0, Some(u32::MAX), u32::MAX).is_none());
}

#[test]
fn a_matching_peak_cannot_identify_a_call() {
    let calls = [vec![1, 2], vec![], vec![]];
    let swapped = [vec![2, 1], vec![], vec![]];
    let sizes = [(40, 0), (40, 0), (8232, 0)];
    let image = link(&swapped, &sizes, &[0, 1, 2]);
    assert_eq!(walk(&image.text, 0), 8288);
    assert_eq!(reconcile(&calls, &image).unwrap_err(), Reject::Target);
    let mut image = link(&calls, &sizes, &[0, 1, 2]);
    image.text[image.rows[0].offsets[0] + 1] += 1; // interior, not entry
    assert_eq!(reconcile(&calls, &image).unwrap_err(), Reject::Target);
}

#[test]
fn matching_displacements_and_directory_cannot_relabel_fragments() {
    let calls = [vec![1, 2], vec![], vec![]];
    let sizes = [(40, 0); 3];
    let original = link(&calls, &sizes, &[0, 1, 2]);
    let mut changed = link(&[vec![2, 1], vec![], vec![]], &sizes, &[0, 1, 2]);
    assert_eq!(reconcile(&calls, &original).unwrap().peaks[0], 96);
    assert_eq!(reconcile(&calls, &changed).unwrap_err(), Reject::Target);
    // Both calls now agree with the directory and have equal-size callees.
    changed.rows.swap(1, 2);
    assert_eq!(walk(&changed.text, 0), 96);
    assert_eq!(reconcile(&calls, &changed).unwrap_err(), Reject::Identity);
}

// Exact association supplied by the trusted producer, not reconstructed from
// the candidate's own declarations. Byte slices stand for already checked data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Deployment<'a> {
    bytecode: &'a [u8],
    cancellation: bool,
    target: &'a str,
    runtime_abi: u32,
    helper_abi: u32,
    build: &'a str,
    reloadable: bool,
    rows: &'a [(u32, u32, u32)],
    sites: &'a [u8],
    contracts: &'a [u8],
    image: &'a [u8],
}

#[test]
fn same_shape_does_not_make_two_deployments_interchangeable() {
    // Toy return-immediate bytecode and mov eax, imm32; ret. Same slot,
    // stack bound, text size and site/contract slices in both builds.
    let a = Deployment {
        bytecode: &[1, 41],
        cancellation: true,
        target: "win64",
        runtime_abi: 1,
        helper_abi: 1,
        build: "baseline",
        reloadable: false,
        rows: &[(0, 8, 6)],
        sites: &[0],
        contracts: &[1],
        image: &[0xb8, 41, 0, 0, 0, 0xc3],
    };
    let b = Deployment {
        bytecode: &[1, 42],
        image: &[0xb8, 42, 0, 0, 0, 0xc3],
        ..a
    };
    let admitted = |candidate| [a, b].contains(&candidate);
    assert!(admitted(a) && admitted(b));
    for mixed in [
        Deployment {
            image: b.image,
            ..a
        },
        Deployment {
            bytecode: b.bytecode,
            ..a
        },
        Deployment {
            cancellation: false,
            ..a
        },
        Deployment {
            target: "other",
            ..a
        },
        Deployment {
            runtime_abi: 2,
            ..a
        },
        Deployment { helper_abi: 2, ..a },
        Deployment {
            build: "other",
            ..a
        },
        Deployment {
            reloadable: true,
            ..a
        },
        Deployment {
            rows: &[(0, 9, 6)],
            ..a
        },
        Deployment { sites: &[1], ..a },
        Deployment {
            contracts: &[2],
            ..a
        },
    ] {
        assert!(!admitted(mixed), "unexpected match: {mixed:?}");
    }
}

#[test]
fn reject_incomplete_and_stale_placement() {
    let calls = [vec![1, 1], vec![]];
    let build = || link(&calls, &[(40, 0), (40, 4096)], &[0, 1]);
    let reject = |mutate: fn(&mut Image), why| {
        let mut image = build();
        mutate(&mut image);
        assert_eq!(reconcile(&calls, &image).unwrap_err(), why);
    };
    reject(|i| i.rows[1].probe = 0, Reject::Placement);
    reject(|i| i.rows[0].frame = 24, Reject::Placement);
    reject(|i| i.rows[1].start = 0, Reject::Target);
    reject(|i| i.rows[0].offsets.swap(0, 1), Reject::Site);
    reject(|i| i.rows[0].offsets.clear(), Reject::Coverage);
    reject(|i| i.text.push(0xc3), Reject::Coverage);
    reject(|i| i.text.truncate(16), Reject::Site);
    let image = build();
    let fewer = [vec![1], vec![]];
    assert_eq!(reconcile(&fewer, &image).unwrap_err(), Reject::Coverage);
    // Even the plan and report agreeing does not erase a surviving call.
    let mut stale = image;
    stale.rows[0].offsets.pop();
    assert_eq!(reconcile(&fewer, &stale).unwrap_err(), Reject::Placement);
}

#[test]
fn cycles_and_unrepresentable_paths_fail_closed() {
    let cycle = [vec![1], vec![0]];
    let image = link(&cycle, &[(40, 0); 2], &[0, 1]);
    assert_eq!(reconcile(&cycle, &image).unwrap_err(), Reject::Cycle);
    let chain = [vec![1], vec![2], vec![]];
    let frame = u32::MAX / 3 - 8;
    let mut sizes = [(frame, 0); 3];
    let image = link(&chain, &sizes, &[2, 1, 0]);
    assert_eq!(reconcile(&chain, &image).unwrap().peaks[0], u32::MAX);
    sizes[0].0 += 1;
    let image = link(&chain, &sizes, &[2, 1, 0]);
    assert_eq!(reconcile(&chain, &image).unwrap_err(), Reject::Overflow);
}
