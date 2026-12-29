use super::*;
use kagari_exec::{
    heap,
    ids::FunctionRef,
    jit::{
        Allocation, AllocationLayout, BitmapSlot, Constructor, ConstructorKind, JitClosureRow,
        JitInstruction::Allocate,
    },
};

fn constructor(kind: ConstructorKind, layout: AllocationLayout) -> JitBody {
    JitBody {
        group_result: None,
        scalar_receiver: false,
        export_leaf: None,
        ssa: NativeSsa {
            homes: Box::new([Root(0), Root(0)]),
            ..NativeSsa::default()
        },
        overflow: Default::default(),
        slots: vec![],
        param_count: 0,
        ref_count: 1,
        refs: tag_slots(1),
        outgoing_refs: 0,
        outgoing_scalars: 0,
        blocks: vec![JitBlock {
            parameters: Default::default(),
            staged_entry: 0,
            instructions: vec![Allocate(Box::new(Allocation {
                site: Constructor {
                    pc: 0,
                    dst: 1,
                    kind,
                    requires_host_check: false,
                    args: CallArgs::default(),
                },
                layout,
            }))],
            terminator: Return {
                pc: 1,
                value: JitSlot::Root(1),
            },
        }],
    }
}

#[test]
fn reused_struct_constructor_reads_selection_before_reserving() {
    unsafe extern "C" fn reserve(runtime: *mut c_void, _: usize) -> *mut u8 {
        // SAFETY: this invocation lends one slot for the entire empty struct.
        let banks = unsafe { &mut *runtime.cast::<JitBanks>() };
        mem::take(&mut banks.heap).cast()
    }

    let body = constructor(
        ConstructorKind::Struct,
        AllocationLayout {
            header: u64::from(heap::STRUCT),
            request: 0,
            bitmap: None,
        },
    );
    let image = CraneliftBackend::for_host()
        .unwrap()
        .compile_jit(&[Some(body)], 1, &CancellationToken::default())
        .unwrap();
    let entry = image.entry(0).unwrap().select(true);
    for epoch in [0, u16::MAX - 1, u16::MAX] {
        let mut header = UNWRITTEN;
        let slot = ptr::from_mut(&mut header).cast();
        let mut root = ptr::null_mut();
        let mut banks = JitBanks {
            roots: &mut root,
            heap: slot,
            ..JitBanks::default()
        };
        let mut ctx = isolated_context(ptr::from_mut(&mut banks).cast());
        ctx.reserve = Some(reserve);
        ctx.struct_epoch = epoch;
        let mut out = UNWRITTEN;
        // SAFETY: the empty tail and single output root stay live until return.
        let status = unsafe { entry.invoke(&mut ctx, [].as_ptr(), &mut out) };
        if epoch == u16::MAX {
            assert_eq!(status, JIT_STATUS_ENGINE_FAULT);
            assert_eq!(
                (banks.heap, header, root),
                (slot, UNWRITTEN, ptr::null_mut())
            );
        } else {
            assert_eq!((status, root), (JIT_STATUS_OK, slot));
            assert_eq!(header, u64::from(heap::STRUCT) | (u64::from(epoch) << 16));
        }
    }
}

#[test]
fn closure_bitmap_requires_a_live_selection_and_charge_before_commit() {
    #[repr(C)]
    struct Page {
        live: u64,
        base: *mut u64,
        free: u64,
    }

    unsafe extern "C" fn miss(_: *mut c_void, _: usize) -> *mut u8 {
        ptr::null_mut()
    }

    let header = 1u64 << (heap::TAG * 8);
    let body = constructor(
        ConstructorKind::Closure(FunctionRef::new(1)),
        AllocationLayout {
            request: 0x200,
            header,
            bitmap: Some(BitmapSlot {
                stride: 16,
                live: mem::offset_of!(Page, live) as u16,
                base: mem::offset_of!(Page, base) as u16,
                free: mem::offset_of!(Page, free) as u16,
                counter: None,
            }),
        },
    );
    let image = CraneliftBackend::for_host()
        .unwrap()
        .compile_jit(&[Some(body), None], 2, &CancellationToken::default())
        .unwrap();
    let entry = image.entry(0).unwrap().select(true);
    let mut rows = [JitClosureRow::default(); 2];
    // Each call sees the same code, but the old selection can outlive
    // adoption and the row can disappear at the next collection.
    for (count, selected, ceiling, free, succeeds) in [
        (1, 0, 32, 3, false),
        (2, 8, 32, 3, false),
        (2, 9, 32, 3, true),
        (2, 0, 32, 3, false),
        (2, 9, 31, 3, false),
        (2, 9, 32, 1, false),
    ] {
        rows[1] = JitClosureRow {
            image: selected,
            row: u16::from(selected != 0),
        };
        let mut words = [UNWRITTEN; 4];
        let mut page = Page {
            live: 16,
            base: words.as_mut_ptr(),
            free,
        };
        let mut root = ptr::null_mut();
        let mut banks = JitBanks {
            roots: &mut root,
            heap: ptr::from_mut(&mut page).cast(),
            closure_rows: rows.as_ptr(),
            closure_row_count: count,
            ceiling,
            ..JitBanks::default()
        };
        let mut ctx = isolated_context(ptr::from_mut(&mut banks).cast());
        ctx.reserve = Some(miss);
        ctx.closure_image = 9;
        let mut out = UNWRITTEN;
        // SAFETY: the row directory, two disjoint slots and root outlive
        // the call. The miss handler leaves them untouched.
        let status = unsafe { entry.invoke(&mut ctx, [].as_ptr(), &mut out) };
        if succeeds {
            assert_eq!((status, root), (JIT_STATUS_OK, page.base.cast()));
            assert_eq!((page.live, page.free, words[0]), (32, 2, header));
        } else {
            assert_eq!((status, root), (JIT_STATUS_ENGINE_FAULT, ptr::null_mut()));
            assert_eq!((page.live, page.free), (16, free));
            assert_eq!(words, [UNWRITTEN; 4]);
        }
    }
}
