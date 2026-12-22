// These fields move into the Runtime handoff with the same meaning.
const handoff = {
  iterations: ['Private iteration plans indexed by original function.', '按原函数索引的内部迭代计划。'],
  groups: [
    'Linked placements and call windows for by-value components.',
    '按值传递的组件在链接后使用的存储位置和调用窗口。',
  ],
  frames: [
    'VM slot placements. Functions without a plan use the Compact banks directly.',
    'VM 槽位布局。没有专用方案时直接使用 Compact 的槽位组。',
  ],
  storage_layouts: [
    'Packed enum domains and scalar product layouts.',
    '紧凑枚举取值域和标量值记录的布局。',
  ],
  layouts: ['Physical type layouts indexed by module.', '按模块索引的类型物理布局。'],
  layout_definitions: [
    'Canonical definition row for each nominal layout.',
    '每个名义类型布局对应的规范定义行。',
  ],
  enum_storage: [
    'Physical enum representations bound to the chosen installation.',
    '绑定到当前安装实例的枚举物理表示。',
  ],
  decoded: [
    'Decoded instructions for each function, ordered by word offset.',
    '按函数保存的解码指令，按指令字偏移排列。',
  ],
  known_receivers: [
    'Proven receiver origins ordered by function and instruction.',
    '已确认的接收者来源，按函数和指令排序。',
  ],
  owners: ['ModuleRef identifying the owner of each function.', '各函数所属模块的 ModuleRef。'],
  vtable_abis: [
    'Checked interface applications indexed by module and vtable.',
    '按模块和虚表索引的已验证接口实例。',
  ],
  closures: [
    'Capture layouts for functions with closure entries.',
    '带闭包入口的函数对应的捕获值布局。',
  ],
  park_liveness: [
    'Await masks in PC order for each function. Empty for bodies without Await.',
    '每个函数按指令地址排列的 Await 掩码。没有 Await 时为空。',
  ],
  self_tail_calls: [
    'Self tail calls eligible for frame reuse in each function.',
    '每个函数中可复用栈帧的自身尾调用。',
  ],
}

