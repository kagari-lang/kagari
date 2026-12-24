//! Verified projection and host ABI for synchronous Compact native entries.
mod context;
#[cfg(feature = "jit-dump")]
pub mod diagnostics;
pub mod directory;
mod image;
pub mod origins;
pub mod rename;
pub mod text;
pub mod working;

use self::working::WorkingSet;

use kagari_types::arithmetic::OverflowPolicy;
use std::{
    ffi::{c_int, c_void},
    sync::{Arc, atomic::AtomicBool},
};

use crate::{
    abi::{
        native::NativeCodeOwner,
        representation::{SlotType, ValueType},
    },
    heap::ArrayKind,
    ids::FunctionRef,
    layout::{
        logical::Applications,
        storage::{ArrayStorage, PackedEnum, Product},
        transport::{GroupLayout, ScalarGroup},
    },
    numeric_exec::{method::NumericMethod, payload::operation::ScalarOperation},
    operations::LoopPredicate,
    protocol_exec::hashing::ScalarHash,
    roots,
};

/// Native result contract independent of the physical homes in either body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GroupResult {
    pub words: ScalarGroup<ValueType>,
    pub root: bool,
}

impl GroupResult {
    pub fn marker(self) -> u64 {
        self.words.marker(self.root)
    }
}

/// Publication key for an eligible private leaf. Named functions and
/// methods use the adopted slot directory. Generated closures instead use
/// a lease-local tag and a nonzero signature ID scoped to this projection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeafExport {
    Slot(u32),
    Closure {
        signature: u32,
        /// Zero until Runtime leases the body a tag.
        tag: u16,
        /// Capture prefixes excluded from the explicit argument banks.
        refs: u16,
        scalars: u16,
    },
}

/// One projected synchronous body. Every root read requires initialized storage.
/// In each bank ingress contains captures followed by parameters.
/// Runtime owns physical roots. Unframed private leaves may keep
/// reference values solely in SSA until their last use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JitBody {
    /// Declared scalar carriers for a grouped result, even when every
    /// reachable path traps. A scalar, root or unit uses no result group.
    pub group_result: Option<GroupResult>,
    /// A requested export still requires a noncollecting private entry.
    pub export_leaf: Option<LeafExport>,
    /// A private leaf takes scalar parameter zero as a receiver word
    /// before its managed inputs. The remaining scalar types are unchanged.
    pub scalar_receiver: bool,
    /// The policy of the verified program, shared by every body in this image.
    pub overflow: OverflowPolicy,
    /// Physical scalar layout, including the types of SSA definition homes.
    pub slots: Vec<ValueType>,
    /// Number of initialized scalar ingress slots (including closure captures).
    pub param_count: usize,
    /// Complete local root prefix, excluding the overlapping outgoing window.
    /// Even unused words are initialized. Verification establishes live reads.
    pub refs: Box<[SlotType]>,
    /// Initialized reference ingress count, including captures.
    pub ref_count: usize,
    /// Full outgoing root window immediately after the locals. Every
    /// consuming operation retires this suffix, including unused arguments.
    pub outgoing_refs: usize,
    pub outgoing_scalars: usize,
    /// Local definitions, typed edge arguments and evaluated call operands.
    pub ssa: NativeSsa,
    /// Reachable blocks only. Block zero is the first instruction, not the ABI prologue.
    pub blocks: Vec<JitBlock>,
}

impl JitBody {
    /// Translate a compilation-local target only at a Runtime origin boundary.
    /// Standalone code and unrelocated images use their input indices directly.
    pub fn runtime_origin(input: &[Option<Self>], target: usize) -> usize {
        input
            .get(target)
            .and_then(Option::as_ref)
            .and_then(|body| body.ssa.origin)
            .map_or(target, |origin| origin as usize)
    }

    /// Scalar types survive inlining even without a recovery address.
    pub fn value_type(&self, id: u32) -> Option<ValueType> {
        match *self.ssa.homes.get(id as usize)? {
            Home::Scalar(index) => self.slots.get(index as usize).copied(),
            Home::Value(ty) => Some(ty),
            _ => None,
        }
    }

    pub fn root_type(&self, id: u32) -> Option<&SlotType> {
        match *self.ssa.homes.get(id as usize)? {
            Home::Root(index) | Home::RootWindow(index) => self.refs.get(index as usize),
            Home::Local(index) => self.ssa.working.roots.get(index as usize),
            _ => None,
        }
    }

    /// Whether any reachable block carries a verified backedge.
    pub fn has_loop(&self) -> bool {
        self.blocks.iter().any(|block| block.terminator.is_latch())
    }

    /// Runtime borrows the caller's banks when the body has any roots.
    /// Root-free calls can instead supply a private scalar snapshot.
    pub fn banked(&self) -> bool {
        !self.refs.is_empty() || self.outgoing_refs != 0
    }
}

/// A declaration within the defining body. A scalar indexes `slots`,
/// a root indexes `refs`. A home is not a stable heap address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Home {
    Scalar(u16),
    Root(u16),
    /// A merged outgoing reference. The declaration supplies its type
    /// only. The consumer's window supplies the physical position.
    RootWindow(u16),
    /// A typed SSA temporary without a Runtime scalar bank address.
    Value(ValueType),
    /// Non-publishing root local in an expanded scope. It must not
    /// outlive a collecting operation.
    Local(u16),
}

/// Logical declarations for this body. A grouped scalar home still names
/// its original reference slot, even when all uses omit that root.
#[derive(Debug, PartialEq, Eq)]
pub struct BodyLayouts {
    pub values: Arc<Applications>,
    pub groups: Box<[ComponentHome]>,
}

/// Native placement of an aggregate declared in `JitBody.refs[logical]`.
/// SSA identities are recovered through `NativeSsa.homes`, independently
/// for each lane. The group layout defines active lanes and their order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ComponentHome {
    pub logical: u16,
    pub first: u16,
    pub layout: GroupLayout,
}

/// Local operands in operations and terminators name definitions.
/// The first `param_count` definitions are scalar ingress, followed by
/// `ref_count` reference inputs. Window bases remain adapter coordinates.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NativeSsa {
    /// Body address for traps and polls after installation. Graph edges and
    /// debug metadata retain the original index within this compilation.
    pub origin: Option<u32>,
    /// One defining table for all ordinary literal reads in this physical frame.
    pub literal_owner: Option<u64>,
    /// Empty in the immutable projection. Owned by the compilation unit.
    pub working: WorkingSet,
    /// Exact component paths and case demands, even when all current
    /// transfers of an aggregate use an ordinary managed home.
    pub applications: Option<Arc<BodyLayouts>>,
    /// Local liveness and usage at original operations, before substitutions.
    pub local_roots: Option<roots::RootFacts>,
    /// A local declaration supplies a definition's type and recovery
    /// offset. For a window join only the type is relevant.
    pub homes: Box<[Home]>,
    /// Within each snapshot, scalar IDs then root IDs in bank order.
    pub operands: Box<[u32]>,
    /// Only destinations with nontrivial parameters need an entry.
    pub joins: Box<[Join]>,
}

impl NativeSsa {
    /// A used local with one defining operation and no incoming parameter.
    /// A loop may execute that operation more than once.
    pub fn unique_root(&self, ref_count: usize, id: u32) -> Option<u16> {
        let Home::Root(home) = self.homes[id as usize] else {
            return None;
        };
        let slot = usize::from(home);
        let usage = self.local_roots.as_ref()?.usage[slot];
        (slot >= ref_count && usage.writes == 1 && usage.reads != 0).then_some(home)
    }
}

/// A body-local index into `NativeSsa::joins`. The default is empty.
/// Each projected block owns its handle, including block zero.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BlockParams(u32);

impl BlockParams {
    /// The implicit ABI predecessor of block zero. A self-tail restart
    /// supplies these inputs from the new parallel assignment.
    pub const ENTRY: u32 = u32::MAX;

    /// Checked lookup for a graph undergoing verification.
    pub fn lookup(self, joins: &[Join]) -> Option<Option<&Join>> {
        match self.0.checked_sub(1) {
            None => Some(None),
            Some(index) => joins.get(index as usize).map(Some),
        }
    }

    /// Look up this block in the defining body's pool.
    pub fn get(self, joins: &[Join]) -> Option<&Join> {
        self.0.checked_sub(1).map(|index| &joins[index as usize])
    }

