export const mir = {
  BasicBlock: {
    caption: ['MIR basic block', 'MIR 基本块'],
    fields: {
      parameters: ['SSA values defined at block entry.', '在块入口定义的 SSA 值。'],
      edge_arguments: [
        'Arguments by successor, in parameter order.',
        '按后继分组、与目标参数对齐的实参。',
      ],
      instructions: ['Operations before the terminator.', '终结指令之前的操作。'],
      instruction_spans: [
        'Source range for each operation, kept aligned during edits.',
        '与每条操作同步移动的源码范围。',
      ],
      instruction_scopes: ['Lexical scope index for each operation.', '每条操作的词法作用域索引。'],
      terminator: ['Final control transfer, absent while building.', '块末控制转移，构建中可缺失。'],
      terminator_span: ['Source range of the control transfer.', '控制转移的源码范围。'],
      terminator_scope: ['Lexical scope at the control transfer.', '控制转移所在的词法作用域。'],
    },
  },
  RemovalPlan: {
    caption: ['Pending deletions', '待执行的删除计划'],
    fields: {
      instructions: [
        'Instruction positions grouped by function and block, descending within a block.',
        '按函数和块分组的指令位置，块内降序。',
      ],
      blocks: ['Edits indexed by original block ID.', '按原始块编号定位的编辑。'],
      rewrites: ['Aliases used to rewrite surviving operands.', '用于重写剩余操作数的别名。'],
      forwarded_moves: [
        'Moves eliminated by forwarding, counted separately.',
        '通过值转发消除的移动操作数，单独统计。',
      ],
      instructions_in_removed_blocks: ['Instructions lost with entire blocks.', '随整块删除的指令数。'],
    },
  },
  Marker: {
    caption: ['Reachability and use marks', '可达性与使用标记'],
    fields: {
      function: ['Function being swept.', '待清理的函数。'],
      reachable: ['Blocks reachable from the entry.', '从入口可达的块。'],
      definitions: [
        'Maps temporaries to instructions or block parameters.',
        '临时值对应的定义指令或块参数。',
      ],
      incoming: ['Predecessors and their successor ordinals.', '前驱以及前驱中的后继序号。'],
      retained: ['Blocks that must remain after cleanup.', '清理后必须保留的块。'],
      live: ['Temporary definitions needed by retained work.', '保留的操作需要的临时值定义。'],
      aliases: ['Forwarded values for rewriting uses.', '重写使用处时用到的转发值。'],
      pending: ['Blocks and values awaiting propagation.', '等待传播的块和值。'],
    },
  },
  Available: {
    caption: ['Scoped expression table', '作用域内的表达式表'],
    fields: {
      leaders: ['Available expression and the SSA value to reuse.', '可用表达式及可复用的 SSA 值。'],
      inserted: [
        'Insertion order used to undo entries on scope exit.',
        '退出作用域时按插入顺序回退记录。',
      ],
      aliases: ['Earlier values that replace equivalent temporaries.', '用于替换等价临时值的已有结果。'],
    },
  },
  MirModule: {
    caption: ['Concrete module', '具体化后的模块'],
    fields: {
      native_targets: [
        'Native entries called without a script body, including interface targets.',
        '无需脚本函数体即可调用的 Native 入口，包括接口分派目标。',
      ],
      interface_instances: [
        'Concrete interface tables needed by this module, including inherited views.',
        '本模块需要的具体接口表，包括继承得到的接口视图。',
      ],
      external_types: [
        'External type schemas checked against their providers at link time.',
        '外部类型的结构定义，链接时与提供方核对。',
      ],
      dependencies: [
        'Module identities that must resolve in the linked program.',
        '链接时必须能在程序中找到的依赖模块标识。',
      ],
      structures: ['Concrete field layouts for the module’s structs.', '本模块结构体的具体字段布局。'],
      enumerations: [
        'Variant and payload layouts for the module’s enums.',
        '本模块枚举的变体及载荷布局。',
      ],
      identity: ['Identifies the module across the program graph.', '在整个程序中标识当前模块。'],
      source_name: [
        'Source name used to identify the module in diagnostics.',
        '诊断信息中用于标识模块的源文件名。',
      ],
      module_slots: [
        'Module-level storage slots referenced by MIR operations.',
        'MIR 操作引用的模块级存储槽位。',
      ],
      abi: [
        'Module contract checked when resolving cross-module uses.',
        '解析跨模块引用时核对的模块契约。',
      ],
      functions: [
        'Concrete bodies indexed by module-local instance ID.',
        '按模块内的实例 ID 索引具体函数体。',
      ],
    },
  },
  MirFunction: {
    caption: ['Concrete function', '具体函数实例'],
    fields: {
      semantic: [
        'Exact semantic types for the function’s slots, independent of ABI width.',
        '函数槽位的精确语义类型，与 ABI 宽度无关。',
      ],
      carriers: [
        'Marks slots with special storage such as shared cells.',
        '标识使用共享单元等特殊存储形式的槽位。',
      ],
      id: ['Index of this instance within its module.', '本实例在所属模块内的索引。'],
      instance: [
        'Concrete identity used to resolve this body across modules.',
        '跨模块解析此函数体时使用的具体实例标识。',
      ],
      name: ['Function name for display and diagnostics.', '展示和诊断时使用的函数名。'],
      params: [
        'Ordered parameter records for binding incoming values.',
        '按顺序记录参数，用于绑定传入值。',
      ],
      return_type: ['Value representation expected at a normal return.', '正常返回时要求的值表示。'],
      locals: ['Declared local slots that instructions can read and write.', '指令可读写的局部槽位。'],
      temps: [
        'Temporary values used by instructions and block parameters.',
        '指令和基本块参数使用的临时值。',
      ],
      blocks: ['Basic blocks indexed by BlockId.', '按 BlockId 索引的基本块。'],
      entry: ['First block executed on entry to this function.', '进入函数时首先执行的基本块。'],
      effects: ['Effects declared for this function’s execution.', '为函数执行声明的效果集合。'],
      debug: [
        'Source locations and local-variable metadata for debugging.',
        '调试所需的源码位置和局部变量信息。',
      ],
    },
  },
  VerifiedMirProgram: {
    caption: ['Linked MIR program', '已链接的 MIR 程序'],
    fields: {
      contents: ['The checked contents of the linked program.', '已完成链接检查的程序内容。'],
    },
  },
  MirChanges: {
    caption: ['Modules and bindings', '模块与绑定'],
    fields: {
      overflow: ['Arithmetic overflow policy shared by all modules.', '所有模块共用的算术溢出策略。'],
      root: ['Identity of the root module of the linked program.', '已链接程序的根模块标识。'],
      modules: ['Verified modules kept in program order.', '按程序顺序保存已验证的模块。'],
      bindings: [
        'Maps each concrete function identity to its module and instance.',
        '将具体函数标识映射到所属模块及实例。',
      ],
      interface_views: [
        'Looks up the interface view for an applied nominal type.',
        '按实例化后的名义类型查找接口视图。',
      ],
      exports: ['Declarations exposed by the linked program.', '已链接程序对外公开的声明。'],
      update_evidence: [
        'Evidence carried through optimization for update checks.',
        '经过优化后仍保留的热更新检查依据。',
      ],
    },
  },
  SlotSet: {
    caption: ['Logical slot set', '逻辑槽位集合'],
    fields: {
      slots: [
        'Stores a few slot IDs inline or uses a dense bitmap for larger sets.',
        '元素少时内联保存槽位 ID，否则使用稠密位图。',
      ],
      temps: [
        'Temporary slot count and starting offset of the local slots.',
        '临时槽位数，也是局部槽位在集合中的起始偏移。',
      ],
      locals: [
        'Number of local slots in the function, used to check local IDs.',
        '函数的局部槽位总数，用于检查局部槽位 ID。',
      ],
    },
  },
  PointAnalysis: {
    caption: ['Before an operation', '操作执行前的状态'],
    fields: {
      logical_offset: [
        'Canonical operation position for cancellation and error traces.',
        '取消和错误跟踪使用的规范逻辑位置。',
      ],
      live: ['Slots whose current values the program still needs.', '程序后续仍需读取当前值的槽位。'],
      roots: [
        'Live slots that can hold heap roots at this point.',
        '该程序点活跃槽位中可能持有堆根的子集。',
      ],
      debug_available: [
        'In-scope locals definitely initialized here. Physical Watch locations may differ.',
        '此处在作用域内且确定已初始化的局部变量，优化后未必有对应的 Watch 位置。',
      ],
      safepoint: ['Kind of safepoint associated with this operation.', '当前操作对应的安全点类别。'],
      tuple_field: [
        'Resolved field position for a checked tuple index, if any.',
        '元组索引通过检查后确定的字段位置。',
      ],
    },
  },
  BlockAnalysis: {
    caption: ['Facts for one block', '基本块分析结果'],
    fields: {
      reachable: ['Whether execution can reach this block from the entry.', '从入口能否到达此基本块。'],
      points: [
        'Facts before each instruction, followed by the terminator’s facts.',
        '逐条保存指令执行前的状态，最后一项对应终结指令。',
      ],
    },
  },
  FunctionAnalysis: {
    caption: ['Per-function facts', '函数分析结果'],
    fields: {
      blocks: [
        'Analysis results for the current function indexed by BlockId.',
        '按 BlockId 索引当前函数的基本块分析结果。',
      ],
    },
  },
  VerifiedMirModule: {
    caption: ['Verified module', '已验证的模块'],
    fields: {
      module: [
        'The exact module covered by these verification results.',
        '与这组验证结果对应的确切模块版本。',
      ],
      analyses: [
        'Per-instance results valid for this module revision.',
        '按函数实例保存的分析结果，仅适用于当前模块版本。',
      ],
    },
  },
  ValidatedMirModule: {
    caption: ['Interim verification', '验证中间结果'],
    fields: {
      module: [
        'Checked module held until the verifier completes its remaining checks.',
        '暂存已检查的模块，等待验证器完成剩余检查。',
      ],
      analyses: [
        'Function facts moved into VerifiedMirModule on success.',
        '验证完成后移入 VerifiedMirModule 的函数分析结果。',
      ],
    },
  },
  OptLevel: {
    caption: ['Optimization level', '优化级别'],
    fields: {
      None: [
        'Return the original verified module without rewriting it.',
        '保留原来的已验证模块，不重写函数体。',
      ],
      Debug: ['Run the common simplification and cleanup passes.', '运行公共的简化和清理步骤。'],
      Release: [
        'Also promote locals and optimize control flow, memory and loops.',
        '额外提升局部变量，并优化控制流、内存操作和循环。',
      ],
    },
  },
  PassOptions: {
    caption: ['Optimizer settings', '优化器设置'],
    fields: {
      level: ['Selects the function rewrite sequence.', '决定要运行的函数重写步骤。'],
    },
  },
  PassStatistics: {
    caption: ['Optimization counts', '优化统计'],
    fields: {
      constants_folded: ['Number of operations folded to constants.', '折叠为常量的操作数目。'],
      branches_simplified: [
        'Branches simplified after evaluating their conditions.',
        '求出条件后得以简化的分支数。',
      ],
      dead_operations_removed: [
        'Dead operations removed separately from forwarded moves.',
        '删除的无用操作数，不含已转发的复制指令。',
      ],
      copies_removed: ['Moves eliminated through value forwarding.', '通过值转发消除的复制指令数。'],
      constants_reused: ['Uses redirected to an available constant value.', '改用已有常量值的次数。'],
    },
  },
  PassResult: {
    caption: ['Optimizer output', '优化结果'],
    fields: {
      module: [
        'Verified module returned at the selected optimization level.',
        '按选定的优化级别返回的已验证模块。',
      ],
      statistics: [
        'Counts for the transformations tracked during this run.',
        '本轮优化中已记录的各项变换次数。',
      ],
    },
  },
}