export const bytecode = {
  CompactProgram: {
    caption: ['Portable program', '可移植程序'],
    fields: {
      overflow: [
        'Arithmetic overflow policy for the executable graph.',
        '整个可执行程序的算术溢出策略。',
      ],
      root: ['ModuleRef selecting the root module.', '指向根模块的 ModuleRef。'],
      modules: ['Module definitions addressed by ModuleRef.', '通过 ModuleRef 查找的模块定义。'],
      functions: [
        'Global function table shared by every caller.',
        '所有调用者通过 FunctionRef 访问的全局函数表。',
      ],
      entry: ['Optional function selected to start execution.', '启动执行时选用的可选入口函数。'],
      source_manifest: [
        'Optional source document identities and extents for diagnostics.',
        '可选的源文档标识和长度，供诊断定位。',
      ],
      reflection: ['Optional records exposed through reflection.', '可供反射访问的可选记录。'],
      reload: [
        'Optional evidence used to check update compatibility.',
        '检查热更新兼容性所需的可选依据。',
      ],
    },
  },
  CompactFunction: {
    caption: ['Function to verify', '待验证的函数'],
    fields: {
      identity: [
        'Concrete function identity. Its declaration selects the owning module.',
        '具体函数标识。声明决定该函数所属的模块。',
      ],
      signature: [
        'User parameters in ABI order and the result type. Captures have a separate prefix.',
        '按 ABI 顺序排列的用户参数及结果类型。捕获值另占前缀。',
      ],
      refs: [
        'Types of local reference slots. The outgoing window begins after them.',
        '局部引用槽位的类型，其后是传出参数窗口。',
      ],
      scalars: [
        'Types of local scalar slots before the outgoing scalar window.',
        '传出标量参数窗口之前的局部标量槽位类型。',
      ],
      max_out_refs: [
        'Maximum reference slots needed to stage outgoing arguments.',
        '暂存传出实参所需的最大引用槽位数。',
      ],
      max_out_scalars: [
        'Maximum scalar slots needed to stage outgoing arguments.',
        '暂存传出实参所需的最大标量槽位数。',
      ],
      access: ['Visibility of this body to other declarations.', '此函数体对其他声明的可见性。'],
      role: [
        'Identifies the body’s execution role, such as ordinary or resume code.',
        '区分普通函数体、恢复代码等执行角色。',
      ],
      words: [
        'Encoded instruction words including prefixes and extensions.',
        '编码后的指令字，包含前缀和扩展字。',
      ],
      switches: [
        'Function-local tables referenced by Switch instructions.',
        'Switch 指令引用的函数内跳转表。',
      ],
      interface_calls: [
        'Local contracts selected by CallInterface operands.',
        'CallInterface 操作数选择的函数内调用契约。',
      ],
      debug: [
        'Instruction origins and Watch intervals for this body.',
        '本函数体的指令来源及 Watch 区间。',
      ],
    },
  },
  ParkLiveness: {
    caption: ['Roots at suspension', '挂起点的根集合'],
    fields: {
      pc: [
        'Word offset of Await, including a Wide prefix when present.',
        'Await 的起始字偏移，有 Wide 前缀时从前缀算起。',
      ],
      ordinal: [
        'Decoded instruction index used to locate the operand and resume destination.',
        '解码后指令的序号，用于定位等待对象和恢复结果的目标槽位。',
      ],
      program: [
        'Reference mask needed by the continuation. The awaited operand has its own root.',
        '恢复执行所需的引用掩码。等待对象由独立的根保护。',
      ],
      watched: [
        'Additional references retained solely for Watch, excluding program roots.',
        '仅为 Watch 额外保留的引用，不含程序根。',
      ],
    },
  },
  VerifiedCompactProgram: {
    caption: ['Verified program', '已验证的程序'],
    fields: {
      ...handoff,
      program: [
        'Compact input after removal of rejected optional metadata.',
        '清除未通过检查的可选元数据后的 Compact 程序。',
      ],
      native_inputs: [
        'Per-function inputs prepared for Native projection.',
        '为 Native 投影准备的各函数输入。',
      ],
      applications: [
        'Shared concrete type applications derived for this program.',
        '为当前程序推导并共享的具体类型实例。',
      ],
      length_bindings: [
        'Function index and word PC of constructors that can supply a dynamic length.',
        '能提供动态长度的构造操作所在的函数索引和指令字地址。',
      ],
      flow: [
        'Reachable control flow per function, released on Runtime handoff.',
        '各函数的可达控制流，交给 Runtime 时释放。',
      ],
    },
  },
  VerifiedCompactParts: {
    caption: ['Runtime handoff', '交给 Runtime 的数据'],
    fields: {
      ...handoff,
      program: [
        'Owned program moved out of the verified product. Editing it invalidates derived facts.',
        '从验证结果中移出的程序。修改程序会使派生结果失效。',
      ],
    },
  },
  Budget: {
    caption: ['Verification budget', '验证预算'],
    fields: {
      cancel: [
        'Shared cancellation token polled while verifying this body.',
        '验证函数体期间轮询的协作式取消令牌。',
      ],
      work: [
        'Work units left for instruction checks and repeated analysis. Watch has a separate allowance.',
        '指令检查和重复分析的剩余工作量。Watch 单独计量。',
      ],
      expanded_bytes: [
        'Bytes left for expanded argument windows and Switch targets in this function.',
        '本函数展开参数窗口和 Switch 目标列表的剩余字节数。',
      ],
      park_bytes: [
        'Bytes left for suspension records and masks. Watch masks use a separate budget.',
        '挂起记录和掩码的剩余字节数。Watch 掩码单独计量。',
      ],
    },
  },
  VerifiedBody: {
    caption: ['Body verification result', '函数体验证结果'],
    fields: {
      decoded: ['Instructions in decoded order for this function.', '本函数按解码顺序排列的指令。'],
      owner: ['Index of the module that owns this body.', '本函数体所属模块的索引。'],
      calls: ['Call sites with a proven receiver origin.', '已确定接收者来源的调用点。'],
      length_bindings: [
        'Word PCs of constructors that can supply a dynamic length.',
        '可提供动态长度的构造操作所在的指令字地址。',
      ],
      flow: [
        'Sealed reachable blocks and ordered edges for this body.',
        '本函数体验证后的可达基本块及有序边。',
      ],
      park_liveness: [
        'Records linking each Await site to its root masks.',
        '各 Await 挂起点与根掩码的对应记录。',
      ],
      self_tail_calls: [
        'Self tail calls that may reuse the current frame.',
        '可以复用当前栈帧的自身尾调用。',
      ],
    },
  },
  Effect: {
    caption: ['Instruction effects', '指令读写效果'],
    fields: {
      reads: [
        'Up to three direct local reads checked before writes.',
        '写入前检查的直接读取槽位，最多三个。',
      ],
      write: [
        'Local slot initialized by the primary result, if present.',
        '主结果写入并初始化的局部槽位，可能为空。',
      ],
      temporary_write: [
        'Additional slot written by a fused intermediate result.',
        '融合指令为中间结果额外写入的槽位。',
      ],
      window: [
        'How this instruction stages, consumes or checks outgoing arguments.',
        '指令如何暂存、消费或检查传出参数。',
      ],
    },
  },
  Control: {
    caption: ['Possible successors', '可能的后继'],
    fields: {
      Next: ['Continue at the next decoded instruction.', '继续执行下一条解码指令。'],
      Stop: ['End this path with no successor.', '当前路径结束，没有后继。'],
      Jump: ['Transfer to the specified decoded instruction index.', '跳转到指定的解码指令序号。'],
      Branch: ['Fall through or jump to the target ordinal.', '顺序执行或跳到目标指令。'],
      BackEdge: [
        'Transfer back to a target and record whether fallthrough is possible.',
        '记录回跳目标以及是否允许继续顺序执行。',
      ],
      Switch: [
        'Ordered target ordinals, including repeated destinations.',
        '按分支顺序记录目标指令序号，保留重复目标。',
      ],
    },
  },
  Step: {
    caption: ['One instruction’s effects', '单条指令的分析记录'],
    fields: {
      pc: [
        'Starting word offset used to locate verification errors.',
        '指令起始字偏移，用于定位验证错误。',
      ],
      effect: ['Slot reads, writes and argument-window actions.', '槽位读写和参数窗口操作。'],
      control: ['Successor rule for this instruction.', '此指令的后继选择规则。'],
      watch: [
        'Index into the Watch mask history for this PC.',
        '当前指令地址对应的 Watch 掩码历史索引。',
      ],
    },
  },
  State: {
    caption: ['Working slot state', '槽位工作状态'],
    fields: {
      initialized: [
        'Bitmap of local slots known to be initialized.',
        '记录确定已初始化的局部槽位的位图。',
      ],
      window: [
        'Type IDs of staged arguments. Zero marks an unwritten slot.',
        '暂存实参的类型 ID，零表示尚未写入。',
      ],
      written: [
        'Indices to clear when resetting the outgoing window.',
        '重置传出参数窗口时需要清空的槽位索引。',
      ],
      staged_refs: [
        'End of the staged reference prefix. Some(0) means only scalars were staged.',
        '已暂存引用前缀的末端。Some(0) 表示只暂存了标量。',
      ],
    },
  },
  Snapshot: {
    caption: ['Block entry snapshot', '基本块入口快照'],
    fields: {
      initialized: [
        'Locals initialized on every incoming path seen so far.',
        '目前所有入边上均已初始化的局部槽位。',
      ],
      definite: [
        'Window slots with the same type ID on all incoming paths.',
        '各条入边上类型 ID 一致的参数窗口槽位及其类型。',
      ],
      staged_refs: [
        'Largest staged reference extent across the incoming paths.',
        '所有入边中暂存引用范围的最大末端。',
      ],
    },
  },
  Entry: {
    caption: ['Forward worklist entry', '前向分析的基本块条目'],
    fields: {
      range: [
        'Half-open range of decoded instructions in this block.',
        '本块包含的解码指令序号范围，左闭右开。',
      ],
      state: [
        'Merged input snapshot, absent until the block is reached.',
        '合并后的入口快照。基本块首次可达前为空。',
      ],
      visited: [
        'Tracks repeat visits charged against the work budget.',
        '标识是否已处理过本块，用于计量重复分析的工作量。',
      ],
      queued: ['Prevents adding the same pending block twice.', '标识本块是否在队列中，防止重复入队。'],
    },
  },
  Flow: {
    caption: ['Forward worklist', '前向分析工作队列'],
    fields: {
      indices: ['Maps block entry ordinals to block indices.', '将基本块入口指令序号映射到基本块索引。'],
      entries: [
        'One instruction range and incoming state per block.',
        '每个基本块的指令范围和入口状态。',
      ],
      pending: [
        'Blocks awaiting processing after an incoming state change.',
        '入口状态改变后等待处理的基本块。',
      ],
      bytes_left: [
        'Bytes still available for forward entry snapshots.',
        '前向分析仍可用于入口快照的字节数。',
      ],
    },
  },
  Cfg: {
    caption: ['Temporary block index', '临时基本块索引'],
    fields: {
      indices: [
        'Maps entry ordinals to block indices before sealing.',
        '封装前用于从入口指令序号查找基本块的索引。',
      ],
      blocks: [
        'Instruction ranges and entry windows. An absent window marks an unreachable block.',
        '指令范围和入口窗口状态。没有入口状态表示基本块不可达。',
      ],
    },
  },
  VerifiedFlow: {
    caption: ['Verified control flow', '已验证的控制流'],
    fields: {
      inputs: [
        'Reference and scalar input counts including captures.',
        '引用和标量的输入数量，包含捕获值。',
      ],
      operands: ['Verified operand roles for decoded operations.', '各解码操作已验证的操作数用途。'],
      blocks: ['Reachable blocks in decoded instruction order.', '按解码指令顺序排列的可达基本块。'],
      targets: [
        'Ordered successor block indices. Repeated Switch arms remain distinct.',
        '按顺序保存的后继块索引。Switch 的重复分支仍各占一项。',
      ],
    },
  },
  EntryWindow: {
    caption: ['Staged arguments', '入口暂存参数'],
    fields: {
      staged_refs: [
        'Possible staged reference extent. None means the whole window is clean.',
        '可能暂存引用的范围末端。None 表示整个窗口为空。',
      ],
    },
  },
  Block: {
    caption: ['Verified basic block', '已验证的基本块'],
    fields: {
      ops: ['Half-open range of decoded operation ordinals.', '解码操作序号范围，左闭右开。'],
      staged: ['Argument-window state on entry to this block.', '进入该块时的参数窗口状态。'],
      edges: [
        'Starting offset into VerifiedFlow.targets for this block’s successors.',
        '本块的后继列表在 VerifiedFlow.targets 中的起始偏移。',
      ],
    },
  },
  Mask: {
    caption: ['Watch mask boundary', 'Watch 掩码边界'],
    fields: {
      pc: ['First word PC where this active mask applies.', '这份活跃掩码开始生效的指令字地址。'],
      words: ['Nonempty bitmap words paired with their word indices.', '非空位图字及其在位图中的索引。'],
    },
  },
  Watches: {
    caption: ['Watch mask history', 'Watch 掩码历史'],
    fields: {
      0: [
        'Active masks at interval boundaries in ascending PC order.',
        '按指令地址升序保存的区间边界活跃掩码。',
      ],
    },
  },
  'liveness::Block': {
    caption: ['Backward flow state', '反向活跃性分析状态'],
    fields: {
      predecessors: [
        'Blocks that receive changes to this block’s live-in set.',
        '本块入口活跃集合变化时需要更新的前驱块。',
      ],
      live_out: ['Reference bitmap required after the block exits.', '离开本块后仍需保留的引用位图。'],
      queued: [
        'Whether this block is already waiting for the backward pass.',
        '本块是否已在反向分析队列中。',
      ],
      visited: ['Tracks repeated processing in the current solve.', '标识本轮求解是否已处理过该块。'],
      merged: [
        'Distinguishes the first copied input from subsequent unions.',
        '区分首次复制输入和后续的集合合并。',
      ],
    },
  },
  Demand: {
    caption: ['Liveness purpose', '活跃性分析用途'],
    fields: {
      Program: ['Compute references needed for resumed execution.', '计算恢复执行所需的引用。'],
      Debug: [
        'Use Watch intervals to derive additional debugger demand.',
        '根据 Watch 区间计算调试器额外需要的引用。',
      ],
    },
  },
  Analysis: {
    caption: ['Backward liveness', '反向活跃性分析'],
    fields: {
      steps: ['Borrowed instruction effects for the backward scan.', '反向扫描时借用的指令效果记录。'],
      flow: [
        'Borrowed control-flow graph providing block ranges and reachability.',
        '借用的控制流图，提供基本块范围和可达性。',
      ],
      ref_count: [
        'Reference slots considered by the liveness bitmap.',
        '活跃位图所覆盖的引用槽位数量。',
      ],
      blocks: [
        'Per-block predecessor lists and live-out rows for this solve.',
        '本轮求解中各块的前驱列表和出口活跃位图。',
      ],
      live: [
        'Reusable scratch bitmap for scanning one block backward.',
        '反向扫描单个基本块时复用的临时位图。',
      ],
    },
  },
}