    /// Replace a predecessor with a newly appended edge block. Keep
    /// each argument paired with its source as the new row moves last.
    pub fn split_predecessor(self, joins: &mut [Join], from: u32, new: u32) {
        let Some(index) = self.0.checked_sub(1) else {
            return;
        };
        let join = &mut joins[index as usize];
        let row = join
            .predecessors()
            .binary_search(&from)
            .expect("split a live edge");
        let width = join.width;
        let end = width - usize::from(join.words[width - 1] == Self::ENTRY);
        assert!(row < end && new > join.words[end - 1]);
        join.words[row..end].rotate_left(1);
        join.words[end - 1] = new;
        for column in join.words[width..].chunks_exact_mut(width + 1) {
            column[1 + row..=end].rotate_left(1);
        }
    }

    /// Add one definition with its incoming values. Predecessors are
    /// unique, sorted block IDs, with ENTRY last when present. Supply
    /// the same predecessor order for all parameters of this block.
    pub fn push(
        &mut self,
        joins: &mut Vec<Join>,
        predecessors: &[u32],
        parameter: u32,
        values: impl IntoIterator<Item = u32, IntoIter: ExactSizeIterator>,
    ) {
        let values = values.into_iter();
        assert_eq!(values.len(), predecessors.len());
        if self.0 == 0 {
            let width = predecessors.len();
            let mut words = Vec::with_capacity(width * 2 + 1);
            words.extend_from_slice(predecessors);
            joins.push(Join { width, words });
            self.0 = joins.len() as u32;
        }
        let join = &mut joins[self.0 as usize - 1];
        debug_assert_eq!(join.predecessors(), predecessors);
        join.words.push(parameter);
        join.words.extend(values);
    }
}

/// The predecessor list followed by columns in declaration order.
/// Each column holds its parameter and one input per predecessor.
/// A repeated switch key contributes no extra row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Join {
    width: usize,
    words: Vec<u32>,
}

impl Join {
    /// Sorted source blocks. A self-tail restart uses the ABI source.
    pub fn predecessors(&self) -> &[u32] {
        &self.words[..self.width]
    }

    /// Each parameter and its input definitions in predecessor order.
    pub fn columns(&self) -> impl ExactSizeIterator<Item = (u32, &[u32])> {
        self.words[self.width..]
            .chunks_exact(self.width + 1)
            .map(|column| (column[0], &column[1..]))
    }

    /// Definitions visible at the start of the block.
    pub fn parameters(&self) -> impl ExactSizeIterator<Item = u32> {
        self.columns().map(|(parameter, _)| parameter)
    }

    /// Simultaneous (parameter, value) pairs on the edge from `from`.
    pub fn inputs(&self, from: u32) -> Option<impl ExactSizeIterator<Item = (u32, u32)>> {
        let row = self.predecessors().binary_search(&from).ok()?;
        Some(
            self.columns()
                .map(move |(parameter, inputs)| (parameter, inputs[row])),
        )
    }

    /// Count the incoming operands across every edge.
    pub fn input_count(&self) -> usize {
        self.width * self.columns().len()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JitBlock {
    pub parameters: BlockParams,
    /// One past the highest outgoing reference index any predecessor
    /// may leave staged, relative to the outgoing base. Entering paths
    /// provide an initialized prefix this long, including holes.
    pub staged_entry: u32,
    pub instructions: Vec<JitInstruction>,
    pub terminator: ScalarTerminator,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JitInstruction {
    Constant {
        dst: u32,
        bits: u64,
    },
    Copy {
        dst: u32,
        src: u32,
    },
    Numeric {
        pc: usize,
        /// The projected integer add, subtract or multiply is representable
        /// for every execution at this PC. Other guards remain independent.
        fits: bool,
        op: ScalarOperation,
        dst: u32,
        lhs: ScalarOperand,
        rhs: Option<ScalarOperand>,
    },
    /// A verified builtin with no failure, callback or cancellation edge.
    Hash {
        dst: u32,
        src: u32,
        kind: ScalarHash,
    },
    /// The representation belongs to the exact closed enum application.
    Enum {
        pc: usize,
        dst: u32,
        operation: EnumOp,
    },
    /// Compare two root words or the immutable UTF-8 texts they name.
    Equal {
        pc: usize,
        dst: u32,
        left: u32,
        right: u32,
        text: bool,
        invert: bool,
    },
    /// Original word and immutable source of a recoverable string read.
    Literal {
        pc: usize,
        dst: u32,
        source: text::LiteralSource,
    },
    /// Read an actor root by its linked static slot. A null word requires
    /// the original effect at this PC, including first-use initialization.
    /// Unlinked code always takes that route.
    StaticRoot {
        pc: usize,
        slot: Option<u32>,
        dst: u32,
    },
    /// A single-writer fixed array or Buffer has immutable capacity.
    /// Snapshot its immutable count on each execution of the constructor.
    /// The current root always supplies the live base.
    BindArrayLength {
        root: u32,
        length: ScalarOperand,
    },
    /// One bounds check covers a complete fixed-array product. Before
    /// scalar replacement a managed transfer retains its Runtime fallback.
    ProductArray {
        pc: usize,
        receiver: u32,
        index: u32,
        layout: Arc<Product>,
        transfer: ProductTransfer,
    },
    /// Fixed array access. Storage supplies the physical stride independently
    /// of the transfer bank. Even a packed enum uses a root immediate.
    Array {
        pc: usize,
        receiver: u32,
        index: u32,
        storage: ArrayStorage,
        transfer: Transfer,
    },
    /// Compact fields of the exact checked application. Wide layouts
    /// use Effect. An unproved variant still checks its live discriminator.
    Field {
        pc: usize,
        receiver: u32,
        layout: FieldLayout,
        transfer: Transfer,
    },
    /// Define a new local reference from the current value of another.
    CopyRoot {
        dst: u32,
        src: u32,
    },
    /// Define the inactive reference of a by-value enum.
    ClearRoot {
        dst: u32,
    },
    /// Publish a reference definition to an absolute outgoing root slot.
    StageRoot {
        dst: u32,
        src: u32,
    },
    /// An ordinary verified call, independent of private entry or expansion.
    Call(CallSite),
    /// A direct candidate in this compilation with the original call on a miss.
    Direct(Box<DirectCall>),
    /// A bounded group of exact-signature generated bodies. Dispatch
    /// requires a live closure in the current image on every execution.
    Dispatch(Box<ClosureDispatch>),
    /// Successful completion of an expanded call with a live outgoing
    /// prefix. The prefix stays visible to fault recovery until this point.
    ReleaseWindow,
    /// Test available call storage without consuming it. A miss goes
    /// through the ordinary call and its original fault location.
    FrameFits {
        pc: usize,
        dst: u32,
        need: u64,
    },
    /// A displaced call or a finite operation with explicit entry and
    /// exit checks retains its original word through working graph edits.
    Poll {
        pc: usize,
    },
    /// An installed, non-reentrant operation on evaluated arguments.
    Primitive {
        pc: usize,
        kind: InstalledOp,
        args: CallArgs,
    },
    /// Run the original constructor at this PC unless the linker supplies
    /// a reservation. Only the verifier can rule out a Host storage check.
    Construct(Constructor),
    /// Fixed non-collecting reservation with a canonical effect on miss.
    Allocate(Box<Allocation>),
    /// Repeat a local value using the scalar count at this instruction.
    /// Runtime defines the array root without consuming staged arguments.
    ArrayRepeat {
        pc: usize,
        storage: ArrayStorage,
        dst: u32,
        value: JitSlot,
        count: u32,
    },
    /// Runtime builds the rooted parts array from a local or outgoing
    /// range, consumes the staging window, then defines the string.
    Concat {
        pc: usize,
        dst: u32,
        temporary: u32,
        args: CallArgs,
    },
    /// Runtime executes a local operation at its original PC. Inputs
    /// retain their verified positions, including absent range endpoints.
    Effect {
        pc: u32,
        inputs: [JitSlot; 3],
        output: JitSlot,
    },
}

/// Strongest requirement of an operation or complete expansion on a
/// target with direct heap access. All three can report terminal traps.
/// Ordered by inclusion so a join takes the more conservative bound.
#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub enum NativeEffect {
    /// May read initialized storage. No visible write or Runtime transfer.
    Local,
    /// May modify the heap but has no recoverable miss or callback.
    Store,
    /// May need Runtime, including operations with unresolved guards.
    #[default]
    Runtime,
}

impl JitInstruction {
    /// Operations which retire all staged arguments on success. In
    /// particular, the poll at entry to an expanded call preserves them.
    pub fn consumes_window(&self) -> bool {
        matches!(
            self,
            Self::Call(_)
                | Self::Direct(_)
                | Self::Dispatch(_)
                | Self::ReleaseWindow
                | Self::Allocate(_)
                | Self::Construct(_)
                | Self::Concat { .. }
                | Self::Primitive { .. }
                | Self::Enum {
                    operation: EnumOp::Construct { .. },
                    ..
                }
        )
    }

    /// Original array definition and its successful element count. A fused
    /// concatenation creates a parts array before it defines the string.
    pub fn array_length(&self) -> Option<(u32, ScalarOperand)> {
        match *self {
            JitInstruction::ArrayRepeat { dst, count, .. } => {
                Some((dst, ScalarOperand::Slot(count)))
            }
            JitInstruction::Allocate(ref plan) => Self::Construct(plan.site).array_length(),
            JitInstruction::Construct(site) => {
                let n = match site.kind {
                    ConstructorKind::RefArray => site.args.roots,
                    ConstructorKind::ScalarArray => site.args.scalars.count,
                    ConstructorKind::GroupArray { count } => count,
                    _ => return None,
                };
                Some((site.dst, ScalarOperand::Immediate(n.into())))
            }
            JitInstruction::Concat {
                temporary, args, ..
            } => Some((temporary, ScalarOperand::Immediate(args.roots.into()))),
            _ => None,
        }
    }

    /// Classify a single operation before eliminating any calls. A verified
    /// array bounds failure terminates at its own word. A variant guard
    /// can resume through Runtime even when it only reads a field.
    pub fn effect(&self) -> NativeEffect {
        match self {
            Self::Primitive { kind, .. } => kind.effect(),
            Self::ProductArray { transfer, .. } => match transfer {
                ProductTransfer::ReadRoot(_) | ProductTransfer::WriteRoot(_) => {
                    NativeEffect::Runtime
                }
                ProductTransfer::Read(_) => NativeEffect::Local,
                ProductTransfer::Write(_) => NativeEffect::Store,
            },
            // Boxed construction has a separate allocation operation.
            // Only payload extraction can miss on the actual variant.
            Self::Enum {
                operation:
                    EnumOp::Immediate { .. }
                    | EnumOp::Construct { .. }
                    | EnumOp::Tag { .. }
                    | EnumOp::PairTag { .. },
                ..
            }
            | Self::CopyRoot { .. }
            | Self::ClearRoot { .. }
            | Self::Equal { text: false, .. }
            | Self::Constant { .. }
            | Self::Copy { .. }
            | Self::Numeric { .. }
            | Self::Poll { .. }
            | Self::ReleaseWindow
            | Self::FrameFits { .. }
            | Self::Hash { .. } => NativeEffect::Local,
            Self::Field {
                layout:
                    FieldLayout {
                        shape:
                            FieldShape::Struct { .. }
                            | FieldShape::Tuple
                            | FieldShape::Prefix
                            | FieldShape::Cell,
                        ..
                    },
                transfer,
                ..
            }
            | Self::Array { transfer, .. } => match transfer {
                Transfer::ReadRoot(_) | Transfer::ReadScalar(_) | Transfer::ReadGroup(_) => {
                    NativeEffect::Local
                }
                Transfer::WriteRoot(_) | Transfer::WriteScalar(_) | Transfer::WriteGroup(_) => {
                    NativeEffect::Store
                }
            },
            Self::Enum {
                operation:
                    EnumOp::Scalar { .. }
                    | EnumOp::Direct { .. }
                    | EnumOp::Nested { .. }
                    | EnumOp::PairPayload { .. }
                    | EnumOp::GroupRoot { .. },
                ..
            }
            | Self::Equal { .. }
            | Self::Literal { .. }
            | Self::StaticRoot { .. }
            | Self::BindArrayLength { .. }
            | Self::Field { .. }
            | Self::StageRoot { .. }
            | Self::Call(_)
            | Self::Direct(_)
            | Self::Dispatch(_)
            | Self::Construct(_)
            | Self::Allocate(_)
            | Self::ArrayRepeat { .. }
            | Self::Concat { .. }
            | Self::Effect { .. } => NativeEffect::Runtime,
        }
    }
}

/// A verified constructor before Runtime supplies its image-specific header.
/// The destination is a root definition. The PC identifies the original operation
/// on a miss.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Constructor {
    pub pc: u32,
    pub dst: u32,
    pub kind: ConstructorKind,
    pub requires_host_check: bool,
    pub args: CallArgs,
}

/// The representation of a constructed value after immediate enums
/// and direct reference variants have been separated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConstructorKind {
    Struct,
    /// Runtime must convert the logical window to physical field storage.
    MappedStruct,
    Variant(u16),
    /// Named values select the active implementation when invoked.
    Named,
    /// Verified generated closures pin this exact body in this product.
    Closure(FunctionRef),
    /// Runtime retains the selected resume body and checks parkable inputs.
    Future,
    RefArray,
    /// The verified element count is independent of the scalar transport width.
    GroupArray {
        count: u16,
    },
    ScalarArray,
    Tuple,
}

