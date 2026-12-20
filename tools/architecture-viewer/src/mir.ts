import { terms } from './terms'
import { action, at, graph, typeNode, type Chapter } from './model'

const input = typeNode(
  'MirModule',
  [
    'A module holds its concrete functions, type declarations and dependency identities. Link preparation checks the module graph before optimizing.',
    '模块保存具体函数、类型声明和依赖标识。链接准备阶段先检查模块依赖图，再执行优化。',
  ],
  'FileCode2',
  'blue',
  'MirFunction',
)
const verify = action(
  'verify',
  ['Verify module', '验证模块'],
  'verify_mir()',
  'ShieldCheck',
  'purple',
  'mir/verify',
  208,
  [
    'Verify the module and local ownership, then seal the result with its per-function analyses. The optimizer consumes this verified input.',
    '检查模块和局部所有权，再把模块与各函数的分析结果封装起来，交给优化器。',
  ],
  'VerifiedMirModule',
  'ValidatedMirModule',
  'FunctionAnalysis',
)
const optimize = action(
  'opt',
  ['Optimize module', '优化模块'],
  'optimize()',
  'Workflow',
  'purple',
  'mir/passes',
  73,
  [
    'With OptLevel::None the original module is returned. Otherwise consume the old seal, drop the old analyses and edit the functions in order.',
    'OptLevel::None 直接返回原模块。其他级别会取出可编辑的 MIR，丢弃旧分析结果，再依次修改各函数。',
  ],
  'PassOptions',
  'OptLevel',
  'PassStatistics',
  'MirModule',
)
const passes = action(
  'passes',
  ['Rewrite functions', '重写函数'],
  'optimize_function()',
  'Zap',
  'orange',
  'mir/passes',
  127,
  [
    'Simplify constants, rotate loops and propagate copies. Release also promotes locals and runs CFG cleanup, memory forwarding, CSE and LICM. Mark dead work and compact if needed.',
    '简化常量、旋转循环并传播复制。Release 还会提升局部变量、简化控制流图、执行内存值转发、消除公共子表达式并外提循环不变量。最后标记无用操作，按需压缩。',
  ],
  'MirFunction',
  'PassStatistics',
)
const recheck = action(
  'recheck',
  ['Rebuild facts', '重新分析'],
  'verify()',
  'ListChecks',
  'teal',
  'mir/passes',
  119,
  [
    'Verify the edited module again after all function passes. The verifier rebuilds initialization, liveness and point facts from the final control flow.',
    '所有函数优化完成后，再次验证修改后的模块。验证器依据最终控制流重新计算初始化状态、活跃性和各程序点的分析结果。',
  ],
  'FunctionAnalysis',
  'BlockAnalysis',
  'PointAnalysis',
)
const result = typeNode(
  'PassResult',
  [
    'The standalone optimizer returns a verified module and its statistics. The program linker takes the module and continues with cross-module checks.',
    '独立优化器返回已验证的模块和统计信息。程序链接器取出模块，继续做跨模块检查。',
  ],
  'PackageCheck',
  'teal',
  'VerifiedMirModule',
  'PassStatistics',
)
const moduleFacts = typeNode(
  'VerifiedMirModule',
  [
    'Pairs the module with analyses for the same revision. Consuming the seal gives back editable MIR.',
    '将模块与同一版本的分析结果绑定在一起。取出可编辑的 MIR 后，原验证结果随之失效。',
  ],
  'ShieldCheck',
  'teal',
  'MirModule',
  'FunctionAnalysis',
)
const functions = typeNode(
  'FunctionAnalysis',
  [
    'Analysis for one function, indexed by block ID. Forward initialization and backward liveness reuse matrix storage.',
    '单个函数的分析结果，以基本块 ID 为索引。前向初始化分析与反向活跃性分析复用同一块矩阵内存。',
  ],
  'Workflow',
  'purple',
)
const blocks = typeNode(
  'BlockAnalysis',
  [
    'The block records reachability and point facts for its instructions followed by its terminator.',
    '记录基本块是否可达，并按执行顺序保存每条指令和终结指令的分析结果。',
  ],
  'Boxes',
)
const point = typeNode(
  'PointAnalysis',
  [
    'State immediately before an operation. Its live slots, heap-root subset and debugger availability answer different questions.',
    '记录操作执行前的状态，分别描述活跃槽位、其中属于堆根的槽位，以及调试器可以查看的值。',
  ],
  'Variable',
  'purple',
  'SlotSet',
)
const slots = typeNode(
  'SlotSet',
  [
    'The live and root sets belong to a point. The debug_available set can be shared across points with an Arc.',
    '每个程序点持有活跃集合和根集合。多个程序点可以通过 Arc 共享 debug_available 集合。',
  ],
  'Layers3',
  'orange',
)

