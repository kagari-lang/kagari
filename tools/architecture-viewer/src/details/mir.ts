import { branch, data, flow, repeat, step, type Catalog } from './diagram'
export const mirDetails: Catalog = {
  verify: {
    title: ['Verify a module', '验证模块'],
    exampleSource: { key: 'mir/passes/cleanup_tests', line: 174 },
    example: [
      'The divisions fixture supplies a verified module. The optimizer can use its typed block parameters immediately.',
      '除法测试输入已验证的模块，优化器可以直接使用已确定类型的块参数。',
    ],
    Flow: flow(
      [
        'MIR describes functions as blocks of instructions. Check that each use has a valid value of the right type and respects ownership before the optimizer relies on it.',
        'MIR 用一组指令块表示函数。优化器要改写这些指令，得先确认用到的值已经定义、类型正确，而且用法符合所有权规则。',
      ],
      step(
        'mir/verify',
        239,
        'layout::verify()',
        ['Check declarations', '检查声明'],
        [
          'Check named layouts, concrete interface instances and Native targets before inspecting functions.',
          '在检查函数前，先验证具名布局、具体接口实例和 Native 目标。',
        ],
        ['MirModule'],
      ),
      branch(
        step(
          'mir/verify',
          277,
          'function.id',
          ['Check function identity', '检查函数标识'],
          [
            'Check index order, placement, suspension roles, enclosing instances and module slots.',
            '核对索引顺序、实例归属、挂起角色、外层实例和模块槽位。',
          ],
          ['MirFunction', 'MirModule'],
        ),
        ['Bad slot', '槽位无效'],
        step(
          'mir/verify',
          307,
          'InvalidModuleSlot',
          ['Reject invalid slots', '拒绝无效槽位'],
          [
            'An invalid static slot stops verification before the function analysis vector is populated.',
            '静态槽位无效时立即返回，不再填充函数分析表。',
          ],
          ['MirModule'],
        ),
        false,
      ),
      repeat(
        step(
          'mir/verify',
          311,
          'verify_function()',
          ['Analyze functions', '逐函数分析'],
          [
            'Check each body and retain its analysis in function order. A failure carries the source context.',
            '检查各个函数体，按函数顺序保存分析。失败时保留对应源码上下文。',
          ],
          ['FunctionAnalysis', 'MirFunction'],
        ),
        ['Each', '逐函数'],
      ),
      step(
        'mir/verify',
        322,
        'bridges::valid()',
        ['Check bridges', '检查接口桥接'],
        [
          'Only valid bridge metadata permits construction of ValidatedMirModule.',
          '桥接信息通过后才能构造 ValidatedMirModule。',
        ],
        ['ValidatedMirModule'],
      ),
      step(
        'mir/verify',
        213,
        'validate_local()',
        ['Check ownership and seal', '检查所有权并封装'],
        [
          'Validate local ownership, map errors, then seal the module and analyses together.',
          '核对局部所有权并转换错误，成功后将模块和分析结果一起封装。',
        ],
        ['VerifiedMirModule'],
      ),
    ),
    Data: data(
      [
        'Validation and sealing pair the same module with its analyses. The intermediate record has not yet passed local ownership checks.',
        '模块和分析结果成对传递。中间记录尚未通过局部所有权检查。',
      ],
      [['MirModule', 'FunctionAnalysis'], ['ValidatedMirModule'], ['VerifiedMirModule']],
      [
        ['ValidatedMirModule', 'MirModule', 'module'],
        ['ValidatedMirModule', 'FunctionAnalysis', 'analyses'],
        ['ValidatedMirModule', 'VerifiedMirModule', 'seal'],
      ],
    ),
  },
  opt: {
    title: ['Choose a pass level', '选择优化级别'],
    exampleSource: { key: 'mir/passes/cleanup_tests', line: 176 },
    example: [
      'The fixture uses default Release passes under checked overflow. Its statistics report one removed dead operation.',
      '测试在受检算术下使用默认 Release 级别，最终统计删除了一个无用操作。',
    ],
    Flow: flow(
      [
        'An optimization level selects which edits to try. None keeps the input intact. Debug and Release both change the code, so the edited functions need fresh checks.',
        '优化级别决定要尝试哪些改写。None 保留输入。Debug 和 Release 都会改动代码，改完后需要重新检查。',
      ],
      step(
        'mir/passes',
        92,
        'Work',
        ['Prepare pass state', '建立本轮状态'],
        [
          'Retain the arithmetic policy, optimization level and cancellation token. Start with empty statistics.',
          '保存算术策略、优化级别和取消令牌，统计从零开始。',
        ],
        ['PassOptions', 'PassStatistics'],
      ),
      branch(
        step(
          'mir/passes',
          101,
          'options.level',
          ['Optimization disabled?', '是否关闭优化？'],
          ['Test the level before consuming the verified module.', '取出可编辑模块前先检查优化级别。'],
          ['OptLevel'],
        ),
        'None',
        step(
          'mir/passes',
          102,
          'PassResult',
          ['Reuse verified input', '复用原验证结果'],
          [
            'With no rewrites, the existing module and analyses still match.',
            '没有任何重写，模块和已有分析仍然匹配。',
          ],
          ['PassResult', 'VerifiedMirModule'],
        ),
        false,
        'Debug/Release',
      ),
      branch(
        step(
          'mir/passes',
          108,
          'into_unverified()',
          ['Open editable MIR', '取出可编辑模块'],
          [
            'Discard the old analyses. Debug uses default layout information.',
            '丢弃旧分析。Debug 使用默认布局信息。',
          ],
          ['MirModule'],
        ),
        'Release',
        step(
          'mir/passes',
          110,
          'Layouts::new()',
          ['Prepare layout facts', '准备布局信息'],
          [
            'Release builds layouts for later memory and loop optimizations.',
            'Release 为后续内存和循环优化构建布局信息。',
          ],
          ['MirModule'],
        ),
        true,
      ),
      step(
        'mir/passes',
        115,
        'optimize_function()',
        ['Rewrite each function', '逐个重写函数'],
        [
          'Run passes in function order and accumulate their statistics.',
          '按函数顺序执行各轮优化并累计统计。',
        ],
        ['MirFunction', 'PassStatistics'],
        'passes',
      ),
      step(
        'mir/passes',
        119,
        'verify()',
        ['Verify final MIR', '验证最终 MIR'],
        [
          'After all passes, verify the whole edited module and return it with the accumulated counters.',
          '完成所有优化后，重新验证修改后的整个模块，连同统计一起返回。',
        ],
        ['PassResult', 'VerifiedMirModule'],
        'recheck',
      ),
    ),
    Data: data(
      [
        'PassOptions selects the level. PassResult always pairs a verified module with pass statistics.',
        'PassOptions 指定级别。PassResult 总是同时交付已验证模块和优化统计。',
      ],
      [['PassOptions', 'OptLevel'], ['PassResult'], ['VerifiedMirModule', 'PassStatistics']],
      [
        ['PassOptions', 'OptLevel', 'level'],
        ['PassOptions', 'PassResult', ['configures', '决定路径']],
        ['PassResult', 'VerifiedMirModule', 'module'],
        ['PassResult', 'PassStatistics', 'statistics'],
      ],
    ),
  },
  passes: {
    title: ['Rewrite one function', '重写函数'],
    exampleSource: { key: 'mir/passes/cleanup_tests', line: 181 },
    example: [
      'Two identical divisions become one division and a move. Cleanup can remove the move but must preserve the first division’s original span.',
      '两次相同除法先变成一次除法和一次移动。清理可以删除移动，但必须保留第一次除法的源码位置。',
    ],
    Flow: flow(
      [
        'A pass is one round of edits with a specific job, such as reusing a calculation. Several passes run in order because one edit can make other work redundant.',
        '一轮优化只解决一类问题。例如复用第一次除法的商后，原本不同的两个参数可能变得相同，下一轮就能省掉多余的传参。',
      ],
      branch(
        step(
          'mir/passes',
          149,
          'constants::simplify()',
          ['Simplify and rotate', '简化常量与旋转循环'],
          [
            'Simplify constants first, then rotate eligible loops before local promotion.',
            '先简化常量，再旋转符合条件的循环，为局部变量提升做准备。',
          ],
          ['MirFunction', 'BasicBlock'],
        ),
        'Release',
        step(
          'mir/passes',
          154,
          'promotion::apply()',
          ['Promote locals', '提升局部变量'],
          [
            'Release can turn eligible mutable locals into SSA values before propagating copies.',
            'Release 可先把合适的局部变量提升为 SSA 值，再传播复制。',
          ],
          ['MirFunction'],
        ),
        true,
      ),
      branch(
        step(
          'mir/passes',
          156,
          'copies::simplify()',
          ['Propagate copies', '传播复制'],
          [
            'Both levels simplify copies. Release then simplifies the CFG and forwards memory values.',
            '两种级别都简化复制。Release 随后还会简化控制流图，转发内存中的值。',
          ],
          ['BasicBlock', 'MirFunction'],
        ),
        'Release',
        step(
          'mir/passes',
          162,
          'cse::apply()',
          ['Reuse expressions', '复用公共表达式'],
          [
            'After CFG and memory passes, eliminate common expressions, then move eligible loop invariants.',
            '控制流和内存优化之后消除公共子表达式，再外提合适的循环不变量。',
          ],
          ['Available', 'BasicBlock'],
          'cse',
        ),
        true,
      ),
      step(
        'mir/passes',
        167,
        'dead::find()',
        ['Plan cleanup', '制定清理计划'],
        [
          'Trace necessary definitions and find redundant moves, dead instructions and removable parameters.',
          '追踪必要定义，找出冗余移动、无用指令和可删除的参数。',
        ],
        ['RemovalPlan', 'Marker'],
        'dead',
      ),
      branch(
        step(
          'mir/passes',
          169,
          'removals.len()',
          ['Update counters', '更新统计'],
          [
            'Count forwarded moves separately. An empty plan leaves all buffers intact.',
            '单独统计转发的移动。计划为空时保留所有缓冲区。',
          ],
          ['PassStatistics', 'RemovalPlan'],
        ),
        ['Nonempty', '非空'],
        step(
          'mir/passes',
          171,
          'compaction::apply()',
          ['Apply deletions', '执行压缩'],
          [
            'Apply grouped instruction and block edits and rewrite remaining operands.',
            '按组编辑指令和基本块，再重写保留下来的操作数。',
          ],
          ['RemovalPlan', 'BasicBlock'],
          'compact',
        ),
        true,
      ),
      step(
        'mir/passes',
        173,
        'Ok(())',
        ['Return to the driver', '返回模块优化器'],
        [
          'The caller proceeds to the next function. Final verification waits until all functions finish.',
          '调用方继续处理下一个函数。所有函数结束后才验证最终模块。',
        ],
        ['MirFunction'],
      ),
    ),
    Data: data(
      [
        'The passes edit one function in place. A temporary removal plan separates discovery from mutation.',
        '各轮优化原地编辑同一个函数。临时删除计划将发现冗余与实际修改分开。',
      ],
      [['MirFunction'], ['BasicBlock', 'Available'], ['RemovalPlan'], ['PassStatistics']],
      [
        ['MirFunction', 'BasicBlock', 'blocks'],
        ['Available', 'BasicBlock', ['rewrites', '重写']],
        ['BasicBlock', 'RemovalPlan', ['mark', '标记']],
        ['RemovalPlan', 'PassStatistics', ['count', '计数']],
      ],
    ),
  },
  cse: {
    title: ['Reuse common expressions', '复用公共表达式'],
    parent: 'passes',
    exampleSource: { key: 'mir/passes/cleanup_tests', line: 180 },
    example: [
      'Both divisions use 1 and n. The second becomes a move from q, making the two incoming values in the first column identical.',
      '两次除法的操作数都是 1 和 n。第二次改为移动 q，第一列入边值因而相同。',
    ],
    Flow: flow(
      [
        'Common subexpression elimination reuses an earlier result. Every path to the second calculation must have computed the first with the same inputs.',
        '公共子表达式消除就是把重复计算换成已有结果。只有走到第二次计算的每条路径都已用相同输入算过一次，复用才安全。',
      ],
      step(
        'mir/passes/cse',
        39,
        'BlockDominance',
        ['Compute dominance', '计算支配关系'],
        [
          'Start at the entry. Traverse the dominance tree with explicit Enter and Exit events.',
          '从入口开始，用显式的进入和退出事件遍历支配树。',
        ],
        ['MirFunction', 'Available'],
      ),
      step(
        'mir/passes/cse',
        46,
        'inserted.len()',
        ['Mark the scope', '标记当前作用域'],
        [
          'Save the insertion depth before visiting this block so sibling paths do not share unavailable results.',
          '访问块前保存插入深度，避免兄弟路径错误共享不可用的结果。',
        ],
        ['Available'],
      ),
      branch(
        step(
          'mir/passes/cse',
          98,
          'Key::of()',
          ['Find a reusable key', '查找可复用的表达式'],
          [
            'Rewrite aliased inputs first. Skip ineligible expressions. A first occurrence becomes the leader.',
            '先改写已知别名，跳过不适用的表达式。首次出现的表达式成为代表。',
          ],
          ['Available', 'BasicBlock'],
        ),
        ['Reuse', '可复用'],
        step(
          'mir/passes/cse',
          110,
          'Instruction::Move',
          ['Replace with a move', '改写为移动'],
          [
            'On an eligible hit, use the earlier value and record the alias. A literal transferred directly to a join has a special exclusion.',
            '命中时使用先前的值并登记别名。直接传给汇合点的特定字面量是例外。',
          ],
          ['Available', 'BasicBlock'],
        ),
        true,
      ),
      step(
        'mir/passes/cse',
        126,
        'edge_arguments',
        ['Rewrite outgoing uses', '改写出边实参'],
        [
          'Use the aliases in the terminator and every outgoing argument vector.',
          '把别名应用于终结指令和各条出边的实参。',
        ],
        ['BasicBlock'],
      ),
      step(
        'mir/passes/cse',
        62,
        'leaders.remove()',
        ['Unwind on exit', '退出时回退'],
        [
          'After processing dominated children, remove leaders added in this scope. SSA aliases remain attached to definitions.',
          '处理完受支配的子块后，撤销本作用域新增的代表值。SSA 别名仍与定义关联。',
        ],
        ['Available'],
      ),
    ),
    Data: data(
      [
        'Available tracks scoped leaders and SSA aliases. The aliases also apply to values passed along outgoing edges.',
        'Available 管理当前作用域的代表值与 SSA 别名。别名也用于重写出边实参。',
      ],
      [['MirFunction'], ['BasicBlock'], ['Available']],
      [
        ['MirFunction', 'BasicBlock', 'blocks'],
        ['Available', 'BasicBlock', 'rewrite_inputs'],
      ],
    ),
  },
  dead: {
    title: ['Mark live definitions', '标记必要定义'],
    parent: 'passes',
    exampleSource: { key: 'mir/passes/cleanup_tests', line: 185 },
    example: [
      'After forwarding, the first join column is q on both paths. The second receives 1 or q, so one parameter remains.',
      '转发后第一列都是 q，第二列分别收到 1 和 q，所以仍保留一个参数。',
    ],
    Flow: flow(
      [
        'An unused result alone does not make an instruction removable. Keep operations that can affect the program, including traps, and trace back everything they need.',
        '没有人读取结果的指令，也可能因除零而报错。先保留这类会影响程序行为的操作，再往回找出它们依赖的计算，才能判断哪些代码确实无用。',
      ],
      step(
        'mir/passes/dead',
        110,
        'Marker::new()',
        ['Index definitions', '索引定义和入边'],
        [
          'Build reachability, definitions, incoming edges and worklists for one function.',
          '为单个函数建立可达信息、定义位置、入边和待处理列表。',
        ],
        ['Marker', 'MirFunction'],
      ),
      repeat(
        step(
          'mir/passes/dead',
          214,
          'propagate()',
          ['Trace required work', '传播必要性'],
          [
            'Process queued blocks and values. Keep terminator inputs, required successors and observable effects.',
            '处理待定块和值，保留终结指令的输入、必要后继及可观察效果。',
          ],
          ['Marker'],
        ),
        ['Pending', '待处理'],
      ),
      branch(
        step(
          'mir/passes/dead',
          319,
          'visit_join()',
          ['Compare one column', '逐列比较入边'],
          [
            'For eligible Release joins compare incoming values by parameter position, resolving aliases on retry.',
            '对符合条件的 Release 汇合点，按参数位置比较各条入边，重试时解析别名。',
          ],
          ['BasicBlock', 'Marker'],
        ),
        ['Agrees', '值相同'],
        step(
          'mir/passes/dead',
          352,
          'forward()',
          ['Forward the value', '转发唯一值'],
          [
            'When all relevant arguments agree on a source, replace uses of the parameter with that source.',
            '相关入边都指向同一来源时，用该来源替换参数的使用处。',
          ],
          ['Marker'],
        ),
        true,
      ),
      step(
        'mir/passes/dead',
        375,
        'collect_removals()',
        ['Collect deletions', '收集删除项'],
        [
          'Record instruction positions, block edits and aliases without mutating the borrowed function.',
          '记录指令位置、块编辑和别名，此时不修改借用的函数。',
        ],
        ['RemovalPlan'],
      ),
      step(
        'mir/passes/dead',
        114,
        'Ok(removals)',
        ['Return the plan', '交付清理计划'],
        [
          'The driver updates statistics and applies nonempty plans. Parameter-only edits still count as work.',
          '调用方更新统计并执行非空计划。仅删除参数也需要执行计划。',
        ],
        ['RemovalPlan', 'PassStatistics'],
        'compact',
      ),
    ),
    Data: data(
      [
        'Marker borrows a function while collecting edits by original block and instruction position.',
        'Marker 借用函数，按原始块和指令位置收集编辑。',
      ],
      [['Marker'], ['MirFunction', 'RemovalPlan'], ['BasicBlock']],
      [
        ['Marker', 'MirFunction', 'function'],
        ['Marker', 'RemovalPlan', ['collect', '收集']],
        ['MirFunction', 'BasicBlock', 'blocks'],
        ['RemovalPlan', 'BasicBlock', ['edits', '编辑']],
      ],
    ),
  },
  compact: {
    title: ['Compact edited blocks', '压缩基本块'],
    parent: 'passes',
    exampleSource: { key: 'mir/passes/cleanup_tests', line: 193 },
    example: [
      'The retained division keeps span 2..3 even after the redundant operation and join parameter disappear.',
      '删除冗余操作和汇合参数后，保留的除法仍对应源码范围 2..3。',
    ],
    Flow: flow(
      [
        'Compaction closes gaps left by removed instructions and parameters. Update the corresponding uses together so each branch still supplies the right values.',
        '压缩就是把删除指令和参数后留下的空位去掉。删掉一个块参数时，跳到这里的分支也得删掉对应的实参，剩下的值才能一一对上。',
      ],
      step(
        'mir/passes/compaction',
        21,
        'apply_instructions()',
        ['Read grouped edits', '读取分组编辑'],
        [
          'Consume positions grouped by function and block in descending instruction order.',
          '按函数和块读取分组，每组中的指令位置降序排列。',
        ],
        ['RemovalPlan'],
      ),
      step(
        'mir/passes/compaction',
        89,
        'compact_block()',
        ['Move retained operations', '移动保留的操作'],
        [
          'Move retained instructions with their source spans and lexical scopes, then shorten the buffers.',
          '同步移动保留的指令、源码范围和词法作用域，再截短缓冲区。',
        ],
        ['BasicBlock'],
      ),
      step(
        'mir/passes/compaction',
        23,
        'compact_cfg()',
        ['Repair control flow', '修复控制流'],
        [
          'Apply block edits, pruning parameters and corresponding edge arguments while remapping block IDs.',
          '按计划删除块参数和对应的入边实参，重映射基本块编号。',
        ],
        ['BasicBlock', 'MirFunction'],
      ),
      step(
        'mir/passes/compaction',
        27,
        'copies::rewrite()',
        ['Rewrite surviving uses', '重写剩余使用处'],
        [
          'Resolve aliases only for surviving operands. Block IDs can change while SSA IDs remain stable.',
          '只对保留的操作数解析别名。块编号可能改变，SSA 编号保持稳定。',
        ],
        ['RemovalPlan', 'MirFunction'],
      ),
    ),
    Data: data(
      [
        'Instruction buffers, spans and lexical scopes remain aligned. Surviving edges use the final block indices.',
        '指令、源码范围及词法作用域保持对齐，保留下来的边使用最终块编号。',
      ],
      [['RemovalPlan'], ['MirFunction'], ['BasicBlock']],
      [
        ['RemovalPlan', 'MirFunction', ['apply', '应用']],
        ['MirFunction', 'BasicBlock', 'blocks'],
      ],
    ),
  },
  recheck: {
    title: ['Rebuild point facts', '重建程序点信息'],
    exampleSource: { key: 'mir/passes/cleanup_tests', line: 193 },
    example: [
      'After the join loses one parameter, the final addition uses the surviving quotient and parameter. Old positions cannot describe that instruction list.',
      '汇合点少一个参数后，最终加法使用保留的商和参数。原来的指令位置已无法描述新列表。',
    ],
    Flow: flow(
      [
        'A program point is a particular position in the instruction stream. Edits can move those positions. Recompute which values exist and which ones will still be read at each point.',
        '程序点就是指令序列里的具体位置。修改指令会改变这些位置，因此要重新计算每个位置上哪些值已可用、哪些值以后还要读。',
      ],
      step(
        'mir/verify/analysis',
        72,
        'flow::initialize()',
        ['Solve initialization', '求解初始化状态'],
        [
          'Find reachable blocks and initialized entries for the final function.',
          '在最终函数上确定可达块和块入口初始化状态。',
        ],
        ['MirFunction', 'BlockAnalysis'],
      ),
      step(
        'mir/verify/analysis',
        73,
        'build_points()',
        ['Create point records', '建立程序点记录'],
        [
          'Record instruction and terminator positions and track which initialized locals are visible in each scope.',
          '记录每条指令和终结指令的位置，跟踪各作用域可见且已初始化的局部变量。',
        ],
        ['PointAnalysis', 'BasicBlock'],
      ),
      step(
        'mir/verify/analysis',
        77,
        'entries.clear()',
        ['Reuse matrix storage', '复用矩阵存储'],
        [
          'Finish forward initialization and clear entries before reusing the allocation for liveness.',
          '结束前向初始化计算并清空入口信息，将同一块空间交给活跃性分析。',
        ],
        ['FunctionAnalysis'],
      ),
      step(
        'mir/verify/analysis',
        78,
        'live_entries()',
        ['Solve backward demand', '反向求解需求'],
        [
          'Compute the values needed at block entry from successor demands and local transfers.',
          '根据后继需求和块内指令的影响求解块入口需要的值。',
        ],
        ['BlockAnalysis'],
      ),
      step(
        'mir/verify/analysis',
        79,
        'record_liveness()',
        ['Record live slots and roots', '记录活跃槽与根'],
        [
          'For reachable blocks walk backward from the terminator, saving live slots and the heap subset at each point.',
          '对可达块从终结指令向前遍历，在各点保存活跃槽及其中的堆根。',
        ],
        ['PointAnalysis', 'SlotSet'],
      ),
    ),
    Data: data(
      [
        'Per-function results are indexed by block, then by instruction and terminator. Roots are a subset of live slots.',
        '每个函数的结果先按块索引，再按指令和终结指令索引。根集合是活跃槽位的子集。',
      ],
      [['FunctionAnalysis'], ['BlockAnalysis'], ['PointAnalysis'], ['SlotSet']],
      [
        ['FunctionAnalysis', 'BlockAnalysis', 'blocks'],
        ['BlockAnalysis', 'PointAnalysis', 'points'],
        ['PointAnalysis', 'SlotSet', 'live / roots'],
      ],
    ),
  },
}