/// Runtime-derived allocation plan for fields, captures or a fixed reference
/// array. The opaque request is valid only in this image. The reserved slot
/// fits the header and the physical tail selected by the constructor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Allocation {
    /// Retain the verified kind and evaluated inputs through linking.
    pub site: Constructor,
    pub layout: AllocationLayout,
}

/// Linked header and request. A struct leaves the tag clear for
/// [JitVmCtx::struct_epoch]. Reservations needing Runtime metadata
/// never supply a bitmap, even if they fit an ordinary page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AllocationLayout {
    pub header: u64,
    pub request: u32,
    pub bitmap: Option<BitmapSlot>,
}

/// Byte offsets from the exclusive heap projection for this linked class.
/// A nonzero free mask implies an attached base. Runtime owns the last
/// bit. Consume only after a checked charge within [JitBanks::ceiling].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BitmapSlot {
    pub stride: u16,
    pub live: u16,
    pub base: u16,
    pub free: u16,
    /// Optional diagnostic counter offset in the invocation's [JitBanks].
    pub counter: Option<u16>,
}

/// Sealed adapter and exact result bank from the linked call site.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstalledOp {
    Intrinsic(Intrinsic, u32),
    ReadScalar(ArrayKind, u32),
    ReadRoot(u32),
    /// Two independent scalar destinations for an occupied ordinal and payload.
    ReadWide([u32; 2]),
    /// The index precedes both the ordinal and its full-width payload.
    WriteWide,
    /// Overlap-safe movement of root-free array slots. The destination
    /// is the receiver for copy_within or the second root for Buffer copy.
    CopyRange {
        element: ArrayKind,
        within: bool,
    },
    /// The destination is an immediate in the root bank. Zero in storage
    /// denotes vacancy and must fault before publishing the destination.
    ReadPacked(PackedEnum, u32),
    Write(ArrayKind),
    /// A canonical immediate from the root bank creates no managed edge.
    WritePacked(PackedEnum),
    /// Installed Native slot completing without a safepoint on a hit.
    /// A Unit operation has no destination and commits exactly once.
    NativeLeaf {
        slot: u32,
        dst: Option<u32>,
    },
}

impl InstalledOp {
    /// The first evaluated root and scalar supply the owner and index.
    pub fn indexed(self) -> bool {
        match self {
            Self::ReadScalar(..)
            | Self::ReadRoot(_)
            | Self::ReadWide(_)
            | Self::ReadPacked(..)
            | Self::WriteWide
            | Self::Write(_)
            | Self::WritePacked(_) => true,
            Self::Intrinsic(..) | Self::CopyRange { .. } | Self::NativeLeaf { .. } => false,
        }
    }

    /// A sealed element access has exact terminal faults. A new reference
    /// edge can also require Runtime storage and parking checks.
    pub fn effect(self) -> NativeEffect {
        match self {
            Self::Intrinsic(..)
            | Self::ReadScalar(..)
            | Self::ReadRoot(_)
            | Self::ReadWide(_)
            | Self::ReadPacked(..) => NativeEffect::Local,
            Self::Write(ArrayKind::Ref) | Self::NativeLeaf { .. } => NativeEffect::Runtime,
            Self::CopyRange { .. } | Self::Write(_) | Self::WriteWide | Self::WritePacked(_) => {
                NativeEffect::Store
            }
        }
    }
}

/// A non-collecting scalar operation with at most a terminal fault under the selected installation. The
/// general entry must still issue the original Native call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Intrinsic {
    Numeric(NumericMethod),
    Text(text::TextQuery),
    Character(text::CharQuery),
    /// UTF-8 byte length, array length or Buffer capacity in the header.
    Length,
}