export const mir: Chapter = {
  id: 'mir',
  title: 'MIR',
  color: 'blue',
  icon: 'Layers3',
  about: [
    'Follow a module through verification, function rewrites and reconstruction of the final analysis.',
    '跟随一个模块，了解验证、函数重写和最终分析结果的重建过程。',
  ],
  views: {
    Flow: graph(
      [
        'Standalone module optimization. Selecting None preserves the input seal.',
        '独立优化单个模块。选择 None 时保留输入模块已有的验证结果。',
      ],
      [
        at(input, 0, 0),
        at(verify, 0, 1),
        at(optimize, 0, 2),
        at(passes, -168, 3),
        at(recheck, 168, 3),
        at(result, 0, 4),
      ],
      [
        ['MirModule', 'verify'],
        ['verify', 'opt', ['Verified input', '已验证输入']],
        ['opt', 'passes', 'Debug / Release'],
        ['passes', 'recheck'],
        ['recheck', 'PassResult'],
        ['opt', 'PassResult', 'None', 'bypass'],
      ],
    ),
    Data: graph(
      [
        'A selected module and its point facts. The two branches describe the same revision.',
        '模块及其各程序点的分析结果。两条分支描述同一版本。',
      ],
      [
        at(moduleFacts, 0, 0),
        at(input, -160, 1),
        at(functions, 160, 1),
        at(
          typeNode(
            'MirFunction',
            [
              'A concrete function with typed parameters, locals, temporaries, basic blocks and debug information.',
              '具体函数包含已确定类型的参数、局部变量、临时值、基本块、入口和调试信息。',
            ],
            'Code2',
          ),
          -160,
          2,
        ),
        at(blocks, 160, 2),
        at(point, 160, 3),
        at(slots, -160, 3),
      ],
      [
        ['VerifiedMirModule', 'MirModule', 'module'],
        ['VerifiedMirModule', 'FunctionAnalysis', 'analyses'],
        ['MirModule', 'MirFunction', 'functions'],
        ['FunctionAnalysis', 'BlockAnalysis', 'blocks'],
        ['BlockAnalysis', 'PointAnalysis', 'points'],
        ['PointAnalysis', 'SlotSet'],
      ],
    ),
    Ownership: graph(
      [
        'The verified program keeps each final module. The pass result is a temporary owner before linking.',
        '已验证的程序持有各个模块的最终版本。链接前，优化结果暂时持有模块。',
      ],
      [
        at(
          typeNode(
            'VerifiedMirProgram',
            [
              'The linker retains the verified modules with their bindings, exports and update evidence.',
              '链接器保留已验证的模块，以及绑定、导出和更新依据。',
            ],
            'PackageCheck',
            'teal',
          ),
          0,
          0,
        ),
        at(moduleFacts, 0, 1),
        at(input, -163, 2),
        at(functions, 163, 2),
        at(blocks, 163, 3),
        at(point, -163, 3),
        at(slots, -163, 4),
      ],
      [
        ['VerifiedMirProgram', 'VerifiedMirModule', ['Via MirChanges', '通过 MirChanges 持有']],
        ['VerifiedMirModule', 'MirModule', terms.owns.label],
        ['VerifiedMirModule', 'FunctionAnalysis', terms.owns.label],
        ['FunctionAnalysis', 'BlockAnalysis', terms.owns.label],
        ['BlockAnalysis', 'PointAnalysis'],
        ['PointAnalysis', 'SlotSet', ['Owns / Arc', '持有或共享']],
      ],
    ),
  },
  scenario: ['Optimize a function', '优化一个函数'],
  test: { key: 'mir/passes/cleanup_tests', line: 171 },
  steps: [
    [
      'MirModule',
      [
        'Two divisions of 1 by the same n reach a join along different branch arms.',
        '两次除法都计算 1 / n，结果沿不同的分支到达同一汇合点。',
      ],
    ],
    [
      'verify',
      [
        'The fixture passes a verified module to the standalone optimizer with checked arithmetic.',
        '测试将已验证的模块交给独立优化器，并启用算术溢出检查。',
      ],
    ],
    [
      'opt',
      [
        'The default pass level is Release. The old proof no longer applies once the body changes.',
        '默认优化级别是 Release。函数体一旦改变，原来的验证结果就不能继续使用。',
      ],
    ],
    [
      'passes',
      [
        'Common subexpression elimination makes one join column agree. Cleanup keeps the other parameter and the first potentially trapping division.',
        '消除公共子表达式后，汇合点的一个参数在两条入边上取值相同。清理阶段保留另一个参数，以及第一次可能触发陷阱的除法。',
      ],
    ],
    [
      'recheck',
      [
        'The final verifier sees the new incoming arguments and the shortened join.',
        '最终验证器根据新的入边实参和精简后的汇合点重新检查函数。',
      ],
    ],
    [
      'PassResult',
      [
        'The test expects one removed dead operation, one remaining join parameter and the original span for the first division.',
        '测试断言删除了一个无用操作，汇合点还剩一个参数，第一次除法保留原来的源码位置。',
      ],
    ],
  ],
}
