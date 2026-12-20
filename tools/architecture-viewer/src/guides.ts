import { terms } from './terms'
import type { Label } from './language'
import type { Chapter, Id, SymbolName } from './model'

type Mechanism = {
  title: Label
  description: Label
  Data?: string
  Ownership?: string
}
type Guide = {
  name: Label
  handover: [Id, Label]
  exampleTitle: Label
  purpose: Label
  rule: Label
  choice: Label
  review: Label
  boundary: [SymbolName, SymbolName]
  trace: [Label, string][]
  result: Label
  explanation: Label
  mechanisms: Record<string, Mechanism>
}

// A link identifies a useful place to inspect this mechanism in a diagram.
// Omit it if the diagram does not show this part of the implementation.
export const guides: Record<Id, Guide> = {
  mir: {
    handover: [
      'bytecode',
      [
        'After linking the verified MIR modules, the compiler emits a Compact program for independent verification.',
        '已验证的 MIR 模块完成链接后，编译器生成 Compact 程序，交给验证器独立检查。',
      ],
    ],
    name: ['MIR optimization', 'MIR 优化'],
    exampleTitle: ['Reuse a quotient across two branches', '两条分支复用同一个商'],
    purpose: [
      'MIR is how the compiler represents a function as instructions after type checking. The optimizer cuts redundant work before producing bytecode while preserving results, side effects and where execution can fail.',
      '函数通过类型检查后，编译器把它写成一种便于改动的中间形式，叫作 MIR。生成字节码前，优化器要省掉重复计算，同时保留结果、副作用的顺序和出错位置。',
    ],
    rule: [
      'If n is zero, the first division must still trap at its original source span.',
      '当 n 为零，程序仍须在第一次除法的原始源码位置触发陷阱。',
    ],
    choice: [
      'After editing the module, the optimizer verifies the final control flow and rebuilds the facts attached to it.',
      '优化器完成整轮改写后，按最终控制流重新验证模块并生成分析结果。',
    ],
    review: [
      'Which analyses would remain valid for untouched functions? Check dependencies before sharing them.',
      '哪些未修改函数的分析结果可以复用？需要先核对它们依赖的模块信息。',
    ],
    boundary: ['MirModule', 'PassResult'],
    trace: [
      [['Original', '原始计算'], 'q = 1 / n   q′ = 1 / n'],
      [['Incoming', '分支传参'], '(q, 1)    (q′, q′)'],
      [['After reuse', '复用结果'], '(q, 1)    (q, q)'],
      [['Remaining arguments', '剩余传参'], '1    |    q'],
    ],
    result: ['2 divisions → 1', '2 次除法 → 1 次'],
    explanation: [
      'The function computes 1 / n twice before branching. Release reuses q for both results. Both branches now pass q first, so the shared block uses q directly and keeps just the second parameter.',
      '函数在分支前算了两次 1 / n。Release 用第一次的商 q 替换 q′，两条分支传入的第一个值就都成了 q。汇合处直接使用 q，只需保留第二个参数。',
    ],
    mechanisms: {
      MirModule: {
        title: ['Read the MIR module', '读取 MIR 模块'],
        description: [
          'The compiler groups each function’s instructions into basic blocks. A branch names its destination block and supplies values for its parameters. This is the input to verification.',
          '编译器把函数中顺序执行的指令组织成基本块。分支指明要跳到哪个块，以及传给它的参数值。这些指令和分支关系一起交给验证器。',
        ],
        Data: 'MirModule',
        Ownership: 'MirModule',
      },
      verify: {
        title: ['Verify the input', '验证输入模块'],
        description: [
          'Check that each instruction uses available values of the right types and that each branch supplies the expected arguments. The optimizer takes the verified module and its analysis as input.',
          '验证器检查指令使用的值是否已经定义、类型是否匹配，以及分支传入的值能否和目标块的参数一一对应。通过后，模块和分析结果一起交给优化器。',
        ],
        Data: 'VerifiedMirModule',
        Ownership: 'VerifiedMirModule',
      },
      opt: {
        title: ['Set optimization level', '选择优化级别'],
        description: [
          'None returns the verified module directly at step 06. Debug and Release select different sets of transformations, then open the module for editing.',
          'None 直接进入第 06 步，返回已验证的原模块。Debug 和 Release 各自选择一组优化，取出可编辑的模块，继续改写函数。',
        ],
        Data: 'VerifiedMirModule',
        Ownership: 'VerifiedMirModule',
      },
      passes: {
        title: ['Rewrite each function', '逐个重写函数'],
        description: [
          'The optimizer applies the selected transformations to each function. It can reuse earlier results and remove redundant instructions and block parameters, updating the branches that supply them.',
          '优化器依次处理每个函数，复用已有的计算结果，删除多余的指令和块参数。删掉块参数时，跳到这个块的分支也要同步删掉对应的传入值。',
        ],
        Data: 'MirFunction',
        Ownership: 'MirModule',
      },
      recheck: {
        title: ['Recheck the module', '重新验证模块'],
        description: [
          'Edits can move instructions and change what a branch passes. Verify the finished module again and recompute which values later instructions still need at each position.',
          '改写会改变指令位置和分支传入的值。所有函数处理完后，验证器重新检查整个模块，按新的指令顺序和分支关系标出各处仍需保留的值。',
        ],
        Data: 'PointAnalysis',
        Ownership: 'FunctionAnalysis',
      },
      PassResult: {
        title: ['Return the result', '交付优化结果'],
        description: [
          'The optimizer returns the verified module and statistics in PassResult. The linker uses the module to connect calls across modules. The statistics report what changed.',
          '优化器把已验证的模块和本次改动的统计信息放进 PassResult。链接器使用其中的模块连接跨模块调用，调用方可以从统计信息查看优化效果。',
        ],
        Data: 'VerifiedMirModule',
        Ownership: 'VerifiedMirProgram',
      },
    },
  },
  bytecode: {
    handover: [
      'runtime',
      [
        'The VM reads park masks when a task suspends. See how it also keeps the selected body across updates.',
        'VM 挂起任务时读取挂起掩码。接下来看看它如何同时保留已选定的函数体。',
      ],
    ],
    name: terms.verifier.label,
    exampleTitle: ['References saved at two Await sites', '两次 Await 各自保存的引用'],
    purpose: [
      'Compact is the bytecode the virtual machine (VM) runs. Before execution, the verifier checks that jumps and reads are safe. It also tells the VM which objects to keep when a task pauses at Await.',
      'Compact 是虚拟机（VM）执行的字节码。验证器在运行前检查跳转和读取是否合法，还要告诉虚拟机，任务在 Await 暂停时必须保留哪些对象。',
    ],
    rule: [
      'Every path must supply the values read after resumption. Debug visibility alone must not change program liveness.',
      '每条可达路径都要提供恢复后读取的值。仅供调试查看的引用要与程序必需的引用区分开。',
    ],
    choice: [
      'The verifier reuses the same workspace to compute ref_mask for execution and watch_mask for the extra references needed by the debugger.',
      '验证器先用 ref_mask 记录程序需要的引用，再复用临时空间，用 watch_mask 记录调试器额外需要的引用。',
    ],
    review: [
      'Repeated windows and Switch targets consume the expansion budget. Could shared ranges avoid those copies?',
      '重复展开的参数窗口和 Switch 目标会消耗展开预算。共享区间能否避免这些复制？',
    ],
    boundary: ['CompactFunction', 'VerifiedBody'],
    trace: [
      [['First Await', '第一次挂起'], 'ref_mask = 0001'],
      [['Second Await', '第二次挂起'], 'ref_mask = 0000'],
      [['Both sites', '两处观察'], 'watch_mask = 0100'],
    ],
    result: ['Slot 0 → none', '引用槽 0 → 无'],
    explanation: [
      'Read each mask from the right, starting at slot 0. A 1 means keep that reference. Only the first pause needs slot 0 for the next Await. Both pauses keep slot 2 so the debugger can display it.',
      '掩码从最右边的槽 0 开始读。哪一位是 1，就保留对应槽里的引用。只有第一次暂停后还要读槽 0 来执行下一条 Await。两次都要留着槽 2，供调试器显示。',
    ],
    mechanisms: {
      CompactFunction: {
        title: ['Read the function', '读取函数'],
        description: [
          'A slot is a numbered location that holds a value. The verifier reads the function’s parameters, slot types and encoded instructions to learn where each kind of value can go.',
          '槽位是按编号存放值的位置。验证器先读取函数参数、各槽位的类型和编码后的指令，确定哪些位置能存放哪种值。',
        ],
        Data: 'CompactFunction',
      },
      scan: {
        title: ['Check instructions', '检查指令结构'],
        description: [
          'Decode each instruction and check that its operands refer to valid slots and its jumps land on instruction boundaries. Record its reads, writes and possible next instructions.',
          '逐条解码，检查指令用到的槽位是否合法、跳转是否落在指令开头。为每条指令记下它读写的槽位和接下来可能执行的指令。',
        ],
        Data: 'Step',
        Ownership: 'Step',
      },
      forward: {
        title: terms.forward.label,
        description: [
          'Follow the recorded paths from the function entry. A read is safe only if every path supplies a value. Before a call, check that all arguments are ready and have the expected types.',
          '从函数入口出发，沿记录的路径追踪哪些槽位已有值。每次读槽位之前，确认所有能走到这里的路径都已提供值。遇到调用，还要确认实参齐全、类型正确。',
        ],
        Data: 'Cfg',
        Ownership: 'Cfg',
      },
      live: {
        title: ['Find live references', '推导挂起点活跃性'],
        description: [
          'Await can pause a task while it waits for a result. Work backward from later reads to mark references the program may still use before overwriting them. Those references must survive the pause.',
          'Await 等待异步结果时，任务可能暂停。验证器从恢复后的读取往回找，标出被覆盖前仍可能用到的引用。这些引用仍然活跃，暂停期间必须保留。',
        ],
        Data: 'Analysis',
        Ownership: 'Analysis',
      },
      watch: {
        title: ['Separate Watch needs', '区分 Watch 需求'],
        description: [
          'Watch lets a debugger display local variables. Mark extra references needed only for display separately, so losing access to a debug value need not prevent execution.',
          'Watch 让你在调试器中查看局部变量。验证器把仅为显示变量而额外保留的引用单独标记。即使这些值无法显示，程序依然可以继续执行。',
        ],
        Data: 'ParkLiveness',
        Ownership: 'ParkLiveness',
      },
      VerifiedBody: {
        title: ['Package the results', '封装验证结果'],
        description: [
          'Package the reachable paths and the two reference masks for each Await. Each bit identifies a slot, so the VM can look up what to save without analyzing the function again.',
          '把可执行的路径和每个 Await 对应的两组引用标记一起交付。每组标记用一串二进制位表示，称为掩码。虚拟机按位查表，就能确定要保存哪些槽里的引用。',
        ],
        Data: 'VerifiedBody',
        Ownership: 'VerifiedCompactProgram',
      },
    },
  },
  runtime: {
    handover: [
      'bytecode',
      [
        'A parked task uses the masks derived by Compact verification. Trace where its roots came from.',
        '挂起任务使用 Compact 验证阶段推导的掩码。可以回到验证器查看根集合的来源。',
      ],
    ],
    name: terms.reload.label,
    exampleTitle: ['A v1 task calls the v4 helper', 'v1 的任务调用 v4 的辅助函数'],
    purpose: [
      'Hot reload lets a running program switch to new code. A call already in progress can finish on the old version, while its next ordinary call can use the new one.',
      '热更新让程序在运行中切换代码版本。已经开始的函数可以沿用旧代码执行完，接下来发起的普通调用则可以用上新版本。',
    ],
    rule: [
      'An admitted frame continues its selected body. An ordinary call inside it selects the implementation from the adopted image.',
      '已经进入的栈帧继续执行原先选定的函数体。它发起的普通调用从执行实例已采用的镜像中选择实现。',
    ],
    choice: [
      'The parked VM frame retains an exact code unit. The actor holds the active dispatch root separately.',
      'VM 的挂起栈帧保留选定的代码单元，执行实例另外持有当前的分派根。',
    ],
    review: [
      'How much code stays live after publication? Measure retained VM and Native units separately from the current dispatch table.',
      '更新后仍有多少旧代码存活？分别测量 VM 和 Native 保留的代码单元，区分它们与当前分派表持有的内容。',
    ],
    boundary: ['StagedProgram', 'ProgramImage'],
    trace: [
      [['Await result', '等待结果'], '5'],
      [['Helper · v4', '辅助函数 · v4'], '5 + 30 = 35'],
      [['Resume · v1', '恢复代码 · v1'], '35 + 100 = 135'],
    ],
    result: '5 + 30 + 100 = 135',
    explanation: [
      'The task pauses in v1. While it waits, the instance switches to v4. On waking, the task calls the v4 helper and then finishes the addition in its original v1 code.',
      '任务在 v1 暂停，等待期间执行实例切换到 v4。任务醒来后调用 v4 的辅助函数，拿到 35，再回到 v1 的代码加上 100。',
    ],
    mechanisms: {
      park: {
        title: ['Suspend the frame', '挂起栈帧'],
        description: [
          'A stack frame records an unfinished call. When Await pauses a task, the VM saves the frames, their selected code and the values needed to resume.',
          '栈帧记录一次尚未结束的函数调用。任务在 Await 处暂停时，虚拟机保存调用栈中的各个栈帧，记下恢复位置、代码版本和之后还要用的值。',
        ],
        Ownership: 'ParkedFrame',
      },
      prepare: {
        title: ['Prepare a successor', '准备新版本'],
        description: [
          'Build a patch against the selected version. The runtime checks the patch against the installed definitions before linking the changed code.',
          '以选定的版本为基准构建增量补丁。运行时先对照已安装的定义验证补丁，再链接本次修改的代码。',
        ],
        Data: 'StagedProgram',
      },
      publish: {
        title: ['Publish the image', '发布程序镜像'],
        description: [
          'A program image is a linked version of the program. If the base version is still current, the runtime publishes the image so running instances can adopt it.',
          '链接完成的一份程序版本叫作程序镜像。提交时，运行时确认更新所基于的版本仍是当前版本，再发布新镜像，供各执行实例选用。',
        ],
        Data: 'Publication',
      },
      adopt: {
        title: ['Adopt the image', '采用新镜像'],
        description: [
          'An instance can switch directly to the latest published image. It adds any missing static cells in an uninitialized state and uses the new function table for ordinary calls.',
          '执行实例可以跳过中间版本，直接采用最新镜像。它补齐缺少的静态变量存储位置，留待首次使用时初始化，再用新函数表处理普通调用。',
        ],
        Data: 'Adoption',
        Ownership: 'ProgramImage',
      },
      resume: {
        title: ['Restore the frames', '恢复挂起的栈帧'],
        description: [
          'When the awaited result arrives, the VM restores the saved frames and values. Each frame continues at its saved position in the code version selected before suspension.',
          '等待的结果就绪后，虚拟机把保存的栈帧和局部值放回执行栈。每个栈帧都从原先暂停的位置继续，使用挂起前已经选定的那版代码。',
        ],
        Ownership: 'saved',
      },
      call: {
        title: ['Resolve a new call', '解析普通调用'],
        description: [
          'A resumed function can make a new ordinary call. The VM finds the callee in the instance’s current function table. When it returns, the caller continues in its original version.',
          '恢复的函数发起普通调用时，虚拟机从执行实例当前的函数表中查找被调用函数。调用结束后，控制权回到原来的栈帧，继续执行原版本的代码。',
        ],
        Data: 'Dispatch',
        Ownership: 'Dispatch',
      },
    },
  },
}

export function mechanisms(c: Chapter) {
  const guide = guides[c.id]
  return c.steps.map(([key]) => ({
    ...guide.mechanisms[key],
    key,
    Flow: key,
  }))
}

// Additional entry points when opening a data or ownership URL directly.
export const topics: Record<Id, Record<string, string>> = {
  mir: { BlockAnalysis: 'recheck', SlotSet: 'recheck' },
  bytecode: { VerifiedFlow: 'VerifiedBody', Block: 'VerifiedBody' },
  runtime: {
    LineageReloadState: 'prepare',
    ParkedChain: 'park',
    Unit: 'resume',
    CodeLease: 'call',
    BodyTable: 'call',
  },
}