/// Immutable capture layout of one exact generated body.
/// Capture contents always come from the current receiver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClosureInputs {
    pub receiver: u32,
    pub refs: u16,
    pub scalars: u16,
    /// Zero requires ordinary dynamic lookup. A nonzero tag identifies
    /// this body in its exact lease. Named functions reserve u16::MAX.
    pub dispatch_tag: u16,
}

/// Zero or one logical result. A group names all of its definitions.
/// Calls name a caller destination. Returns and payloads name a source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JitSlot {
    /// A complete ordered result. Physical homes are adjacent, SSA names
    /// are independent after renaming and control-flow joins.
    Group(ScalarGroup<u32>, Option<u32>),
    Empty,
    Scalar(u32),
    Root(u32),
}

/// Binding in the verified caller's image. Only the linker selects an installed body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallTarget {
    /// Function index naming a declaration that follows the current implementation.
    Current(u32),
    /// Function index in the caller's retained lease.
    Helper(u32),
    /// Import index in the caller's module.
    Native(u32),
    /// Reference definition containing the closure and its selected body.
    Closure(u32),
    /// Receiver definition and verified position in its applied ancestry.
    Interface {
        receiver: u32,
        /// Current-image implementation proved by the verified supplier
        /// and unique writer. An adopted call must look up its live table.
        implementation: Option<FunctionRef>,
        /// Zero selects the boxed view. Positive positions select its
        /// distinct applied ancestors in declaration traversal order.
        ancestor: u16,
        /// Method ordinal in the selected view.
        method: u32,
    },
}

/// Contiguous scalar operands at an absolute offset in the caller's bank.
#[repr(C)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ScalarWindow {
    pub base: u16,
    pub count: u16,
}

/// A range of evaluated values, in scalar argument order. Only adapters
/// that require physical words use the absolute destination base.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ScalarSnapshot {
    pub first: u32,
    pub base: u16,
    pub count: u16,
}

/// Evaluated user inputs. Hidden captures and receivers are separate.
/// Each consumed root is initialized and has its verified type. A tagged
/// immediate is valid. Empty bank slots and vacant Buffer entries are
/// never arguments, even when adjacent to the consumed range.
/// The range starts at `scalars.first` even for root-only inputs.
/// A private placement normalizes an unused base to the caller's outgoing start.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct CallArgs {
    /// All root moves immediately preceded the consumer and were removed.
    /// Use their SSA values until a physical window is required.
    pub deferred: bool,
    pub ref_base: u16,
    pub roots: u16,
    pub scalars: ScalarSnapshot,
}

impl CallArgs {
    /// Nonempty only when the evaluated definitions can replace staging.
    pub fn deferred_roots(self, operands: &[u32]) -> &[u32] {
        if self.deferred {
            self.root_values(operands)
        } else {
            &[]
        }
    }

    /// Read evaluated root IDs from the caller's SSA operand table.
    pub fn root_values(self, operands: &[u32]) -> &[u32] {
        let start = self.scalars.first as usize + usize::from(self.scalars.count);
        &operands[start..start + usize::from(self.roots)]
    }
}

/// The original Compact word PC also identifies the failure and recovery operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallSite {
    pub pc: u32,
    /// Only the verifier certifies scalar self-tail restarts.
    pub self_tail: bool,
    pub target: CallTarget,
    pub args: CallArgs,
    pub result: JitSlot,
}

impl CallSite {
    /// Root results remain in Runtime-owned storage.
    pub fn scalar_result(self) -> Option<u32> {
        match self.result {
            JitSlot::Scalar(slot) => Some(slot),
            JitSlot::Empty | JitSlot::Root(_) | JitSlot::Group(..) => None,
        }
    }
}

/// Guarded predictions in one image. An input-specific group only
/// describes callers that pass constructors to this formal. It has
/// no value for standalone code if all those callers expand the body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClosureDispatch {
    /// Original operation for replay, even without predicted arms.
    pub call: CallSite,
    /// Require this exact projection-local signature on an indirect miss.
    /// Absent when direct predictions already cover the signature.
    pub signature: Option<u32>,
    pub arms: Box<[DirectCall]>,
    pub from_input: bool,
}

/// Verified caller inputs. The selected body owns its frame layout.
/// Read live captures before
/// user parameters, including when constructing a private native frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectCall {
    /// Linked ordinary call slot across adoptions. The dense target below
    /// belongs to this compilation. Rebinding changes only that index.
    pub slot: Option<FunctionRef>,
    /// Keep the leaf calling convention even if a tier omits the target.
    pub scalar_receiver: bool,
    pub captures: Option<ClosureInputs>,
    pub pc: usize,
    pub target: usize,
    pub result: JitSlot,
    pub args: CallArgs,
}

impl DirectCall {
    /// Pair each explicit reference input in the callee with its evaluated
    /// SSA definition in the caller. Captures precede the explicit inputs.
    /// Staged values still identify origins, but only deferred inputs
    /// permit reading the original home instead of the outgoing window.
    pub fn forwarded_roots<'a>(
        &self,
        caller: &'a JitBody,
        child: &JitBody,
    ) -> impl Iterator<Item = (u32, u32)> + 'a {
        let base = child.param_count + self.captures.map_or(0, |c| usize::from(c.refs));
        self.args
            .root_values(&caller.ssa.operands)
            .iter()
            .enumerate()
            .map(move |(i, &src)| ((base + i) as u32, src))
    }
}

/// Shape and bank-local ordinal from the declaring function's verified layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldLayout {
    pub refs: u16,
    pub scalars: u16,
    pub ordinal: u16,
    pub shape: FieldShape,
}

impl FieldLayout {
    /// Physical word after the header. References precede scalars.
    /// Variant receivers still need the active discriminator check.
    pub fn word(self, transfer: Transfer) -> Option<i32> {
        if let Transfer::ReadGroup(words) | Transfer::WriteGroup(words) = transfer {
            return match self.shape {
                FieldShape::Cell
                    if self.refs == 0
                        && self.ordinal == 0
                        && words.width() == usize::from(self.scalars) =>
                {
                    Some(0)
                }
                FieldShape::Struct { mutable }
                    if (mutable || matches!(transfer, Transfer::ReadGroup(_)))
                        && usize::from(self.ordinal) + words.width()
                            <= usize::from(self.scalars) =>
                {
                    Some(i32::from(self.refs) + i32::from(self.ordinal))
                }
                _ => None,
            };
        }
        let reference = transfer.is_root();
        let (start, count) = if reference {
            (0, self.refs)
        } else {
            (self.refs, self.scalars)
        };
        let write = matches!(transfer, Transfer::WriteScalar(_) | Transfer::WriteRoot(_));
        let writable = matches!(self.shape, FieldShape::Struct { mutable: true })
            || (self.shape == FieldShape::Cell && !reference);
        (self.ordinal < count && (!write || writable))
            .then(|| i32::from(start) + i32::from(self.ordinal))
    }
}

/// Struct, Tuple and Cell project exact non-null tails. Runtime preserves
/// the checked counts through typed ingress and across allocation epochs.
/// Only a mutable Struct field or scalar Cell has a writable path here. A variant still
/// needs the active discriminator before its fields can be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldShape {
    /// Mutability of this declared field, independent of the receiver
    /// binding and of any object stored in the field.
    Struct {
        mutable: bool,
    },
    Tuple,
    /// Immutable leading words of a selected call's receiver.
    Prefix,
    Cell,
    Variant(u16),
}

impl FieldShape {
    /// An initialized field of this receiver cannot change. The proof
    /// ends with the object lifetime and grants no access to its contents.
    pub fn stable(self) -> bool {
        matches!(
            self,
            Self::Struct { mutable: false } | Self::Tuple | Self::Prefix
        )
    }
}

/// Evaluated payload of a constructor with an immediate or direct representation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnumPayload {
    Empty,
    /// One evaluated reference and its absolute outgoing slot.
    Root(CallArgs),
    /// One evaluated child immediate. Store its dense rank in the parent,
    /// including rank zero as a present payload.
    Nested {
        args: CallArgs,
        child: PackedEnum,
    },
    Scalar(ScalarSnapshot),
}

