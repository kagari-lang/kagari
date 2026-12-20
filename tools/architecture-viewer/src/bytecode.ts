import { terms } from './terms'
import { action, at, graph, typeNode, type Chapter } from './model'

const input = typeNode(
  'CompactFunction',
  [
    'One function in the Compact program. Its signature, two slot banks, words and local tables describe the input to body verification.',
    'Compact 程序中的一个函数。它的签名、引用和标量两组槽位、指令字及局部表是函数体验证的输入。',
  ],
  'FileCode2',
)
const verified = typeNode(
  'VerifiedBody',
  [
    'The verifier collects tail calls and receiver facts, seals reachable blocks and returns the decoded body. Assembly moves its fields into per-program tables.',
    '验证器收集尾调用和接收者信息，封装可达基本块并返回解码后的函数体。组装程序时，这些字段会移入程序级的表中。',
  ],
  'ShieldCheck',
  'teal',
  'VerifiedFlow',
  'ParkLiveness',
)
const step = typeNode(
  'Step',
  [
    'One instruction at a word PC with its effects, possible control transfers and an index into the Watch masks.',
    '记录一条指令的字地址、读写效果、可能的控制转移，以及对应的 Watch 掩码索引。',
  ],
  'ListChecks',
  'purple',
  'Effect',
  'Control',
)
const cfg = typeNode(
  'Cfg',
  [
    'A short-lived block index. Conversion from Flow drops the working snapshots but keeps reachability and the staged entry window.',
    '临时的基本块索引。Flow 转为 Cfg 时释放中间快照，保留可达性和入口参数窗口的暂存状态。',
  ],
  'GitFork',
  'purple',
  'EntryWindow',
)
const parks = typeNode(
  'ParkLiveness',
  [
    'One record per Await ties a word PC to a decoded ordinal. Program roots and additional Watch roots occupy distinct masks.',
    '每个 Await 对应一条记录，把指令字地址映射到解码后的指令序号。程序必需的根和 Watch 额外需要的根分别用两份掩码表示。',
  ],
  'Layers3',
  'orange',
)
const sealed = typeNode(
  'VerifiedFlow',
  [
    'Reachable blocks in decoded order, with local block targets. Repeated Switch destinations keep their arm order.',
    '按解码顺序保存可达基本块，跳转目标使用局部块索引。Switch 的多个分支即使指向同一目标，也保留原始顺序。',
  ],
  'Workflow',
  'teal',
  'Block',
  'EntryWindow',
)
const structure = action(
  'scan',
  ['Structure checks', '结构检查'],
  'verify_function()',
  'ScanLine',
  'purple',
  'bytecode/verify/structure',
  44,
  [
    'Validate banks and instruction boundaries, admit diagnostic intervals and derive a Step for each instruction. Await sites receive an initial park record.',
    '检查槽位分组和指令边界，接收有效的调试区间，并为每条指令生成 Step。为每个 Await 创建初始挂起记录。',
  ],
  'Step',
  'CompactFunction',
  'Watches',
  'Budget',
)
const forward = action(
  'forward',
  terms.forward.label,
  'flow::verify()',
  'GitFork',
  'purple',
  'bytecode/verify/flow',
  279,
  [
    'Check that every path supplies the values an instruction reads and the arguments a call expects. Recheck a block when a new path changes what is available.',
    '顺着执行方向检查每条路径，确保读取前槽里有值，调用前实参齐全且类型正确。如果新路径改变了可用的值，就重新检查受影响的指令块。',
  ],
  'Flow',
  'Cfg',
  'Step',
  'State',
  'Snapshot',
  'Budget',
)
const live = action(
  'live',
  terms.park.label,
  'Analysis::solve()',
  'Layers3',
  'teal',
  'bytecode/verify/liveness',
  85,
  [
    'For a body with Await, solve backward program demand first. Each site records which references the continuation needs after resumption.',
    '如果函数体包含 Await，先反向计算程序需要的值。每个挂起点记录恢复执行后还要用到哪些引用。',
  ],
  'ParkLiveness',
  'Analysis',
  'Demand',
  'Cfg',
)
const watch = action(
  'watch',
  ['Watch checks', 'Watch 检查'],
  'verify_reachability()',
  'Eye',
  'orange',
  'bytecode/verify/origins',
  291,
  [
    'Watch displays local variables in the debugger. Track extra references needed for this display separately. An invalid watch can be removed without making a valid function fail.',
    'Watch 用于在调试器里查看局部变量。单独记录为显示变量而多保留的引用，观察信息无效时就能移除它，合法的函数仍可执行。',
  ],
  'Watches',
  'Demand',
  'ParkLiveness',
  'Budget',
)

