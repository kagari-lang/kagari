import { branch, data, flow, repeat, step, type Catalog } from './diagram'
export const bytecodeDetails: Catalog = {
  scan: {
    title: ['Check each instruction', '检查指令结构'],
    exampleSource: { key: 'bytecode/verify/tests/async_cases', line: 618 },
    example: [
      'The second Await reads reference 0 and overwrites reference 1. The verifier records its word PC and its decoded ordinal 2.',
      '第二条 Await 读引用槽 0，覆盖引用槽 1。验证器同时记录指令字地址和解码序号 2。',
    ],
    Flow: flow(
      [
        'Before following branches, find legal jump targets and record what each instruction reads and writes. These records let later checks work without decoding the function again.',
        '跳转只能落在指令开头。先标出合法的跳转位置，把每条指令读什么、写什么记下来，后面检查各条路径时就不必重新解码。',
      ],
      step(
        'bytecode/verify/structure',
        55,
        'verify_banks()',
        ['Validate slot banks', '检查槽位分组'],
        [
          'Derive capture counts and validate parameter placement in reference and scalar banks.',
          '根据闭包入口得到捕获数，检查形参在引用组和标量组中的位置。',
        ],
        ['CompactFunction'],
      ),
      branch(
        step(
          'bytecode/verify/structure',
          58,
          'match decoded',
          ['Reuse decoded input?', '已有解码结果？'],
          [
            'Reuse the supplied decoded stream when available. Both paths share the subsequent boundary scan.',
            '已有解码流就复用。两条路径都继续检查入口及指令边界。',
          ],
          ['CompactFunction'],
        ),
        ['Absent', '没有'],
        step(
          'bytecode/verify/structure',
          60,
          'decode_body()',
          ['Decode the words', '解码指令字'],
          [
            'Decode the function on demand with cancellation support.',
            '按需解码该函数，并响应取消请求。',
          ],
          ['CompactFunction'],
        ),
        true,
      ),
      step(
        'bytecode/verify/structure',
        62,
        'scan()',
        ['Index valid positions', '建立位置索引'],
        [
          'Record instruction starts and validate entry restrictions. Resolve interface signatures and admit diagnostic intervals.',
          '记录指令起点，检查入口约束，解析接口签名并接收有效调试区间。',
        ],
        ['CompactFunction', 'Watches'],
      ),
      branch(
        step(
          'bytecode/verify/structure',
          105,
          'instruction()',
          ['Derive effects', '推导读写与转移'],
          [
            'Check operands and derive a Step. Expand to see how calls represent their argument windows.',
            '检查操作数，生成 Step。可继续查看调用类指令如何表示参数窗口。',
          ],
          ['Step', 'Effect', 'Budget'],
          'window',
        ),
        'Await',
        step(
          'bytecode/verify/structure',
          117,
          'await_site()',
          ['Create a park record', '创建挂起记录'],
          [
            'Charge for the record and program mask. Initialize its PC and ordinal. Watch storage comes later.',
            '计入记录和程序掩码的空间，写入 PC 与解码序号，Watch 存储稍后分配。',
          ],
          ['ParkLiveness', 'Budget'],
        ),
        true,
      ),
      repeat(
        step(
          'bytecode/verify/structure',
          134,
          'watches.advance()',
          ['Attach the Watch index', '附加观察索引'],
          [
            'After checking fallthrough, attach the current interval index and append the step. Continue in decoded order.',
            '检查顺序落点后附加当前区间索引，按解码顺序追加指令效果。',
          ],
          ['Step', 'Watches'],
        ),
        ['Next', '下一条'],
      ),
    ),
    Data: data(
      [
        'Each Step holds effects, control transfer and a Watch index. Await sites additionally receive a separate park record.',
        'Step 保存读写效果、控制转移及 Watch 索引。每个 Await 另有一条挂起记录。',
      ],
      [['CompactFunction'], ['Step', 'ParkLiveness'], ['Effect', 'Control']],
      [
        ['CompactFunction', 'Step', ['check', '检查']],
        ['CompactFunction', 'ParkLiveness', 'Await'],
        ['Step', 'Effect', 'effect'],
        ['Step', 'Control', 'control'],
      ],
    ),
  },
  window: {
    title: ['Represent argument windows', '表示参数窗口'],
    parent: 'scan',
    exampleSource: { key: 'bytecode/verify/structure', line: 351 },
    example: [
      'Illustration from the two code branches. Repeating one carrier takes one Run. Mixing reference and scalar carriers creates an Ordered list.',
      '按代码分支举例：重复同一载体只需一个 Run。混合引用与标量会创建 Ordered 列表。',
    ],
    Flow: flow(
      [
        'The outgoing window holds arguments for the next call. Record where each argument belongs and its expected type so a missing or misplaced argument can be detected.',
        '传出参数窗口是为下一次调用暂存实参的一组槽位。记下每个参数该放在哪里、是什么类型，才能查出调用前有没有漏传或放错。',
      ],
      step(
        'bytecode/verify/structure',
        340,
        'carriers.clone()',
        ['Classify carriers', '区分载体'],
        [
          'Compare each type and cell flag with the first carrier. Count reference and scalar entries separately.',
          '逐项比较类型和单元标记，分别统计引用和标量的数量。',
        ],
        ['CompactFunction'],
      ),
      step(
        'bytecode/verify/structure',
        348,
        'layout.window()',
        ['Validate both ranges', '检查两组范围'],
        [
          'Check each base and count against the declared outgoing window.',
          '根据声明的传出窗口检查两组起点和数量。',
        ],
        ['CompactFunction'],
      ),
      branch(
        step(
          'bytecode/verify/structure',
          351,
          'homogeneous',
          ['All carriers identical?', '载体完全相同？'],
          [
            'A single repeated carrier needs only a starting offset, length and type ID.',
            '重复同一载体时只需要起点、长度和类型编号。',
          ],
          ['Effect'],
        ),
        ['Yes', '是'],
        step(
          'bytecode/verify/structure',
          353,
          'Inputs::Run',
          ['Encode a run', '用区间表示'],
          [
            'Return the compact run inside WindowInputs, avoiding an ordered vector.',
            '将紧凑区间放入 WindowInputs，无需创建逐项列表。',
          ],
          ['Effect'],
        ),
        false,
        ['No', '否'],
      ),
      step(
        'bytecode/verify/structure',
        359,
        'budget.expanded()',
        ['Account for expansion', '计入展开预算'],
        [
          'Charge for one pair of u32 values per argument before allocating. Exceeding the budget stops this check.',
          '分配前按每个实参两个 u32 计入预算，超出时终止检查。',
        ],
        ['Budget'],
      ),
      step(
        'bytecode/verify/structure',
        366,
        'Inputs::Ordered',
        ['Keep argument order', '保留实参顺序'],
        [
          'Advance offsets independently in each bank and retain pairs in the original order.',
          '两组槽位各自推进偏移，按实参原顺序记录位置和类型编号。',
        ],
        ['Effect', 'Budget'],
      ),
    ),
    Data: data(
      [
        'The effect describes the window to consume. The forward state contains the assignments it must match.',
        '指令效果描述待消费的窗口，前向状态保存需要与它匹配的暂存赋值。',
      ],
      [['CompactFunction', 'Budget'], ['Effect'], ['State']],
      [
        ['CompactFunction', 'Effect', ['parameters', '参数']],
        ['Budget', 'Effect', 'expanded_bytes'],
        ['Effect', 'State', 'apply'],
      ],
    ),
  },
  forward: {
    title: ['Solve forward flow', '求解前向数据流'],
    exampleSource: { key: 'bytecode/verify/tests', line: 294 },
    example: [
      'One branch writes 7 to slot 1. The other skips the write. ReturnScalar reads slot 1 and fails verification. With ReturnUnit only Watch needs that slot, so the verifier drops the watch and accepts the function.',
      '一条分支把 7 写进槽 1，另一条跳过写入。ReturnScalar 要读槽 1，验证失败。改用 ReturnUnit 后，只有调试器想查看槽 1。验证器移除这条观察记录，函数通过。',
    ],
    Flow: flow(
      [
        'Follow execution from the entry and track which slots have values. Every path must supply a value before a read. If a new path skips a write, check the affected block again.',
        '从函数入口顺着执行方向，记录哪些槽位已经有值。读取时必须每条路径都能提供这个值。新发现的路径如果绕过了赋值，就得回头检查受影响的指令。',
      ],
      step(
        'bytecode/verify/flow',
        298,
        'Control::successors()',
        ['Find block leaders', '查找基本块入口'],
        [
          'Mark the first step, control-transfer destinations and the instruction following each nontrivial transfer.',
          '标记首条指令、控制转移目标和非顺序转移之后的指令。',
        ],
        ['Step', 'Control'],
      ),
      step(
        'bytecode/verify/flow',
        316,
        'Snapshot::capture()',
        ['Seed the entry', '初始化入口状态'],
        [
          'Mark parameters initialized. Capture the first snapshot under the state storage limit and seed the queue.',
          '将形参标记为已初始化，在状态存储限制内捕获初始快照并建立队列。',
        ],
        ['Flow', 'Snapshot', 'State'],
      ),
      branch(
        step(
          'bytecode/verify/flow',
          319,
          'pending.pop_front()',
          ['Take a pending block', '取出待分析块'],
          [
            'Remove its queued flag. Repeated visits consume work based on the block and its entry state.',
            '出队后清除排队标记。再次访问时按块和入口状态计量工作。',
          ],
          ['Flow', 'Entry', 'Budget'],
        ),
        ['Empty', '队列空'],
        step(
          'bytecode/verify/flow',
          351,
          'into_cfg()',
          ['Release snapshots', '释放中间快照'],
          [
            'Keep ranges, reachability and staged reference information. The solver no longer needs entry snapshots.',
            '保留区间、可达性和暂存引用信息，入口快照不再需要。',
          ],
          ['Cfg', 'EntryWindow'],
        ),
        false,
        ['Has block', '有待处理块'],
      ),
      branch(
        step(
          'bytecode/verify/flow',
          344,
          'State::apply()',
          ['Apply instruction effects', '应用指令效果'],
          [
            'Restore the entry and check Watch availability before each effect. Check reads, consume or stage arguments, then initialize writes.',
            '恢复入口，先检查各指令的观察值是否可用，再检查读取、处理参数窗口、标记写入。',
          ],
          ['State', 'Effect', 'Step'],
        ),
        ['Bad read', '非法读'],
        step(
          'bytecode/verify/flow',
          236,
          'Rule::Flow',
          ['Reject uninitialized read', '拒绝未初始化读取'],
          [
            'A required read from an uninitialized slot fails verification at the instruction PC.',
            '读到未初始化的必需值时验证失败，错误关联到该条指令的 PC。',
          ],
          ['State'],
        ),
        false,
      ),
      repeat(
        step(
          'bytecode/verify/flow',
          348,
          'Flow::propagate()',
          ['Merge successor inputs', '合并后继入口'],
          [
            'Propagate outgoing state to each destination. Return to the queue until no block is pending.',
            '将输出状态传播到每个目标，然后回到队列，直至没有待处理块。',
          ],
          ['Flow', 'Snapshot'],
          'join',
        ),
        ['Queue', '继续出队'],
        2,
      ),
    ),
    Data: data(
      [
        'Flow owns queued entries and snapshots. The working State is restored for each visit. Cfg keeps only the final block index and window facts.',
        'Flow 持有入口记录和快照。每次访问恢复工作状态，Cfg 仅保留最终块索引和窗口信息。',
      ],
      [['Flow'], ['Entry', 'Cfg'], ['Snapshot', 'EntryWindow'], ['State']],
      [
        ['Flow', 'Entry', 'entries'],
        ['Flow', 'Cfg', 'into_cfg'],
        ['Entry', 'Snapshot', 'state'],
        ['Cfg', 'EntryWindow', 'blocks'],
        ['Snapshot', 'State', 'restore'],
      ],
    ),
  },
  join: {
    title: ['Merge entry facts', '合并入口状态'],
    parent: 'forward',
    exampleSource: { key: 'bytecode/verify/flow', line: 193 },
    example: [
      'Illustration of the bitwise intersection. Incoming 011 and 110 leave only 010 definitely initialized.',
      '按位交集示例。两条入边分别为 011 和 110，只有 010 对应的槽位能够确定已初始化。',
    ],
    Flow: flow(
      [
        'At a join, several paths reach the same instruction. A slot counts as initialized only if every path supplied it. Otherwise reading it here could use a value that was never written.',
        '汇合点是几条路径走到同一条指令的地方。只有每条路径都给某个槽赋过值，才能认定它已初始化，否则在这里读取就可能出错。',
      ],
      branch(
        step(
          'bytecode/verify/flow',
          420,
          'entry.state',
          ['First arrival?', '是否首次到达？'],
          [
            'The first predecessor installs a new snapshot. Later predecessors merge into the stored one.',
            '首个前驱建立快照，后续前驱并入已有状态。',
          ],
          ['Entry', 'State', 'Snapshot'],
        ),
        ['First', '首次'],
        step(
          'bytecode/verify/flow',
          425,
          'Snapshot::capture()',
          ['Capture and schedule', '捕获并安排处理'],
          [
            'A new snapshot counts as changed and schedules the previously unseen block.',
            '新快照视为状态已改变，安排尚未访问的块等待处理。',
          ],
          ['Snapshot', 'Entry'],
        ),
        false,
        ['Existing', '已有快照'],
      ),
      step(
        'bytecode/verify/flow',
        191,
        'staged_refs.max()',
        ['Take the maximum', '合并暂存范围'],
        [
          'Retain the largest staged reference extent, including the distinction between clean and dirty windows.',
          '保留最大的暂存引用范围，同时区分干净和已使用的窗口。',
        ],
        ['Snapshot', 'State'],
      ),
      step(
        'bytecode/verify/flow',
        193,
        'stored & incoming',
        ['Intersect initialized bits', '求初始化交集'],
        ['A set bit means its slot has a value. If any path lacks that bit, a read after the join cannot rely on the slot.', '每一位表示一个槽是否已赋值。只要一条路径上该位是 0，汇合后就不能直接读这个槽。'],
        ['Snapshot'],
      ),
      step(
        'bytecode/verify/flow',
        199,
        'definite.retain()',
        ['Keep matching types', '保留一致类型'],
        [
          'Keep a definite window slot only when the new input supplies the same type at that position.',
          '仅当新输入在对应位置提供相同类型时，保留这一确定的窗口项。',
        ],
        ['Snapshot', 'State'],
      ),
      branch(
        step(
          'bytecode/verify/flow',
          428,
          'changed && !entry.queued',
          ['Schedule if needed', '按需重新入队'],
          [
            'A changed entry needs another visit. An existing pending visit already covers the latest state.',
            '入口变化才需要再访问。已有排队任务会读取最新状态，无需重复入队。',
          ],
          ['Flow', 'Entry'],
        ),
        ['Changed', '变化且未排队'],
        step(
          'bytecode/verify/flow',
          430,
          'pending.push_back()',
          ['Append the block', '追加到队尾'],
          ['Set the queued flag and append the target once.', '设置排队标记，目标只追加一次。'],
          ['Entry', 'Flow'],
        ),
        false,
      ),
    ),
    Data: data(
      [
        'Each Entry holds at most one Snapshot. The incoming State updates it in place before Flow decides whether to enqueue.',
        '每个 Entry 至多持有一份 Snapshot。用到达的 State 原地更新后，Flow 再判断是否入队。',
      ],
      [['Flow'], ['Entry'], ['Snapshot', 'State']],
      [
        ['Flow', 'Entry', 'entries'],
        ['Entry', 'Snapshot', 'state'],
        ['State', 'Snapshot', 'join'],
      ],
    ),
  },
  live: {
    title: ['Solve park liveness', '求解挂起点活跃性'],
    exampleSource: { key: 'bytecode/verify/tests/async_cases', line: 650 },
    example: [
      'Both awaits share one block. The first program mask is 1 and the second is 0 because only the later Await reads slot 0.',
      '两个 Await 在同一个块内。只有后一个会读槽 0，因此第一处程序掩码为 1，第二处为 0。',
    ],
    Flow: flow(
      [
        'Look backward from reads after Await. A reference needed before the next write must survive the pause. Mark its slot in the mask for that Await.',
        '任务恢复后还会读哪些旧值？从读取处倒着找，遇到覆盖旧值的写入就停下。把需要跨过暂停的引用槽标在对应 Await 的掩码中。',
      ],
      step(
        'bytecode/verify/liveness',
        52,
        'Analysis::new()',
        ['Index predecessors', '建立前驱索引'],
        [
          'Create per-block scratch and derive predecessor links for backward propagation.',
          '为每个块建立临时状态，准备反向传播所需的前驱关系。',
        ],
        ['Analysis', 'liveness::Block'],
      ),
      step(
        'bytecode/verify/liveness',
        101,
        'flow.reachable()',
        ['Seed reachable blocks', '可达块入队'],
        [
          'Push reachable blocks to the front. A debug solve clears prior visit flags and live-out words.',
          '把可达块放入队首。调试求解前清空原来的访问标记和出口位集。',
        ],
        ['Cfg', 'Demand'],
      ),
      branch(
        step(
          'bytecode/verify/liveness',
          112,
          'pending.pop_front()',
          ['Pop the next block', '取出一个块'],
          [
            'Clear its queued flag and initialize working demand from the block’s live_out.',
            '清空排队标记，使用该块出口需求初始化工作位集。',
          ],
          ['liveness::Block', 'Analysis'],
        ),
        ['Empty', '队列空'],
        step(
          'bytecode/verify/liveness',
          152,
          'self.record()',
          ['Write site masks', '写入挂起掩码'],
          [
            'Group sites by ordinal range. Revisit reachable blocks with sites, this time supplying their output records.',
            '按解码序号范围分组挂起点，重访含挂起点的可达块，这次传入要填写的记录。',
          ],
          ['ParkLiveness', 'Analysis'],
          'transfer',
        ),
        false,
        ['Pending', '仍有块'],
      ),
      step(
        'bytecode/verify/liveness',
        121,
        'visit_block()',
        ['Walk in reverse', '块内逆序处理'],
        [
          'Run backward transfer without emitting any site records during convergence.',
          '在收敛阶段逆序推导需求，不写入挂起点记录。',
        ],
        ['Step', 'Demand'],
      ),
      step(
        'bytecode/verify/liveness',
        140,
        'union()',
        ['Merge into predecessors', '向前驱求并集'],
        [
          'Skip empty demand. Copy the first nonempty input, then union later demand into predecessor live_out.',
          '跳过空需求。首次非空输入直接复制，此后与前驱出口需求求并集。',
        ],
        ['liveness::Block'],
      ),
      repeat(
        step(
          'bytecode/verify/liveness',
          148,
          'pending.push_back()',
          ['Schedule changed blocks', '重新安排变化块'],
          [
            'Only changed predecessors not already queued are appended. Continue popping until the queue is empty.',
            '只追加需求改变且尚未排队的前驱，继续出队处理直到稳定。',
          ],
          ['Analysis', 'liveness::Block'],
        ),
        ['Queue', '继续出队'],
        2,
      ),
    ),
    Data: data(
      [
        'Analysis borrows the control-flow index and steps. Its own blocks track predecessors and outgoing demand. Results go into park records.',
        'Analysis 借用控制流索引和指令效果，内部块记录前驱及出口需求，最终结果写入挂起记录。',
      ],
      [['Cfg', 'Step'], ['Analysis'], ['liveness::Block', 'ParkLiveness']],
      [
        ['Analysis', 'Cfg', 'flow'],
        ['Analysis', 'Step', 'steps'],
        ['Analysis', 'liveness::Block', 'blocks'],
        ['Analysis', 'ParkLiveness', ['record', '写入']],
      ],
    ),
  },
  transfer: {
    title: ['Record one Await', '写入单个挂起点'],
    parent: 'live',
    exampleSource: { key: 'bytecode/verify/tests/async_cases', line: 647 },
    example: [
      'Await reads reference 0 and writes reference 1. Neither the consumed operand nor the replaced destination belongs in its program mask here.',
      '示例中 Await 读引用槽 0，写引用槽 1。此处消耗的操作数和即将覆盖的旧值都无需进入程序掩码。',
    ],
    Flow: flow(
      [
        'An Await can write its result into an existing slot. A later read of the result needs the new value, so that read alone gives no reason to save the old one.',
        'Await 会把结果写进目标槽。后续读取的是新结果，因此不能仅凭这次读取就保存槽里的旧值。倒推时先去掉被覆盖的旧值，再记录要保留的引用。',
      ],
      step(
        'bytecode/verify/liveness',
        218,
        'effect.write',
        ['Remove overwritten slots', '移除将被覆盖的槽'],
        [
          'Clear reference bits for the normal and temporary writes before inspecting this site.',
          '先清除普通写入和临时写入对应的引用位，再判断当前挂起点。',
        ],
        ['Effect'],
      ),
      branch(
        step(
          'bytecode/verify/liveness',
          225,
          'Demand::Debug',
          ['Debug demand?', '是否求解调试需求？'],
          [
            'Only debug demand adds observed locals. The final word excludes scalar bits.',
            '只有调试需求才加入被观察的局部值。最后一个字要排除标量位。',
          ],
          ['Demand', 'Watches'],
        ),
        'Debug',
        step(
          'bytecode/verify/liveness',
          237,
          'tail_mask',
          ['Merge Watch bits', '加入观察位'],
          [
            'Use the instruction’s Watch index and mask off non-reference positions.',
            '使用指令的 Watch 索引，屏蔽不属于引用的位置。',
          ],
          ['Watches', 'Mask'],
        ),
        true,
      ),
      branch(
        step(
          'bytecode/verify/liveness',
          241,
          'park.ordinal',
          ['At a recorded Await?', '是否为待记录的挂起点？'],
          [
            'Match by decoded ordinal. Other instructions contribute to transfer only.',
            '按解码序号匹配，其他指令只参与需求传播。',
          ],
          ['ParkLiveness', 'Step'],
        ),
        'Await',
        step(
          'bytecode/verify/liveness',
          243,
          'park.program',
          ['Save the live set', '写入当前位集'],
          [
            'Program copies the current demand. Debug stores only additional bits using watch AND NOT program.',
            '程序模式复制当前需求。调试模式用观察集合减去程序集合，只保存额外引用。',
          ],
          ['ParkLiveness'],
        ),
        true,
      ),
      step(
        'bytecode/verify/liveness',
        257,
        'local_reads()',
        ['Add earlier demand', '加入向前传播的读取'],
        [
          'In program mode add local reads after recording. They matter to earlier instructions, even when absent from this site’s mask.',
          '程序模式在记录后加入局部读取。这些值影响更早的指令，却未必出现在当前挂起掩码中。',
        ],
        ['Effect', 'Demand'],
      ),
    ),
    Data: data(
      [
        'The same reverse transfer uses Demand to choose its input. Each park record has separate program and Watch masks.',
        '同一个逆向过程按 Demand 选择输入。每条挂起记录分别保存程序和 Watch 掩码。',
      ],
      [['Demand', 'Step'], ['Analysis'], ['ParkLiveness']],
      [
        ['Demand', 'Analysis', 'solve'],
        ['Analysis', 'Step', 'steps'],
        ['Analysis', 'ParkLiveness', 'record'],
      ],
    ),
  },
  watch: {
    title: ['Validate Watch intervals', '验证 Watch 区间'],
    exampleSource: { key: 'bytecode/verify/tests/async_cases', line: 656 },
    example: [
      'The second Await overwrites slot 1. To let you inspect the old value as old_result, the debugger needs slot 1 as well as slot 2. watch_mask changes from 0100 to 0110. ref_mask stays 0000.',
      '第二次 Await 会覆盖槽 1。为了让调试器还能显示旧值 old_result，除了槽 2 还要保留槽 1。watch_mask 从 0100 变成 0110，程序用的 ref_mask 仍是 0000。',
    ],
    Flow: flow(
      [
        'Watch lets a debugger display local variables. Check where each variable has a value to show. If only the debugger needs it after Await, record its reference separately from those execution needs.',
        'Watch 让调试器显示局部变量。先检查在哪些指令处确实有值可看。恢复后如果只有调试器还需要这个值，就把它的引用单独记下，和程序必需的引用分开。',
      ],
      step(
        'bytecode/verify/structure',
        81,
        'diagnostics.admit_body()',
        ['Admit debug intervals', '接收调试区间'],
        [
          'Check diagnostic positions using a separate Watch budget. Nonempty valid intervals become masks.',
          '使用独立的 Watch 预算检查调试位置，将有效的非空区间转成掩码。',
        ],
        ['Watches', 'Budget'],
        'sweep',
      ),
      step(
        'bytecode/verify/flow',
        338,
        'state.can_watch()',
        ['Check availability', '检查观察值是否可用'],
        [
          'Check watched slots before applying each instruction’s effect. Invalid availability disables watches.',
          '应用指令效果之前检查观察槽位，不满足可用性要求就停用观察信息。',
        ],
        ['State', 'Watches'],
      ),
      branch(
        step(
          'bytecode/verify/origins',
          291,
          'verify_reachability()',
          ['Check unreachable ranges', '检查不可达区间'],
          [
            'For valid diagnostics inspect unreachable instructions. An active mask there violates the metadata rule.',
            '调试信息仍有效时检查不可达指令。此处存在活跃观察项会违反元数据规则。',
          ],
          ['Cfg', 'Step'],
        ),
        ['Invalid', '元数据无效'],
        step(
          'bytecode/verify/origins',
          79,
          'reject_watches()',
          ['Drop optional watches', '移除可选观察信息'],
          [
            'Optional metadata errors or limits reject watches. Other errors, including cancellation, propagate.',
            '可选元数据错误或相关限制会使 Watch 失效。其他错误包括取消仍须上报。',
          ],
          ['Watches'],
        ),
        false,
        ['Valid', '有效'],
      ),
      branch(
        step(
          'bytecode/verify/structure',
          162,
          'match &mut liveness',
          ['Any suspension sites?', '是否存在挂起点？'],
          [
            'Only bodies with Await created an analysis for the program pass. Reuse it if present.',
            '只有含 Await 的函数体建立了程序活跃性分析器，存在时可以复用。',
          ],
          ['Analysis'],
        ),
        'Await',
        step(
          'bytecode/verify/structure',
          164,
          'Demand::Debug',
          ['Solve debug demand', '求解调试需求'],
          [
            'Run the separate debug solve and exclude roots already required by execution.',
            '独立求解调试需求，去掉执行本身已经要求保留的根。',
          ],
          ['Demand', 'ParkLiveness'],
          'transfer',
        ),
        true,
      ),
      step(
        'bytecode/verify/structure',
        170,
        'drop(liveness)',
        ['Release scratch', '释放临时空间'],
        [
          'After applying the optional result policy, release the shared scratch before tail-call and receiver analysis.',
          '按可选信息规则处理结果，然后在尾调用和接收者分析之前释放临时空间。',
        ],
        ['Analysis'],
      ),
    ),
    Data: data(
      [
        'Step.watch selects an interval mask. Debug liveness uses it to derive additional parked references.',
        'Step.watch 指向区间掩码。调试活跃性求解利用它推导额外的挂起引用。',
      ],
      [['Watches'], ['Mask', 'Step'], ['Analysis'], ['ParkLiveness']],
      [
        ['Watches', 'Mask', '0'],
        ['Step', 'Mask', 'watch'],
        ['Analysis', 'Step', 'steps'],
        ['Analysis', 'ParkLiveness', 'watched'],
      ],
    ),
  },
  sweep: {
    title: ['Build Watch masks', '构造 Watch 区间掩码'],
    parent: 'watch',
    exampleSource: { key: 'bytecode/verify/tests/async_cases', line: 620 },
    example: [
      'The test observes result, unchanged and flag at the return. All three affect visibility, but the scalar flag adds no GC root.',
      '测试在返回处观察 result、unchanged 和 flag。三项都影响可见性，标量 flag 不会增加 GC 根。',
    ],
    Flow: flow(
      [
        'A Watch interval marks where a variable can be displayed. Count overlapping intervals for each slot so ending one does not hide a variable still visible through another.',
        'Watch 区间是允许查看变量的一段指令范围。同一个槽可能同时落在几个区间内，只有最后一个区间结束时，才能取消它的可见标记。',
      ],
      step(
        'bytecode/verify/origins',
        203,
        'events.push()',
        ['Create boundary events', '生成边界事件'],
        [
          'Map the banks to one slot space. Each local contributes one start and one end event.',
          '将两组槽映射到同一编号空间。每个局部值产生一个起始事件和一个结束事件。',
        ],
        ['CompactFunction', 'Budget'],
      ),
      step(
        'bytecode/verify/origins',
        209,
        'sort_unstable()',
        ['Sort by PC and slot', '按地址与槽位排序'],
        [
          'Charge sorting work before grouping equal word positions and slots.',
          '计入排序开销，再按相同字地址和槽位分组。',
        ],
        ['Budget'],
      ),
      step(
        'bytecode/verify/origins',
        245,
        'counts[slot]',
        ['Update overlap counts', '更新重叠计数'],
        [
          'Combine all starts and ends for this slot at the same PC before comparing activity.',
          '合并同一地址、同一槽位的起止事件，再比较活跃状态。',
        ],
        ['Watches'],
      ),
      branch(
        step(
          'bytecode/verify/origins',
          255,
          'is_active',
          ['Has membership changed?', '活跃成员有变化？'],
          [
            'Only transitions across zero change the sparse bitmap. A zero word can be removed.',
            '计数跨过零才改变稀疏位图。清空的字可以删除。',
          ],
          ['Mask'],
        ),
        ['Changed', '有变化'],
        step(
          'bytecode/verify/origins',
          278,
          'masks.push()',
          ['Save an interval mask', '保存区间掩码'],
          [
            'Charge for the header and active words, then snapshot the active words at this PC.',
            '按掩码头和活跃字计入空间，再保存该 PC 的活跃字快照。',
          ],
          ['Mask', 'Budget'],
        ),
        true,
      ),
      step(
        'bytecode/verify/origins',
        284,
        'Self(masks)',
        ['Return ordered masks', '交付有序掩码'],
        [
          'After scanning all positions, return masks in PC order for the instruction cursor.',
          '处理完所有位置后，按 PC 顺序交付掩码，供逐指令推进游标。',
        ],
        ['Watches'],
      ),
    ),
    Data: data(
      [
        'Interval construction spends a separate budget. Only nonempty words of the active set are recorded at a change.',
        '区间构造单独计量。活跃集合变化时只记录其中的非空字。',
      ],
      [['CompactFunction', 'Budget'], ['Watches'], ['Mask']],
      [
        ['CompactFunction', 'Watches', 'debug.locals'],
        ['Budget', 'Watches', ['charge', '计量']],
        ['Watches', 'Mask', '0'],
      ],
    ),
  },
  VerifiedBody: {
    title: ['Seal the verified body', '封装已验证函数体'],
    exampleSource: { key: 'bytecode/verify/tests/async_cases', line: 644 },
    example: [
      'The test checks that decoded ordinal 2 maps back to the second Await PC and its recorded operand roles.',
      '测试核对解码序号 2 对应第二条 Await 的字地址，并验证记录的读写角色。',
    ],
    Flow: flow(
      [
        'Give the VM the reachable instructions, their possible next steps and the references to keep at each pause. Discard the temporary records used to prove those results.',
        '把能执行到的指令、下一步能去哪儿、暂停时要保留哪些引用交给虚拟机。验证过程中使用的临时记录就可以释放了。',
      ],
      branch(
        step(
          'bytecode/verify/structure',
          171,
          'tail::collect()',
          ['Collect tail calls', '收集尾调用'],
          [
            'Once liveness scratch is dropped, collect self-tail-call positions from verified control flow.',
            '释放活跃性临时空间后，根据已验证控制流收集自身尾调用位置。',
          ],
          ['Cfg', 'VerifiedBody'],
        ),
        ['Needed', '需要时'],
        step(
          'bytecode/verify/structure',
          176,
          'receiver::collect()',
          ['Resolve receiver facts', '收集接收者事实'],
          [
            'Inspect receivers only for functions with relevant constructors or indirect call forms.',
            '仅在含有关联构造或间接调用形式的函数中分析接收者。',
          ],
          ['VerifiedBody'],
        ),
        true,
      ),
      step(
        'bytecode/verify/flow',
        508,
        'staged',
        ['Select executable blocks', '选择可执行块'],
        [
          'Skip unreachable ranges and ranges covered by the capture prefix. Clip the first executable range if needed.',
          '跳过不可达区间和完全落在捕获前缀内的区间，必要时裁剪首个可执行范围。',
        ],
        ['Cfg', 'EntryWindow'],
      ),
      step(
        'bytecode/verify/flow',
        512,
        'self.indices',
        ['Assign local block IDs', '分配局部块编号'],
        [
          'Record each surviving start before translating successor ordinals.',
          '在转换后继序号前先记录所有保留块的起点。',
        ],
        ['Block', 'Cfg'],
      ),
      step(
        'bytecode/verify/flow',
        532,
        'targets.push()',
        ['Translate ordered targets', '按顺序转换目标'],
        [
          'Retain successor order, including repeated Switch destinations. Store each block’s edge offset.',
          '保留后继顺序，包括 Switch 重复目标。每块记录边表偏移量。',
        ],
        ['VerifiedFlow', 'Block'],
      ),
      step(
        'bytecode/verify/structure',
        190,
        'flow.seal()',
        ['Assemble the result', '组装验证结果'],
        [
          'Seal operand facts, blocks and targets. Return them with decoded instructions, receiver facts and park records.',
          '封装操作数事实、块和目标表，连同解码指令、接收者事实和挂起记录一起返回。',
        ],
        ['VerifiedFlow', 'VerifiedBody', 'ParkLiveness'],
      ),
    ),
    Data: data(
      [
        'VerifiedBody pairs control flow and park records. During assembly their contents move into per-function program tables.',
        'VerifiedBody 同时保存控制流和挂起记录，组装时移入程序中按函数索引的表。',
      ],
      [['VerifiedBody'], ['VerifiedFlow', 'ParkLiveness'], ['Block']],
      [
        ['VerifiedBody', 'VerifiedFlow', 'flow'],
        ['VerifiedBody', 'ParkLiveness', 'park_liveness'],
        ['VerifiedFlow', 'Block', 'blocks'],
      ],
    ),
  },
}