/// Construction reads the staged payload and retires the complete
/// outgoing root bank. Projections leave the receiver live until commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnumOp {
    /// A proved fieldless value. No construction or outgoing
    /// window exists at this instruction, including on replay.
    Immediate {
        tag: u16,
    },
    /// Inspect a scalar ordinal without loading managed storage.
    PairTag {
        /// Verification limits this ordinal to zero and one.
        binary: bool,
        receiver: u32,
        expected: Option<u16>,
    },
    /// Guard the scalar ordinal before projecting the active root.
    GroupRoot {
        receiver: u32,
        payload: u32,
        tag: u16,
    },
    /// Guard the scalar ordinal before reading the scalar field.
    /// The verified payload home may skip an inactive nested tag.
    PairPayload {
        offset: u16,
        receiver: u32,
        payload: u32,
        tag: u16,
    },
    Construct {
        tag: u16,
        payload: EnumPayload,
    },
    Tag {
        receiver: u32,
        storage: TagStorage,
        expected: Option<u16>,
    },
    Scalar {
        receiver: u32,
        tag: u16,
    },
    /// Check the parent tag, then reconstruct the child immediate in a root.
    Nested {
        receiver: u32,
        tag: u16,
        child: PackedEnum,
    },
    Direct {
        receiver: u32,
    },
}

/// Representation of every live value of an exact enum application.
/// Empty variants are immediate. Reading a tag is total. Reading a
/// payload still requires the selected variant at the access PC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TagStorage {
    Immediate,
    /// A non-immediate carries its own ordinal. A forwarded Result
    /// error can carry a scalar immediate even in this representation.
    Header,
    /// This ordinal alone carries a proven non-null object. Every
    /// other variant of the exact application is an empty immediate.
    Direct(u16),
}

/// A fixed-array value either crosses the managed boundary or has
/// individual SSA lanes, independent of the private call ABI's width.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProductTransfer {
    ReadRoot(u32),
    WriteRoot(u32),
    Read(Box<[u32]>),
    Write(Box<[u32]>),
}

/// Transfers name the scalar components or root of an evaluated definition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transfer {
    ReadScalar(u32),
    ReadRoot(u32),
    /// Ordered scalar words of one value. The whole access has one PC.
    ReadGroup(ScalarGroup<u32>),
    WriteGroup(ScalarGroup<u32>),
    /// A canonical value of the exact verified member type. Its register
    /// representation alone need not identify the semantic width.
    WriteScalar(u32),
    /// An initialized reference value, including tagged immediates.
    /// Projection excludes Host proxies and transparent tuples.
    WriteRoot(u32),
}

impl Transfer {
    fn is_root(self) -> bool {
        matches!(self, Self::ReadRoot(_) | Self::WriteRoot(_))
    }

    /// The verified element layout fixes the bank and excludes Never.
    pub fn matches_array(self, storage: ArrayStorage) -> bool {
        if let Self::ReadGroup(words) | Self::WriteGroup(words) = self {
            return words.width() == 2 && storage.physical() == ArrayKind::Wide;
        }
        if matches!(storage.physical(), ArrayKind::Wide | ArrayKind::Product) {
            return false;
        }
        let kind = storage.logical();
        kind != ArrayKind::Never && (kind == ArrayKind::Ref) == self.is_root()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScalarOperand {
    Slot(u32),
    Immediate(i32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScalarCondition {
    Truthy(u32),
    EqualI32 { lhs: u32, rhs: u32 },
    LessI32 { lhs: u32, rhs: ScalarOperand },
}

/// Read the selector once. On a hit assign the same I32 to all original
/// destinations, including the selector if reused. A repeated destination
/// is valid. The default edge retains the original incoming state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    pub slot: u32,
    pub low: i32,
    pub dst: [u32; 2],
    pub target: usize,
    pub default: usize,
    /// Exact wire function and switch word PC within this image.
    pub site: (usize, usize),
    /// Consecutive signed keys starting at low, in ascending order.
    pub values: Box<[i32]>,
}

/// Origin of a projected unconditional edge, independent of block order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JumpKind {
    /// A straight-line instruction ended a block at a join.
    Fallthrough,
    /// Explicit transfer, including a residual switch edge.
    Forward,
    /// A Compact loop poll at the given word PC.
    BackEdge(usize),
}

/// Targets index `JitBody::blocks`. PCs identify the original verified instruction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScalarTerminator {
    Jump {
        target: usize,
        kind: JumpKind,
    },
    Branch {
        condition: ScalarCondition,
        yes: usize,
        no: usize,
    },
    Switch {
        slot: u32,
        cases: Vec<(u64, usize)>,
        default: usize,
    },
    Select(Box<Selection>),
    ForLoop {
        predicate: LoopPredicate,
        pc: u32,
        index: u32,
        /// Successful step result on both successors.
        next: u32,
        limit: u32,
        step: i32,
        back: usize,
        exit: usize,
    },
    /// A root source stays protected until the caller owns its result.
    Return {
        pc: usize,
        value: JitSlot,
    },
    Trap {
        pc: usize,
    },
    /// A sealed zero-argument failure in this installation. The general
    /// entry invokes the original Native and retains its trailing trap.
    NativeFailure {
        pc: usize,
        trap_pc: usize,
    },
}

impl ScalarTerminator {
    /// Whether this terminator owns a loop cancellation point.
    pub fn is_latch(&self) -> bool {
        matches!(
            self,
            Self::Jump {
                kind: JumpKind::BackEdge(_),
                ..
            } | Self::ForLoop { .. }
        )
    }

    /// Whether the block ends without a successful continuation.
    pub fn traps(&self) -> bool {
        matches!(self, Self::Trap { .. } | Self::NativeFailure { .. })
    }

    /// Projected block indices in edge order, including repeated targets.
    /// A switch visits the default first, then each case in stored order.
    pub fn successors(&self) -> impl Iterator<Item = usize> + '_ {
        let (first, second, cases): (_, _, &[_]) = match *self {
            Self::Jump { target, .. } => (Some(target), None, &[]),
            Self::Branch { yes, no, .. } => (Some(yes), Some(no), &[]),
            Self::ForLoop { back, exit, .. } => (Some(back), Some(exit), &[]),
            Self::Select(ref table) => (Some(table.target), Some(table.default), &[]),
            Self::Switch {
                default, ref cases, ..
            } => (Some(default), None, cases.as_slice()),
            Self::Return { .. } | Self::Trap { .. } | Self::NativeFailure { .. } => {
                (None, None, &[])
            }
        };
        first
            .into_iter()
            .chain(second)
            .chain(cases.iter().map(|&(_, target)| target))
    }
}

/// A poll failure can name the instruction or the fused loop's original back edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PollSite {
    Instruction(usize),
    ForLoopBackEdge(usize),
}

/// Negative native statuses preserve both the trap kind and its exact word PC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum JitTrap {
    Overflow,
    DivideByZero,
    RemainderByZero,
    ShiftOutOfRange,
    Trap,
    ArrayIndexOutOfBounds,
    /// The installed adapter at this word owns the failure message.
    NativeFailure,
    /// A cold poll returns the exact word when there is no physical
    /// frame. The parent attaches the adopted body and caller word.
    Cancelled,
    CancelledBackEdge,
    InvalidClampBounds,
    InvalidStringOffset,
}

impl JitTrap {
    const PC_BITS: u32 = 24;
    /// Exclusive bound of the native status word-PC lane.
    pub const PC_LIMIT: usize = 1 << Self::PC_BITS;
    const PC_MASK: u32 = Self::PC_LIMIT as u32 - 1;
    const SIGN: u32 = 1 << 31;

    pub fn status(self, pc: usize) -> Option<i32> {
        if pc >= Self::PC_LIMIT {
            return None;
        }
        Some((Self::SIGN | ((self as u32) << Self::PC_BITS) | pc as u32) as i32)
    }

    pub fn from_status(status: i32) -> Option<(Self, usize)> {
        if status >= 0 {
            return None;
        }
        let raw = status as u32;
        let trap = match (raw & !Self::SIGN) >> Self::PC_BITS {
            0 => Self::Overflow,
            1 => Self::DivideByZero,
            2 => Self::RemainderByZero,
            3 => Self::ShiftOutOfRange,
            4 => Self::Trap,
            5 => Self::ArrayIndexOutOfBounds,
            6 => Self::NativeFailure,
            7 => Self::Cancelled,
            8 => Self::CancelledBackEdge,
            9 => Self::InvalidClampBounds,
            10 => Self::InvalidStringOffset,
            _ => return None,
        };
        let pc = (raw & Self::PC_MASK) as usize;
        Some((trap, pc))
    }
}

/// Origin of a native trap in an unframed child or expanded region.
/// Status carries the innermost faulting word. Pair that body's Runtime
/// address with the call word in the closest physical ancestor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JitTrapOrigin {
    pub body: u32,
    pub caller_pc: u32,
}