export const bytecode: Chapter = {
  id: 'bytecode',
  title: terms.verifier.label,
  icon: 'ShieldCheck',
  color: 'purple',
  about: [
    'Check a Compact function, solve its control flow and derive the records required for suspension.',
    '检查 Compact 函数，分析控制流，推导挂起时需要保存的记录。',
  ],
  views: {
    Flow: graph(
      [
        'After forward analysis, run program liveness for Await sites, then validate any active watches. Skip both if neither applies. The last step seals the reachable flow.',
        '前向分析结束后，先计算 Await 挂起点的活跃性，再验证有效的 Watch 区间。两项都不需要时直接跳过，最后封装可达控制流。',
      ],
      [
        at(input, 0, 0),
        at(structure, 0, 1),
        at(forward, 0, 2),
        at(live, -170, 3),
        at(watch, 170, 3),
        at(verified, 0, 4),
      ],
      [
        ['CompactFunction', 'scan'],
        ['scan', 'forward', ['Steps', '指令效果']],
        ['forward', 'forward', ['Revisit', '重新处理'], 'loop'],
        ['forward', 'live', ['Await sites', '有 Await']],
        ['forward', 'watch', ['Watch data', '有 Watch'], 'dash'],
        ['live', 'watch', '', 'dash'],
        ['forward', 'VerifiedBody', ['Skip', '跳过'], 'bypass'],
        ['live', 'VerifiedBody'],
        ['watch', 'VerifiedBody', '', 'dash'],
      ],
    ),
    Data: graph(
      [
        'Temporary records feed the solvers. The final two products live in VerifiedBody.',
        '临时记录供分析阶段使用。VerifiedBody 保存两项最终结果。',
      ],
      [
        at(input, 0, 0),
        at(step, 0, 1),
        at(cfg, -160, 2),
        at(
          typeNode(
            'Analysis',
            [
              'Reuses backward scratch for separate program and debug solves. It borrows the Steps and the temporary CFG.',
              '程序需求和调试需求分别计算，复用反向分析的临时空间。分析器借用 Step 序列和临时控制流图。',
            ],
            'Network',
            'purple',
            'Demand',
          ),
          160,
          2,
        ),
        at(sealed, -160, 3),
        at(parks, 160, 3),
        at(verified, 0, 4),
      ],
      [
        ['CompactFunction', 'Step', ['Check', '检查']],
        ['Step', 'Cfg', ['Propagate', '传播']],
        ['Step', 'Analysis', ['Read', '读取']],
        ['Cfg', 'Analysis'],
        ['Cfg', 'VerifiedFlow', ['Seal', '封装']],
        ['Analysis', 'ParkLiveness', ['Fill masks', '写入掩码']],
        ['VerifiedFlow', 'VerifiedBody'],
        ['ParkLiveness', 'VerifiedBody'],
      ],
    ),
    Ownership: graph(
      [
        'The verified program owns the final records. Analysis borrows the temporary inputs and ends before sealing.',
        '已验证的程序持有最终记录。Analysis 借用临时输入，在封装控制流前结束。',
      ],
      [
        at(
          typeNode(
            'VerifiedCompactProgram',
            [
              'Assembly moves each verified body into per-function tables. It clears optional Watch masks if diagnostics are incomplete.',
              '组装时将每个已验证的函数体移入按函数索引的表中。调试信息不完整时，清空可选的 Watch 掩码。',
            ],
            'PackageCheck',
            'teal',
          ),
          0,
          0,
        ),
        at(sealed, -166, 1),
        at(parks, 166, 1),
        at(
          typeNode(
            'Block',
            [
              'A reachable range of operations with an entry window and offset into the ordered targets.',
              '一个可达的指令区间，包含入口窗口状态和有序目标表中的偏移量。',
            ],
            'Box',
            'blue',
            'EntryWindow',
          ),
          -166,
          2,
        ),
        at(
          typeNode(
            'Analysis',
            [
              'The backward solver writes masks into supplied park records. It owns scratch blocks and borrows Step and Cfg.',
              '反向分析器将掩码写入传入的挂起记录。它持有临时块数据，借用 Step 和 Cfg。',
            ],
            'Workflow',
            'purple',
            'Demand',
          ),
          166,
          2,
        ),
        at(step, 0, 3.15),
        at(cfg, 270, 3.15),
      ],
      [
        ['VerifiedCompactProgram', 'VerifiedFlow', 'flow'],
        ['VerifiedCompactProgram', 'ParkLiveness', 'park_liveness'],
        ['VerifiedFlow', 'Block', terms.owns.label],
        ['Analysis', 'ParkLiveness', ['Writes', '写入'], 'dash'],
        ['Analysis', 'Step', terms.borrows.label, 'dash'],
        ['Analysis', 'Cfg', terms.borrows.label, 'dash'],
      ],
    ),
  },
  scenario: ['Verify an await', '验证 Await'],
  test: { key: 'bytecode/verify/tests/async_cases', line: 599 },
  steps: [
    [
      'CompactFunction',
      [
        'The fixture has a conditional branch, two Await instructions and a shared return.',
        '测试包含一次条件分支、两条 Await 指令和一个共用的返回点。',
      ],
    ],
    [
      'scan',
      [
        'The second Await reads reference 0 and writes the result to reference 1. The return has three Watch entries.',
        '第二条 Await 读取引用槽 0，把结果写入引用槽 1。返回点配置了三个 Watch 观察项。',
      ],
    ],
    [
      'forward',
      [
        'ReturnUnit reads no result. The debugger wants to display result in slot 1. The shortcut leaves its argument there, while the second Await writes a new value. Either path supplies a value.',
        'ReturnUnit 不读取返回值，但调试器想显示槽 1 里的 result。跳过两次 Await 时，槽 1 保留传入的参数。走另一条路，第二次 Await 写入新值。两条路都有值可看。',
      ],
    ],
    [
      'live',
      [
        'Only the first suspension needs reference 0 later. The second program mask is empty.',
        '只有第一个挂起点在恢复后还需要引用槽 0。第二个挂起点的程序掩码为空。',
      ],
    ],
    [
      'watch',
      [
        'Reference 2 survives for Watch. Await overwrites reference 1, and the scalar flag needs no GC root.',
        '为 Watch 保留引用槽 2。Await 会覆盖引用槽 1，标量标志位无需作为 GC 根保留。',
      ],
    ],
    [
      'VerifiedBody',
      [
        'The test checks PC, decoded ordinal, operand roles and both program masks against the sealed result.',
        '测试对照最终结果，检查指令字地址、解码序号、操作数用途和两处挂起点的程序掩码。',
      ],
    ],
  ],
}