impl JitTrapOrigin {
    /// Low half of the failure result. Rebase only this lane when an
    /// unframed child passes an expanded fault to its physical caller.
    pub const CALLER_MASK: u64 = u32::MAX as u64;

    /// Reserve zero for a trap in the materialized frame. The biased caller
    /// word and the body index each occupy one u32 lane.
    pub fn encode(body: usize, caller_pc: usize) -> Option<u64> {
        let body = u32::try_from(body).ok()?;
        let pc = u32::try_from(caller_pc).ok()?.checked_add(1)?;
        Some((u64::from(body) << 32) | u64::from(pc))
    }

    /// Return the selected child and parent call site for an unframed trap.
    pub fn decode(result: u64) -> Option<Self> {
        Some(Self {
            body: (result >> 32) as u32,
            caller_pc: (result as u32).checked_sub(1)?,
        })
    }
}

/// Outcome of a successful in-place self-tail call. It does not publish a result.
/// This confirms the active body and marks this frame for traces. Its certified
/// scalar self-tail sites may reuse that decision until this frame exits.
/// Every repeated call retains its feature-controlled cancellation check.
pub const JIT_STATUS_TAIL: i32 = 7;

/// The caller lends a scalar snapshot on its own stack. A null argument
/// pointer means both banks were staged in Runtime. The verified call PC
/// in the caller's image determines the argument and result widths, even
/// if the selected implementation uses a different transport.
/// The answer is a disjoint, aligned stack area with one u64 per
/// scalar in [JitSlot::Group] or one otherwise. Success writes the scalar
/// components in order. Any root stays in the caller's destination. Unit, reference, failure and
/// [JIT_STATUS_TAIL] leave the area untouched. The helper may grow Scratch
/// but must neither retain the pointers nor unwind.
pub type JitCallFn = unsafe extern "C" fn(*mut c_void, usize, *const u64, *mut u64) -> i32;

/// Execute the exact operation at this word PC. The caller synchronizes
/// the verified scalar inputs beforehand and reads outputs only on success
/// through the refreshed bank. The callback may reenter but never unwind.
pub type JitEffectFn = unsafe extern "C" fn(*mut c_void, usize) -> i32;

/// Prefix of the Runtime invocation for entries that use managed operations.
/// The prefix names the published frame between transfers. Private calls
/// carry their own depth and root pointer. At a stateful callback or
/// native fault they expose the youngest frame, including windows in spare
/// Scratch capacity. Initialize every local before entry and start with
/// null outgoing roots on public entry. Only an unstaged suffix of a
/// pending root window may remain uninitialized. A staged prefix must also
/// initialize holes on paths into a join. Publication preserves all live
/// arguments, fills gaps between local banks and sees complete outgoing
/// roots at the youngest frame. Consuming callbacks retire the whole window.
/// Other successful callbacks preserve it, even across relocation.
/// The scalar base stays at the last published frame. Pending children share
/// the published outgoing start as raw storage. Locals and staged scalars
/// stay in SSA until a consumer needs them. Every call consumes the
/// caller's entire outgoing window. A private child receives typed scalar
/// arguments independently of this stage. Only publication changes lengths.
/// A root is an opaque pointer-sized word, including inline enum data.
/// Only generated code between helpers may use these exclusive projections.
/// Stateful callbacks renew all bases before resuming native code, including
/// self-tail handoffs. A successful cancellation poll leaves them unchanged.
#[repr(C)]
#[derive(Default)]
pub struct JitBanks {
    /// Direct children to publish at this transfer, oldest first.
    pub pending: usize,
    pub roots: *mut *mut c_void,
    pub scalars: *mut u64,
    /// One caller word PC per spare physical frame, oldest first.
    /// Only the pending prefix has been initialized.
    pub sites: *mut u32,
    /// The published caller lends its outgoing start through the admitted
    /// scalar end to the youngest pending child. Renew after every transfer.
    pub staged: *mut u64,
    /// Initialized scalar inputs to the next stateful helper. A consumer
    /// takes one contiguous range. An effect reads up to two distinct
    /// local words. Nonempty ranges are disjoint and in increasing order.
    /// Runtime takes and resets this field on every stateful transition.
    pub inputs: [ScalarWindow; 2],
    /// Read-only between helpers. Every linked StaticRoot slot in this
    /// invocation must be in bounds, including those in retained bodies.
    /// Only a committed reference cell has a non-null word.
    pub static_roots: *const *mut c_void,
    /// Actor-local callable index. Renew after registration or collection.
    /// A short tag is usable only when its row matches the entry's selection.
    pub closure_rows: *const JitClosureRow,
    pub closure_row_count: usize,
    /// Exclusive between helpers. Only linked bitmap slots may project
    /// from this base, and only while the reservation callback is enabled.
    pub heap: *mut c_void,
    /// Inclusive bound on charged bytes until the next stateful transfer.
    /// A leaf cannot change this bound and renews the heap pointer on return.
    pub ceiling: usize,
    /// Only the immediately successful ordinary literal effect may supply
    /// the executing frame's attached constant rows. Null on renewal.
    pub literal_base: *const u8,
    /// Result of the immediately preceding successful banked call.
    /// Only the original active frame may receive a new physical budget.
    /// INACTIVE leaves the caller's private credit unchanged.
    pub renewed_capacity: JitCapacity,
    /// One count per size class. Only a diagnostic layout supplies offsets.
    #[cfg(feature = "jit-entry-counts")]
    pub inline_hits: [usize; 7],
}

/// Weak binding of a live generated closure tag. Zero denotes absence.
/// The row number is Runtime's one-based index into its dense owner table.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct JitClosureRow {
    pub image: u64,
    pub row: u16,
}

/// Independent headroom for publication slots, machine frames and both
/// outgoing banks. A caller can subtract four demands in one operation.
/// Active inputs use only 15 bits per lane. The lowest insufficient lane
/// sets its high bit. Higher lanes may borrow on this rejected path.
/// Only a difference with all high bits clear is usable as child credit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(transparent)]
pub struct JitCapacity(u64);

impl JitCapacity {
    /// The invocation cannot use private routes, even zero-storage expansions.
    /// Every lane starts at 0xffff. Subtracting any valid demand leaves
    /// all four guard bits set, without borrowing from a neighboring lane.
    pub const INACTIVE: Self = Self(u64::MAX);
    /// Only an adopted binding may spend this machine frame.
    /// Other lanes stay disabled, including for zero-demand expansions.
    pub const RETAINED: Self = Self(!Self::MACHINE | (1 << 16));
    /// Mask of the machine lane, including its guard bit.
    pub const MACHINE: u64 = 0xffff_0000;
    pub const GUARDS: u64 = 0x8000_8000_8000_8000;
    const LIMIT: u32 = 0x7fff;

    /// Excess capacity is unusable on the fast path. Runtime can still
    /// admit larger calls at their actual sites.
    pub fn available(frames: u32, machine: u32, banks: [u32; 2]) -> Self {
        let lanes = [frames, machine, banks[0], banks[1]].map(|n| n.min(Self::LIMIT));
        Self(Self::encode(lanes))
    }

    /// Required capacity and debit for a surviving call. Both direct
    /// transfer and partial inlining use the installed frame layout.
    pub fn frame(caller: &JitBody, site: &DirectCall, child: &JitBody) -> Option<(u64, u64)> {
        // Only the selected child's locals displace its descendants.
        // Its outgoing windows must fit but remain available to them.
        let bank = |base: u16, locals: usize, prefix: usize, outgoing: usize| {
            let start = usize::from(base).checked_sub(locals)?;
            let used = start.checked_add(prefix)?;
            let end = used.checked_add(outgoing)?;
            Some((u32::try_from(used).ok()?, u32::try_from(end).ok()?))
        };
        let (refs, rend) = bank(
            site.args.ref_base,
            caller.refs.len(),
            child.refs.len(),
            child.outgoing_refs,
        )?;
        let (scalars, send) = bank(
            site.args.scalars.base,
            caller.slots.len(),
            child.slots.len(),
            child.outgoing_scalars,
        )?;
        Some((
            Self::demand(1, 1, [rend, send])?,
            Self::demand(1, 1, [refs, scalars])?,
        ))
    }

    pub fn demand(frames: u32, machine: u32, banks: [u32; 2]) -> Option<u64> {
        let lanes = [frames, machine, banks[0], banks[1]];
        lanes
            .iter()
            .all(|&n| n <= Self::LIMIT)
            .then(|| Self::encode(lanes))
    }

    fn encode([frames, machine, refs, scalars]: [u32; 4]) -> u64 {
        u64::from(frames)
            | (u64::from(machine) << 16)
            | (u64::from(refs) << 32)
            | (u64::from(scalars) << 48)
    }
}

/// Diagnostic builds count machine entries below the Runtime boundary.
/// Both the emitter and its host use this build setting.
pub const COUNT_PRIVATE_ENTRIES: bool = cfg!(feature = "jit-entry-counts");

/// An actor-local, synchronous invocation context. Its pointers may not escape.
#[repr(C)]
pub struct JitVmCtx {
    /// Unique callback state. Any body with local roots or managed accesses
    /// requires a valid JitBanks prefix, even if a root is never read.
    pub runtime: *mut c_void,
    /// Stable, read-only atomic signal borrowed for this invocation.
    /// A null or dangling address is invalid when polls are enabled.
    pub cancel_flag: *const AtomicBool,
    /// Checks cancellation at a call or taken back edge without collecting.
    /// Success leaves the activation, pending calls and both banks untouched.
    /// An unframed failure relays a terminal status to the nearest frame.
    pub poll: unsafe extern "C" fn(*mut c_void, usize) -> i32,
    pub call: JitCallFn,
    pub effect: JitEffectFn,
    pub rem_f32: extern "C" fn(f32, f32) -> f32,
    pub rem_f64: extern "C" fn(f64, f64) -> f64,
    /// Successful entries write the exact body's terminal instruction PC.
    /// References stay in Runtime's root bank; this field does not publish them.
    pub return_pc: usize,
    /// Only current eligible activations receive usable capacity.
    /// Zero spare frames still allow substitution without publication.
    pub capacity: JitCapacity,
    /// Diagnostic child count for this invocation. The context layout is
    /// identical across builds. Ordinary code leaves this field untouched.
    pub direct_entries: u64,
    /// Complete a published child or propagate a fault. On success the
    /// control word holds the return PC and the result carries scalar
    /// bits or zero. For a successful group only, result is the address
    /// of all its initialized u64 words in the caller's private result area,
    /// readable for this callback. On failure the high half holds status.
    /// For a native trap the result then carries a [JitTrapOrigin] or
    /// zero for a physical frame. This callback must contain any unwind.
    pub finish: Option<unsafe extern "C" fn(*mut c_void, u64, u64) -> i32>,
    /// Immutable 16-byte tagged entries on 64-bit targets. A verified
    /// string index selects the live, leased slot at byte eight.
    pub constants: *const u8,
    /// Noncollecting comparison of equal-length byte ranges. String equality
    /// limits calls to one poll batch. Affix queries can compare a whole pattern.
    /// Both pointers must address the supplied byte count. Zero means equal.
    pub compare_bytes: unsafe extern "C" fn(*const c_void, *const c_void, usize) -> c_int,
    /// No Host capability has been issued in this actor. Required when
    /// a constructor lacks an opaque-input proof or a Buffer accepts
    /// a new reference. Read-only operations need no such proof.
    pub no_host_handles: u8,
    /// Allocation generation selected at entry, including for pending
    /// children. The maximum value requires Runtime's overflow table.
    pub struct_epoch: u16,
    /// Exact constant table identity. Mounted AOT uses its wire module.
    /// Use constants directly only on a matching ordinary literal load.
    pub constant_owner: u64,
    /// Pass the exact reservation request without collection or reentry.
    /// A non-null result must be initialized immediately before publication.
    /// Enabling this also lends the linked bitmap slots in [JitBanks].
    pub reserve: Option<unsafe extern "C" fn(*mut c_void, usize) -> *mut u8>,
    /// Pure builtin hash. Takes no execution state and cannot observe roots.
    pub hash_scalar: extern "C" fn(ScalarHash, u64) -> u64,
    /// Try an installed Native slot with the exact initialized root and
    /// scalar argument windows and the private depth for Guard ownership.
    /// Null leaves the call untouched. On success, root a reference result
    /// before any transfer. Unit uses its non-null receiver only
    /// to signal a committed edit. The leaf cannot collect, reenter or
    /// change the banks, and must never report a miss after a commit.
    pub native_leaf: Option<
        unsafe extern "C" fn(*mut c_void, u32, *const *mut c_void, *const u64, usize) -> *mut u8,
    >,
    /// Only on a native trap escaping the public entry. Zero names the
    /// physical frame. Otherwise [JitTrapOrigin] names its expanded callee.
    pub trap_origin: u64,
    /// Immutable adopted directory, or null to disable private transfers.
    /// The published root follows [directory]. Unpublished
    /// slots have no function or an absent branch.
    pub bindings: *const *const c_void,
    /// Independently admitted pages indexed by the live closure tag.
    /// Only the current image may supply these. A tag outside
    /// `0..closure_count` or a null directory requires ordinary replay.
    pub closures: *const *const c_void,
    pub closure_count: usize,
    /// Nonzero executing selection for private closure dispatch. Check
    /// [JitBanks::closure_rows] even when comparing an embedded short tag.
    pub closure_image: u64,
    /// Borrowed immutable application directory for [Self::method_slot].
    pub method_rows: *const c_void,
    /// Noncollecting leaf. Resolve the live box application, verified
    /// ancestor position (zero for self) and method ordinal to a stable
    /// slot in [Self::bindings]. Null or `usize::MAX` requires replay.
    pub method_slot: Option<unsafe extern "C" fn(*const c_void, u32, u32, u32) -> usize>,
    /// Build a small reference array from a live element and a u64 length.
    /// Requires no Host handles. Null is a side-effect-free miss. A non-null
    /// result must be rooted before a transfer. The leaf cannot collect.
    pub repeat_ref: Option<unsafe extern "C" fn(*mut c_void, *mut c_void, u64) -> *mut u8>,
    /// Borrow a complete immutable UTF-8 tail without reentry or collection.
    /// Decoding reports an invalid byte offset as u64::MAX.
    pub decode_char: unsafe extern "C" fn(*const u8, usize, u64) -> u64,
    pub count_chars: unsafe extern "C" fn(*const u8, usize) -> u64,
    /// Overlapping initialized ranges of root-free elements, in bytes.
    pub move_bytes: unsafe extern "C" fn(*mut c_void, *const c_void, usize) -> *mut c_void,
}

/// Arguments and result pointers carry scalar bits only. Reference
/// arguments and results stay in Runtime-owned slots. The entry consumes
/// its ingress prefix before a nested call can relocate that bank.
/// The disjoint, aligned output holds n + 1 consecutive u64 words for
/// a [JitBody::group_result] of width n and one word otherwise. Success
/// writes the scalar or all n components and any root before publishing
/// [GroupResult::marker] in the final word. Only then does the entry set [JitVmCtx::return_pc] to
/// the exact Compact return word without invoking a return helper.
/// Unit, managed references and nonzero statuses leave the output untouched.
/// The entry may neither retain the pointers nor unwind.
pub type JitEntryFn = unsafe extern "C" fn(*mut JitVmCtx, *const u64, *mut u64) -> i32;

/// Public code and its pre-prologue stack bound must be selected together.
#[derive(Debug, Clone, Copy)]
pub struct JitCode {
    function: JitEntryFn,
    stack_bytes: usize,
}

/// Opaque private entry address. Generated code alone may call it.
/// The host platform register convention takes the context, reference
/// parameters as opaque i64 carriers in bank order, then
/// scalar parameters in bank order (Unit and Bool i8, Char i32, other
/// numerics at slot width). For [LeafExport::Closure], insert the two
/// capture bank pointers (roots, scalars) immediately after the context.
/// Only explicit arguments follow. Borrow these banks for this call only,
/// reading a prefix only when its declared length is nonzero.
/// With [JitBody::scalar_receiver], pass scalar
/// zero as an i64 carrier before the references. A reference receiver
/// already occupies that position. Only a body with [JitBody::group_result]
/// takes a final pointer after all ordinary parameters. The caller lends
/// a disjoint, aligned area of one u64 per component for this call.
/// On success write all components there and return zero in the first
/// register. On failure leave the area untouched. Never retain
/// the address. The two register results remain payload and control (i64).
/// Negative control carries a native trap status in its upper half.
/// On failure the payload is zero for a local trap or a [JitTrapOrigin]
/// for a nested trap in this image.
/// Success carries the word PC below and the u16 source slot above
/// for a reference (zero otherwise). Protect a returned reference
/// before any stateful transfer.
pub type JitLeafFn = unsafe extern "C" fn();

/// One selected private target. A missing entry preserves the original
/// call. The dense body index names the adopted image for trap reporting.
#[derive(Debug, Clone, Copy, Default)]
#[repr(C)]
pub struct JitLeafBinding {
    pub function: Option<JitLeafFn>,
    pub body: u32,
    /// Zero in the slot directory. Compare before entering a closure.
    pub signature: u32,
}

/// One exact body. Only the current binding may assume that ordinary
/// calls still select the implementations from this compilation.
#[derive(Debug)]
pub struct JitEntry {
    #[cfg(feature = "jit-dump")]
    pub direct_decisions: Box<[diagnostics::DirectDecision]>,
    general: JitCode,
    current: JitCode,
    assumptions: Box<[u32]>,
    local_roots: Option<Arc<roots::LocalRoots>>,
    leaf: Option<(JitLeafFn, usize)>,
    code_bytes: usize,
}

impl JitEntry {
    /// # Safety
    /// The function must implement the JIT ABI for its exact projected body,
    /// report its word PCs and bound its own machine frame by `stack_bytes`.
    /// Direct calls must reserve machine and publication storage before entry,
    /// keep the selected target alive and initialize all physical root
    /// locals before entry. Initialize arguments before use and the youngest
    /// outgoing roots before publication. The publisher must initialize
    /// skipped parent slots before extending the root bank. Stage scalar
    /// operands and restore the parent only on success. Include each
    /// unconditionally reserved child's peak in the caller's stack bound.
    /// A pure subtree may prepay all capacity at once if it cannot exit
    /// to Runtime before success or a terminal native trap. No pending
    /// frame or raw address may escape the invocation.
    /// `code_bytes` includes private implementations and entry adapters.
    /// The general entry must permit rebinding every ordinary call.
    pub unsafe fn new(function: JitEntryFn, stack_bytes: usize, code_bytes: usize) -> Self {
        let general = JitCode {
            function,
            stack_bytes,
        };
        Self {
            #[cfg(feature = "jit-dump")]
            direct_decisions: Box::default(),
            general,
            current: general,
            assumptions: Box::default(),
            local_roots: None,
            leaf: None,
            code_bytes,
        }
    }

    /// Install a distinct current implementation for the same body.
    ///
    /// # Safety
    /// All [Self::new] obligations apply with the additional guarantee
    /// that this invocation has active capacity, even if every lane is zero.
    /// The bound and text size cover this implementation independently.
    pub unsafe fn with_current(
        mut self,
        function: JitEntryFn,
        stack_bytes: usize,
        code_bytes: usize,
    ) -> Self {
        self.current = JitCode {
            function,
            stack_bytes,
        };
        self.code_bytes += code_bytes;
        self
    }

    /// Attach the current implementation's dependencies before publication.
    ///
    /// # Safety
    /// The list must cover [Self::assumptions] for this entry and its export.
    pub unsafe fn with_assumptions(mut self, inputs: Box<[u32]>) -> Self {
        self.assumptions = inputs;
        self
    }

    /// Sorted unique compilation input indices used by the current entry
    /// or its exported leaf. Includes absorbed implementations even without
    /// a standalone entry. Follow linked dependencies in this same image
    /// through cycles, independent of each target's public eligibility.
    /// The general entry needs none of these bindings.
    pub fn assumptions(&self) -> &[u32] {
        &self.assumptions
    }

    /// Attach local root maps and an optional private export.
    ///
    /// # Safety
    /// All ordinary binding indices must be stable slots with the
    /// linked signatures. Null bindings preserve the original call.
    /// The export must implement [JitLeafFn] for this body with the supplied
    /// stack bound, no frame publication, literals or stateful transitions.
    /// These guarantees cover every nested private call in the export.
    /// An attached map must match the exact local prefix and cover every
    /// root readable before replacement, including active operands until
    /// the callee owns the arguments and any receiver prefix.
    pub unsafe fn with_linkage(
        mut self,
        local_roots: Option<Arc<roots::LocalRoots>>,
        leaf: Option<(JitLeafFn, usize)>,
    ) -> Self {
        self.local_roots = local_roots;
        self.leaf = leaf;
        self
    }

    /// Absent for entries without local root maps.
    pub fn local_roots(&self) -> Option<&Arc<roots::LocalRoots>> {
        self.local_roots.as_ref()
    }

    pub fn leaf(&self) -> Option<(JitLeafFn, usize)> {
        self.leaf
    }

    /// Select once for the invocation, before checking machine headroom.
    pub fn select(&self, active: bool) -> &JitCode {
        if active { &self.current } else { &self.general }
    }
}

impl JitCode {
    pub fn stack_bytes(&self) -> usize {
        self.stack_bytes
    }

    /// # Safety
    /// The caller must retain the image owner, admit the exact body and stack,
    /// supply its readable parameter prefix and keep the invocation context
    /// valid until control returns. For the full invocation, `out` must point
    /// to disjoint, aligned writable storage for n + 1 u64 words for a
    /// [JitBody::group_result] of width n, one otherwise. This includes bodies
    /// with no successful exit. Only a successful scalar or group return
    /// initializes an answer, in the order specified by [JitEntryFn].
    /// Scalar inputs and callback results must be canonical for their
    /// exact semantic types, including narrow values in wider registers.
    /// Any local roots or managed operations require the JitBanks contract. No Rust
    /// borrow may access those slots while generated code uses them. Live
    /// receivers must belong to this actor or its immutable literal leases
    /// and match the admitted layouts. A dynamic callable is a live object
    /// even with zero capacity. Its header can be read before admission.
    /// A dispatch tag must remain unique to the exact lease and body
    /// throughout their lifetime. The caller must supply the checked
    /// projection for that exact image. On any transition that can collect,
    /// relocate storage or reenter, all bank and heap addresses expire.
    /// Reacquire local and static roots from the renewed banks before further use.
    /// Static literal addresses must denote immutable process-lifetime Strings.
    /// The outer constants belong to constant_owner and are attached to
    /// this actor. Only a successful ordinary literal effect may return
    /// an attached base in [JitBanks::literal_base] after renewal. Its
    /// immutable rows must remain pinned for that frame, including across GC.
    /// If [JitVmCtx::reserve] is present, the exclusive heap projection
    /// must support every linked [BitmapSlot] offset. Keep its ceiling
    /// valid until the next stateful transfer and renew the heap base
    /// after every helper borrowing the heap, including a leaf miss.
    /// Non-null bindings must cover all referenced stable slots and
    /// method indices, pinned in the adopted image through this drive.
    /// Every present target must match the caller's full [JitLeafFn]
    /// signature, including parameter banks and any trailing group output.
    /// Method rows must cover every live box, ancestor and method ordinal.
    /// Methods take the receiver word first, then roots and typed scalars.
    /// With bindings the machine lane must be active, and each credit
    /// must cover every present private export's peak.
    /// Initialize the trap origin to zero. The selection
    /// must match the context's active capacity. Active
    /// capacity requires a matching current image. Machine calls need
    /// initialized JitBanks with no pending calls. Successful banked calls
    /// must set [JitBanks::renewed_capacity] to INACTIVE or to the current
    /// headroom of the same active outer frame with its original machine
    /// credit. Private children cannot borrow the caller's budget.
    /// Machine calls require a valid finish callback
    /// and enough space for the stated number of largest machine frames.
    /// Starting at the current outgoing bases, each bank must be exclusively
    /// writable through its capacity lane. For a nonzero scalar lane,
    /// `staged` must point at that outgoing start, including after renewal.
    /// Only ranges initialized by the transfer may be read in spare storage.
    /// A successful helper must restore
    /// at least that much storage at the renewed bases. The sites buffer
    /// must hold one u32 per spare physical frame. Its initialized prefix
    /// stays private to this invocation until the next publication.
    /// All observable callbacks must publish pending calls oldest first
    /// into admitted Scratch storage, including the live scalar stage,
    /// before touching execution state.
    pub unsafe fn invoke(&self, ctx: *mut JitVmCtx, args: *const u64, out: *mut u64) -> i32 {
        // SAFETY: the caller supplies the admitted invocation for this entry.
        unsafe { (self.function)(ctx, args, out) }
    }
}

/// Entries are indexed by the exact Compact function index, not a live dispatch slot.
#[derive(Debug)]
pub struct JitImage {
    largest_frame: usize,
    entries: image::Entries,
    functions: Box<[origins::Function]>,
    _owner: Arc<dyn NativeCodeOwner>,
}
