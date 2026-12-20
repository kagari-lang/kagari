import { branch, data, flow, repeat, step, type Catalog } from './diagram'
export const runtimeDetails: Catalog = {
  park: {
    title: ['Capture a suspended chain', '挂起栈帧'],
    exampleSource: { key: 'runtime/vm/tests/async_execution', line: 835 },
    example: [
      'The v1 task stops at await. The test checks that stamp and ticket remain live even after the actor adopts v4.',
      'v1 任务在 await 处暂停。测试在执行实例采用 v4 后确认 stamp 和 ticket 仍然活跃。',
    ],
    Flow: flow(
      [
        'A stack frame remembers one unfinished call. Before a task pauses, save its calls, code and values so they can resume together. If saving fails, the original stack remains intact.',
        '栈帧记录一次尚未结束的调用。任务暂停前，把这串调用、对应的代码和还要用的值存成快照，方便之后接着执行。保存失败时原栈仍然完整。',
      ],
      step(
        'runtime/vm/parking',
        54,
        'heap.root(awaited)',
        ['Root the operand', '保护等待对象'],
        [
          'Register the operand independently before considering its slot dead. The Pending operation still needs it.',
          '等待中的操作仍需访问这个对象。即使其局部槽位已不再活跃，也要先为它单独注册根。',
        ],
        ['ParkedChain'],
      ),
      step(
        'runtime/vm/parking',
        68,
        'frame_lease()',
        ['Locate each Await', '逐帧定位挂起点'],
        [
          'Use the frame’s lease, body index and PC to find the verified mask. Track the current and maximum ends of both banks.',
          '按帧的租约、函数体索引和 PC 找到已验证掩码，同时统计两组槽位的当前边界和最大边界。',
        ],
        ['ParkedFrame', 'CodeLease', 'ParkLiveness'],
      ),
      step(
        'runtime/vm/parking',
        79,
        'save_refs()',
        ['Select references', '筛选活跃引用'],
        [
          'Save non-null program and Watch references with absolute indices. Aggregate values can span several root positions.',
          '按绝对位置记录程序和 Watch 需要的非空引用。聚合值可能覆盖多个根位置。',
        ],
        ['ParkedRef', 'ParkLiveness'],
        'refs',
      ),
      repeat(
        step(
          'runtime/vm/parking',
          86,
          'lease.capture()',
          ['Retain the body', '保存帧与代码租约'],
          [
            'Save the selected lease and the body index within its unit. Reset the temporary image index before pushing the frame.',
            '保存选定的租约和单元内的函数体索引，把临时镜像索引置零后再保存栈帧。',
          ],
          ['ParkedFrame', 'CodeLease'],
          'lease',
        ),
        ['Next frame', '下一帧'],
        2,
      ),
      step(
        'runtime/vm/parking',
        98,
        'extend_from_slice()',
        ['Copy the scalar prefix', '复制标量前缀'],
        [
          'After all frames, copy the contiguous prefix once up to the last local scalar. There is no sparse scalar mask.',
          '遍历结束后，一次复制到最后一帧所需的标量边界。标量不使用稀疏引用掩码。',
        ],
        ['ParkedChain'],
      ),
      step(
        'runtime/vm/parking',
        99,
        'root_refs()',
        ['Register saved roots', '注册根并返回快照'],
        [
          'Check which edges can cross the wait. The resulting chain holds the aggregate root separately from the awaited operand.',
          '检查哪些引用能跨越等待。返回的调用链分别持有引用集合的根和等待对象的根。',
        ],
        ['ParkedChain', 'ParkedRef'],
        'roots',
      ),
    ),
    Data: data(
      [
        'ParkedChain owns the saved frames, sparse references, scalar prefix and root handles. The mask guides capture and stays with the body.',
        'ParkedChain 持有栈帧、稀疏引用、标量前缀和根句柄。掩码指导快照构造，仍归函数体管理。',
      ],
      [['ParkedChain'], ['ParkedFrame', 'ParkedRef'], ['CodeLease', 'ParkLiveness']],
      [
        ['ParkedChain', 'ParkedFrame', 'frames'],
        ['ParkedChain', 'ParkedRef', 'refs'],
        ['ParkedFrame', 'CodeLease', 'lease'],
        ['ParkLiveness', 'ParkedRef', ['filters', '筛选']],
      ],
    ),
  },
  refs: {
    title: ['Select live references', '筛选活跃引用'],
    parent: 'park',
    exampleSource: { key: 'runtime/vm/tests/async_execution', line: 835 },
    example: [
      'The parked stamp is program-live. Its bit is set in ref_mask and clear in watch_mask, so it is not saved twice.',
      '挂起时 stamp 的程序位为 1，Watch 位为 0。即使调试器能查看它，也只保存一次。',
    ],
    Flow: flow(
      [
        'The verifier marks references the task will need after it wakes. Copy the selected references and their slot positions so the VM can put each one back where the code expects it.',
        '验证器已经标出恢复后还要用的引用。虚拟机按标记保存这些引用和原来的槽号，唤醒任务时才能把它们放回代码要读取的位置。',
      ],
      step(
        'runtime/vm/parking',
        239,
        'Frame::local_count()',
        ['Map local slots', '确定局部槽范围'],
        [
          'Start with ordinary locals. For a mapped frame, visit root_homes as well and reuse the owning local’s mask bit.',
          '先遍历普通局部值。存在布局映射时还要遍历 root_homes，并使用所属局部值的掩码位。',
        ],
        ['PreparedFunc', 'ParkLiveness'],
      ),
      branch(
        step(
          'runtime/vm/parking',
          224,
          'slots[offset]',
          ['Read the physical slot', '读取物理槽'],
          [
            'Resolve the physical offset inside this frame. A null reference requires no registration.',
            '在本帧的引用区间读取物理偏移，空引用无需注册。',
          ],
          ['ParkedRef'],
        ),
        ['Null', '为空'],
        step(
          'runtime/vm/parking',
          226,
          'return Ok(())',
          ['Skip null', '跳过空引用'],
          [
            'Finish just this slot and continue scanning the frame.',
            '只结束当前槽位的处理，继续遍历本帧。',
          ],
          ['ParkedRef'],
        ),
        false,
        ['Value', '非空'],
      ),
      branch(
        step(
          'runtime/vm/parking',
          228,
          'mask.ref_mask()',
          ['Test both masks', '判断保留条件'],
          [
            'A program bit is sufficient. Otherwise test the optional Watch mask only when present.',
            '程序位命中即可保留。否则仅在存在 Watch 掩码时检查对应位。',
          ],
          ['ParkLiveness'],
        ),
        ['Neither', '都未命中'],
        step(
          'runtime/vm/parking',
          229,
          'watch_mask()',
          ['Skip dead references', '跳过无用引用'],
          [
            'When neither mask needs the slot, leave it out of the saved vector.',
            '两个掩码都不需要时，不向快照写入记录。',
          ],
          ['ParkLiveness'],
        ),
        false,
        ['Needed', '需要保留'],
      ),
      step(
        'runtime/vm/parking',
        231,
        'ParkedRef',
        ['Save the absolute index', '写入引用记录'],
        [
          'Reserve one record. Store base + offset, the slot and watch_only = !program_live. Repeat for the remaining physical roots.',
          '预留一条记录，写入基址加偏移、引用值及是否仅供观察。对其余物理根重复判断。',
        ],
        ['ParkedRef', 'ParkedChain'],
      ),
    ),
    Data: data(
      [
        'Masks use the logical local number. ParkedRef.index uses the physical offset plus the frame base.',
        '掩码按逻辑局部编号索引。ParkedRef.index 是物理偏移与帧基址之和。',
      ],
      [['ParkLiveness'], ['ParkedRef'], ['ParkedChain']],
      [
        ['ParkLiveness', 'ParkedRef', 'program / watched'],
        ['ParkedChain', 'ParkedRef', 'refs'],
      ],
    ),
  },
  roots: {
    title: ['Register retained roots', '注册挂起根'],
    parent: 'park',
    exampleSource: { key: 'runtime/vm/tests/async_execution', line: 874 },
    example: [
      'After publication, the test drops the Watch wrappers and runs GC. The parked Ticket still keeps its Owner alive.',
      '发布后，测试释放 Watch 包装对象并触发 GC。挂起帧内的 Ticket 仍使其引用的 Owner 保持存活。',
    ],
    Flow: flow(
      [
        'GC roots tell the garbage collector where to start looking for live objects. Register references held by a paused task so the objects it still needs cannot be collected.',
        'GC 根是垃圾回收器查找存活对象的起点。任务暂停后，虚拟机把保存的引用登记为根，防止任务醒来时要用的对象被提前回收。',
      ],
      step(
        'runtime/vm/parking',
        261,
        'edges.extend()',
        ['Collect required edges', '汇总必需引用'],
        [
          'Collect program references across frames and append the awaited object for the shared check.',
          '收集所有帧的程序引用，再把等待对象加入本轮共同检查。',
        ],
        ['ParkedChain', 'ParkedRef'],
      ),
      step(
        'runtime/vm/parking',
        267,
        'check_parkable()',
        ['Check mandatory edges', '检查必需引用'],
        [
          'Failure aborts capture. Pop the temporary operand entry after success because it is rooted separately.',
          '检查失败就终止挂起。通过后移除临时加入的等待对象，它已单独注册根。',
        ],
        ['ParkedChain'],
      ),
      branch(
        step(
          'runtime/vm/parking',
          274,
          'value.watch_only',
          ['Check Watch edges', '逐个检查观察引用'],
          [
            'For each Watch-only record, request optional admission. An actual error still propagates.',
            '逐个检查仅供调试的记录。允许拒绝单条观察值，真正的错误仍会向上传递。',
          ],
          ['ParkedRef'],
        ),
        ['Denied', '不可访问'],
        step(
          'runtime/vm/parking',
          276,
          'continue',
          ['Drop this Watch edge', '忽略此观察值'],
          [
            'Advance to the next record without keeping the inaccessible Watch reference.',
            '跳过当前不可访问的观察引用，继续处理后面的记录。',
          ],
          ['ParkedRef'],
        ),
        false,
        ['Keep', '保留'],
      ),
      branch(
        step(
          'runtime/vm/parking',
          283,
          'refs.truncate()',
          ['Compact retained edges', '压缩保留记录'],
          [
            'The in-place sweep preserves index order for later binary search. Check whether any edges remain.',
            '原地压缩后仍按索引排序，供之后二分查找。随后判断是否还有引用。',
          ],
          ['ParkedRef', 'ParkedChain'],
        ),
        ['Empty', '为空'],
        step(
          'runtime/vm/parking',
          285,
          'Ok(None)',
          ['No aggregate needed', '无需分配集合'],
          [
            'The separate awaited root is sufficient when there are no saved edges.',
            '没有其余引用时，仅需等待对象自己的根。',
          ],
          ['ParkedChain'],
        ),
        false,
        ['Nonempty', '非空'],
      ),
      step(
        'runtime/vm/parking',
        290,
        'alloc_parked_refs()',
        ['Root the aggregate', '为引用集合注册根'],
        [
          'Check available heap space before allocation. Allocate the aggregate and register a root for it while the active slots are intact.',
          '分配前检查堆空间。在原槽位仍完整时分配引用集合并为其注册根。',
        ],
        ['ParkedChain'],
      ),
    ),
    Data: data(
      [
        'The awaited object already has its own root. Only surviving saved edges go into the aggregate.',
        '等待对象已有独立根。只有通过筛选的保存引用才进入聚合集合。',
      ],
      [['ParkedChain'], ['ParkedRef', 'ParkedFrame'], ['ParkLiveness', 'CodeLease']],
      [
        ['ParkedChain', 'ParkedRef', 'refs'],
        ['ParkedChain', 'ParkedFrame', 'frames'],
        ['ParkLiveness', 'ParkedRef', ['masks', '掩码']],
        ['ParkedFrame', 'CodeLease', 'lease'],
      ],
    ),
  },
  lease: {
    title: ['Retain selected code', '保留选定代码'],
    parent: 'park',
    exampleSource: { key: 'runtime/vm/tests/async_execution', line: 814 },
    example: [
      'After v4 adoption the v1 dispatch root and helper are gone. A weak reference still reaches the v1 resume unit.',
      '采用 v4 后，v1 的分派根和旧辅助函数已释放，恢复代码单元仍可通过弱引用取得。',
    ],
    Flow: flow(
      [
        'A saved body needs its defining unit and the descriptors of the version that selected it. These can come from different versions when an update reuses code.',
        '恢复函数体需要定义代码的单元和选中该代码时的镜像描述符。新版本复用旧代码时，两者可能来自不同版本。',
      ],
      step(
        'runtime/code/lease',
        103,
        'CodeLease::capture()',
        ['Capture a body', '捕获函数体'],
        [
          'Translate the current frame’s index into an owning lease and a unit-local index. The frame will store this pair.',
          '把当前帧的索引转换为持有代码的租约和单元内索引。挂起帧会同时保存两者。',
        ],
        ['CodeLease', 'ParkedFrame', 'Unit'],
        'units',
      ),
      branch(
        step(
          'runtime/code/lease',
          96,
          'match &self.storage',
          ['Start from a root?', '从分派根出发？'],
          [
            'A root uses its directory. A Unit or Selected lease already carries the defining unit and its index is local.',
            '分派根需要查询目录。Unit 或 Selected 租约已有定义单元，索引也已是单元内的编号。',
          ],
          ['Storage', 'CodeLease'],
        ),
        'Root',
        step(
          'runtime/code/lease',
          165,
          'Dispatch::resolve()',
          ['Find the definition', '找到定义单元'],
          [
            'Use the Native address table when present. Otherwise read the active slot. Both give a unit and a local body index.',
            '存在 Native 地址表时按地址查询，否则读取活跃函数槽。两条路径都得到单元和单元内索引。',
          ],
          ['Dispatch', 'Addresses', 'ActiveSlot'],
        ),
        true,
        'Unit / Selected',
      ),
      branch(
        step(
          'runtime/code/lease',
          120,
          'Arc::ptr_eq()',
          ['Same descriptors?', '描述符相同？'],
          [
            'Compare shared descriptor identities to see whether the unit itself represents this selection.',
            '比较描述符是否指向同一对象，判断定义单元自身能否代表本次选择。',
          ],
          ['Descriptors', 'CodeLease'],
        ),
        ['Yes', '是'],
        step(
          'runtime/code/lease',
          121,
          'Arc::clone(unit)',
          ['Keep the unit', '保留定义单元'],
          [
            'Clone the unit lease directly. No dispatch root is retained by this capture.',
            '直接克隆单元租约。本次捕获无需保留分派根。',
          ],
          ['CodeLease', 'Unit'],
        ),
        false,
        ['No', '否'],
      ),
      branch(
        step(
          'runtime/code/lease',
          123,
          'Storage::Selected',
          ['Already selected?', '已经选中过？'],
          [
            'A selection can be captured again. Check whether it already refers to this exact unit.',
            '再次捕获时，检查已有选择是否指向同一单元。',
          ],
          ['Storage', 'CodeLease'],
        ),
        ['Yes', '是'],
        step(
          'runtime/code/lease',
          126,
          'Arc::clone(self)',
          ['Reuse the lease', '复用选择租约'],
          [
            'Keep the existing selection and the same local body index.',
            '保留现有选择，沿用单元内索引。',
          ],
          ['CodeLease'],
        ),
        false,
        ['No', '否'],
      ),
      step(
        'runtime/code/lease',
        128,
        'Arc::new()',
        ['Pair selection and unit', '关联选择版本与单元'],
        [
          'Pair the selecting descriptors with a direct reference to the defining unit. Repeated updates cannot form chains of selection wrappers.',
          '把选中代码时的描述符与定义单元直接关联。多次更新也不会串联多层选择租约。',
        ],
        ['Storage', 'CodeLease', 'Descriptors'],
      ),
    ),
    Data: data(
      [
        'Storage has three alternatives. Selected points directly to a CodeLease containing the underlying Unit.',
        'Storage 有三种形式。Selected 直接指向持有底层 Unit 的 CodeLease。',
      ],
      [
        ['CodeLease'],
        ['Descriptors', 'Storage'],
        ['Dispatch', 'Unit'],
      ],
      [
        ['CodeLease', 'Descriptors', 'descriptors'],
        ['CodeLease', 'Storage', 'storage'],
        ['Storage', 'Dispatch', 'Root'],
        ['Storage', 'Unit', 'Unit / Selected'],
      ],
    ),
  },
  units: {
    title: ['Build code units', '构建代码单元'],
    parent: 'lease',
    exampleSource: { key: 'runtime/code/units', line: 316 },
    example: [
      'The unit test builds a shared helper cycle. Releasing one caller does not remove the cycle while another caller still needs it.',
      '单元测试构造共享辅助函数环。一个调用者释放后，只要另一个仍在使用，环就继续存活。',
    ],
    Flow: flow(
      [
        'A code unit groups function bodies that must stay available together. A cycle of references to specific bodies shares one owner. Ordinary calls can still look up newer code.',
        '代码单元把需要一起保留的函数体放在一起。几个函数如果彼此指定了对方的具体版本并形成环，就由同一个对象持有。普通调用仍可查找新版。',
      ],
      step(
        'runtime/code/units',
        128,
        'CodeLease',
        ['Seed one unit per body', '每个函数体先建一个单元'],
        [
          'Allocate one provisional lease per body sharing the image descriptors. Track whether any exact edges exist.',
          '为每个函数体建立临时租约，共享镜像描述符，同时记录是否存在精确边。',
        ],
        ['Unit', 'CodeLease'],
      ),
      branch(
        step(
          'runtime/code/units',
          138,
          'have_edges',
          ['Any exact edges?', '存在精确边？'],
          [
            'Only a graph with exact edges needs the component walk.',
            '只有存在精确边时才需要计算分量。',
          ],
          ['Unit'],
        ),
        ['None', '无'],
        step(
          'runtime/code/units',
          147,
          'into_boxed_slice()',
          ['Return the directory', '直接交付目录'],
          ['Independent bodies already have their final leases.', '彼此独立的函数体已拥有最终租约。'],
          ['Unit', 'CodeLease'],
        ),
        false,
        ['Yes', '有'],
      ),
      step(
        'runtime/code/units',
        204,
        'Walk::visit()',
        ['Traverse unseen bodies', '遍历未访问的函数体'],
        [
          'Track ranks and low links on an explicit stack until a component can close.',
          '用显式栈跟踪访问编号和可达的最小编号，直到一个分量可以闭合。',
        ],
        ['Unit'],
      ),
      step(
        'runtime/code/units',
        234,
        'Walk::close()',
        ['Collect child leases', '收集子单元租约'],
        [
          'For each closing component, record distinct target indices in already closed components and sort the rows.',
          '分量闭合时，记录指向已闭合分量的不同目标索引并排序。',
        ],
        ['Unit', 'CodeLease'],
      ),
      step(
        'runtime/code/units',
        262,
        'members.len()',
        ['Merge cycle members', '合并环内成员'],
        [
          'If several bodies belong to this component, merge their local tables. The owners directory then points them at the same lease.',
          '多成员分量合并本地函数体表，目录中的相应条目指向同一租约。',
        ],
        ['Unit', 'PreparedFunc'],
      ),
    ),
    Data: data(
      [
        'A stable slot points to a defining unit and its local body index. The unit holds its own bodies and exact child leases.',
        '稳定槽位指向定义单元，并记录单元内的函数体索引。单元持有本地函数体及指向子单元的租约。',
      ],
      [['ActiveSlot'], ['CodeLease'], ['Unit'], ['PreparedFunc']],
      [
        ['ActiveSlot', 'CodeLease', 'unit'],
        ['CodeLease', 'Unit', 'Storage::Unit'],
        ['Unit', 'PreparedFunc', 'local'],
      ],
    ),
  },
  prepare: {
    title: ['Prepare a patch', '准备增量补丁'],
    exampleSource: { key: 'runtime/vm/tests/async_execution', line: 796 },
    example: [
      'While the task waits, each edit changes both the helper and the resume expression. The test builds each patch against the latest committed program.',
      '任务等待期间，每次修改都同时改变辅助函数和恢复表达式。测试以当时已提交的版本为基准构造每份补丁。',
    ],
    Flow: flow(
      [
        'A patch describes changes to one installation. The compiler supplies a checked source update. A standalone binary patch uses different authority checks. Both must verify before linking.',
        '补丁描述相对于一次安装的变化。编译器提供经过检查的源码更新，独立二进制补丁则按另一套权限规则检查。两者都要先验证再链接。',
      ],
      step(
        'runtime/vm/publication',
        50,
        'SharedProgram::committed()',
        ['Capture the base', '获取基准版本'],
        [
          'Clone the committed image and reload metadata under one lock so later publication cannot mix their versions.',
          '在同一把锁下克隆已提交镜像和热更新信息，避免后续发布使两者版本错位。',
        ],
        ['SharedProgram', 'StagedProgram'],
      ),
      branch(
        step(
          'runtime/code/aot',
          41,
          'update_code()',
          ['Check update policy', '检查更新策略'],
          [
            'Before supplying a directory the base checks the mounted execution policy. Ordinary installations continue with their JIT configuration.',
            '返回目录前先检查安装时的执行策略。普通安装继续使用既有的 JIT 配置。',
          ],
          ['CodeLease', 'ProgramImage'],
        ),
        ['Restricted', '受限'],
        step(
          'runtime/code/aot',
          44,
          'StaticAotUpdate',
          ['Reject restricted AOT', '拒绝受限的 AOT 更新'],
          [
            'A static mount rejects updates. A mount requiring its AOT entry reports RequiredAotUpdate.',
            '静态挂载禁止更新，强制使用 AOT 入口的挂载返回 RequiredAotUpdate。',
          ],
          ['CodeLease'],
        ),
        false,
        ['Allowed', '允许'],
      ),
      branch(
        step(
          'runtime/code/patch',
          71,
          'change_inputs()',
          ['Find the installed directory', '获取安装目录'],
          [
            'An installed directory supplies the base facts for verification. An execution-only catalog has no patch contract.',
            '安装目录提供补丁验证所需的基准信息。仅供执行的目录没有补丁契约。',
          ],
          ['Catalog', 'LineageReloadState'],
        ),
        'Fixed',
        step(
          'runtime/code/patch',
          75,
          'MissingReloadContract',
          ['Stop before linking', '停止准备'],
          [
            'The fixed catalog supports lookup but cannot authorize this update.',
            '固定目录可以查询，无法据此批准更新。',
          ],
          ['Catalog'],
        ),
        false,
        'Installed',
      ),
      step(
        'runtime/code/tests/patch',
        81,
        'emit_patch()',
        ['Emit the source change', '生成源码补丁'],
        [
          'In this test check_update identifies changes. The compiler lowers them to MIR and emits a patch against the captured directory.',
          '本例先用 check_update 找出变更。编译器把变更转换为 MIR，再根据捕获的目录生成补丁。',
        ],
        ['StagedProgram', 'Catalog'],
      ),
      branch(
        step(
          'runtime/code/patch',
          92,
          'Function::Replace',
          ['Protect provider code', '保护提供方代码'],
          [
            'Poll cancellation and check each replacement against the installed library modules. A checked source update still has to respect provider ownership.',
            '逐项检查取消请求和被替换函数所属的模块。即使源码更新已获批准，也要遵守已安装库的代码归属。',
          ],
          ['StagedProgram', 'LineageReloadState'],
        ),
        ['Library', '库实现'],
        step(
          'runtime/code/patch',
          96,
          'FixedImplementation',
          ['Reject replacement', '拒绝替换'],
          [
            'Stop before preparing executable bodies. This patch would replace code already selected by a provider.',
            '此补丁会替换提供方已经选定的实现，因此在准备可执行函数体前就结束处理。',
          ],
          ['LineageReloadState'],
        ),
        false,
        ['Allowed', '允许'],
      ),
      step(
        'runtime/code/patch',
        102,
        'directory.verify()',
        ['Verify the patch', '核验补丁'],
        [
          'Validate against the installed directory and the compiler’s approval. Standalone bytes take a separate path through Binary::prepare and verify_bytes, then reach the same linker.',
          '根据已安装目录和编译器提供的依据验证补丁。独立二进制补丁走另一条路径，经 Binary::prepare 和 verify_bytes 后进入相同的链接步骤。',
        ],
        ['Catalog', 'LineageReloadState'],
      ),
      step(
        'runtime/code/patch',
        106,
        'link_change()',
        ['Link a private candidate', '链接私有候选版本'],
        [
          'Build the new image and reload metadata with an exact base_image_id. Only publication can make this candidate current.',
          '创建新镜像和更新信息，记录精确的 base_image_id。候选版本要等到发布后才会成为当前版本。',
        ],
        ['StagedProgram', 'ProgramImage'],
        'compat',
      ),
    ),
    Data: data(
      [
        'The committed base and a private candidate each pair an executable image with a catalog of installation facts.',
        '已提交的基准版本和私有候选版本各自持有可执行镜像及对应的安装信息目录。',
      ],
      [
        ['SharedProgram'],
        ['StagedProgram'],
        ['ProgramImage', 'LineageReloadState'],
        ['CodeLease', 'Catalog'],
      ],
      [
        ['SharedProgram', 'StagedProgram', 'publication'],
        ['StagedProgram', 'ProgramImage', 'image'],
        ['StagedProgram', 'LineageReloadState', 'reload'],
        ['LineageReloadState', 'Catalog', 'catalog'],
        ['ProgramImage', 'CodeLease', 'code'],
      ],
    ),
  },
  compat: {
    title: ['Link changed bodies', '链接变更的函数体'],
    parent: 'prepare',
    exampleSource: { key: 'runtime/vm/tests/async_execution', line: 787 },
    example: [
      'The helper changes three times. Its original handle still works after the actor skips two versions.',
      '辅助函数连续修改三次。执行实例跳过两个中间版本，仍能使用最初取得的句柄调用它。',
    ],
    Flow: flow(
      [
        'Link verified bodies into a private view. Stable slots preserve ordinary handles. Exact references keep their own units after a slot changes.',
        '把已验证的函数体链接到私有视图。稳定槽位使普通句柄继续有效。槽位更新后，指定版本的代码引用仍保留各自的单元。',
      ],
      step(
        'runtime/code/patch',
        122,
        'checked_add(1)',
        ['Advance the epoch', '递增版本号'],
        [
          'Check for overflow. Preserve named-call eligibility and remove displaced Native addresses from the draft when present.',
          '检查版本号溢出，保留按名称调用的资格，并从草稿中移除被替换的 Native 地址。',
        ],
        ['ProgramImage', 'ActiveSlot', 'Addresses'],
      ),
      step(
        'runtime/code/patch',
        171,
        'prepare_for_link()',
        ['Prepare verified input', '准备验证结果'],
        [
          'Map installed iteration pairs into this patch, project supplied bodies and collect reflection labels.',
          '把已安装的迭代函数对映射到补丁内部，准备补丁提供的函数体并收集反射名称。',
        ],
        ['LineageReloadState', 'PreparedFunc'],
      ),
      step(
        'runtime/code/patch',
        175,
        'directory.commit()',
        ['Extend a private directory', '扩展私有目录'],
        [
          'Apply the extension to a cloned directory. Link static slots and interfaces and extend aggregate contracts. The shared program is unchanged.',
          '在目录副本中应用变更，链接静态槽位和接口，扩展聚合类型契约。共享程序仍保持原样。',
        ],
        ['Catalog', 'LineageReloadState', 'Descriptors'],
      ),
      step(
        'runtime/code/patch',
        200,
        'AdmittedNatives::patch()',
        ['Resolve installed calls', '解析已安装的调用'],
        [
          'Resolve Native imports, check required calls and finish interface tables before preparing bodies.',
          '解析 Native 导入，核验必需调用并完成接口表，然后准备函数体。',
        ],
        ['ProgramImage', 'LineageReloadState'],
      ),
      step(
        'runtime/code/patch',
        225,
        'Batch::prepare()',
        ['Prepare implementations', '准备新实现'],
        [
          'Build executable bodies and closure tags. Compare previous and new calling conventions before specialization.',
          '构建可执行函数体和闭包标签。在特化之前比对新旧调用约定。',
        ],
        ['ActiveSlot', 'PreparedFunc'],
      ),
      step(
        'runtime/code/patch',
        276,
        'units::link()',
        ['Group exact references', '按精确引用分组'],
        [
          'Link units under the new descriptors. Register Native addresses when used and install new static recipes.',
          '在新描述符下链接单元，按需登记 Native 地址，并安装新增静态变量的初始化方案。',
        ],
        ['Descriptors', 'Unit', 'Addresses', 'Recipe'],
      ),
      step(
        'runtime/code/patch',
        298,
        'active_funcs.clone()',
        ['Update affected pages', '更新受影响的页面'],
        [
          'Start from shared pages. Replace slots or append new ones. Preserve the original introduction ID on replacement.',
          '从共享页面开始，替换既有槽位或追加新槽位。替换时保留最初的引入标识。',
        ],
        ['BindingPages', 'ActiveSlot'],
      ),
      step(
        'runtime/code/patch',
        360,
        'base_image_id',
        ['Return a staged pair', '交付候选版本'],
        [
          'After backend preparation, return the new root and reload metadata with the predecessor’s image ID. Inherit the root module and overflow policy.',
          '后端准备完成后，返回新分派根和热更新信息，同时记录前一镜像的标识。候选版本继承根模块和溢出策略。',
        ],
        ['StagedProgram', 'LineageReloadState', 'ProgramImage'],
      ),
    ),
    Data: data(
      [
        'Binding pages and Native addresses can both reach the same defining unit. Each stable slot also records a local body index.',
        '绑定页和 Native 地址表可指向同一个定义单元。稳定槽位还记录单元内的函数体索引。',
      ],
      [
        ['Dispatch'],
        ['BindingPages', 'Addresses'],
        ['ActiveSlot', 'CodeLease'],
        ['Unit'],
      ],
      [
        ['Dispatch', 'BindingPages', 'active_funcs'],
        ['Dispatch', 'Addresses', 'addresses'],
        ['BindingPages', 'ActiveSlot', '0'],
        ['ActiveSlot', 'CodeLease', 'unit'],
        ['Addresses', 'CodeLease', 'rows'],
        ['CodeLease', 'Unit', 'Storage::Unit'],
      ],
    ),
  },
  publish: {
    title: ['Publish an image', '发布镜像'],
    exampleSource: { key: 'runtime/vm/tests/async_execution', line: 805 },
    example: [
      'The test publishes three candidates and checks the shared epoch after each. The waiting actor has not yet adopted any of them.',
      '测试连续发布三份候选版本，每次都核对共享版本号。等待中的执行实例此时尚未采用其中任何一份。',
    ],
    Flow: flow(
      [
        'Publication changes which image actors can adopt. A competing writer can publish while the backend prepares, so the final base check must happen under the lock.',
        '发布决定执行实例可以采用哪个镜像。后端准备期间其他写入者可能率先发布，因此最后一次基准检查必须在锁内完成。',
      ],
      branch(
        step(
          'runtime/vm/publication',
          76,
          'compiled().backend()',
          ['Backend to update?', '需要更新后端？'],
          [
            'If the draft has a compiled backend, take a separate snapshot and compare the exact base ID before staging.',
            '草稿有编译后端时，先另取一份快照，比对确切的基准镜像标识，再准备后端变更。',
          ],
          ['StagedProgram', 'CodeLease'],
        ),
        ['Present', '存在'],
        step(
          'runtime/vm/publication',
          82,
          'next.stage()',
          ['Stage backend changes', '准备后端切换'],
          [
            'Reject an obsolete base. When both backends exist, stage the transition outside the commit lock. Cancellation can stop preparation.',
            '基准过期时直接拒绝。新旧后端都存在时，在提交锁外准备切换。取消请求可终止准备。',
          ],
          ['CodeLease'],
        ),
        true,
        ['Skip', '跳过'],
      ),
      branch(
        step(
          'runtime/vm/publication',
          89,
          'base_image_id()',
          ['Base still current?', '基准仍是当前版本？'],
          [
            'Take the lock. Compare the candidate’s predecessor with the committed image ID, even when staging already checked an earlier snapshot.',
            '加锁后，将候选版本的基准标识与已提交的镜像标识比较。即使准备后端时核对过早先的快照，这里也要再确认。',
          ],
          ['SharedProgram', 'StagedProgram'],
        ),
        ['No', '否'],
        step(
          'runtime/vm/publication',
          90,
          'Fault::StaleImage',
          ['Reject a stale candidate', '拒绝过期候选版本'],
          [
            'Leave the current image and published epoch intact.',
            '保留当前镜像和已发布的版本号。',
          ],
          ['SharedProgram'],
        ),
        false,
        ['Yes', '是'],
      ),
      step(
        'runtime/vm/publication',
        92,
        'cancel.check()',
        ['Check cancellation', '检查取消请求'],
        [
          'A cancellation still stops the commit here. Otherwise switch the staged backend, if present, while holding the lock.',
          '此时取消仍可阻止提交。通过检查后，在锁内切换已经准备好的后端。',
        ],
        ['SharedProgram', 'CodeLease'],
      ),
      step(
        'runtime/vm/publication',
        96,
        'mem::replace()',
        ['Swap the program', '替换已提交程序'],
        [
          'Commit image and reload metadata together. Keep the previous program alive until after unlock.',
          '同时切换镜像和热更新信息，保留旧程序直到解锁。',
        ],
        ['SharedProgram', 'StagedProgram'],
      ),
      step(
        'runtime/vm/publication',
        100,
        'Ordering::Release',
        ['Announce the epoch', '发布版本号'],
        [
          'Store the new epoch before another writer can take the lock. Actors read this notification with Acquire ordering.',
          '另一位写入者取得锁之前先写入新版本号。执行实例使用 Acquire 顺序读取通知。',
        ],
        ['SharedProgram'],
      ),
      step(
        'runtime/vm/publication',
        101,
        'drop(current)',
        ['Release the lock', '解锁并完成切换'],
        [
          'Unlock, finish any backend transition and drop the previous staged program. Existing actors and leases may still hold their own references.',
          '解锁后完成后端切换，再释放原来的已提交程序。执行实例和代码租约仍可持有自己的引用。',
        ],
        ['SharedProgram', 'StagedProgram'],
      ),
    ),
    Data: data(
      [
        'SharedProgram holds one committed pair under its mutex. The atomic epoch only signals when an actor may need a fresh snapshot.',
        'SharedProgram 在锁内保存当前镜像和更新信息。原子版本号仅提示执行实例何时需要取得新快照。',
      ],
      [
        ['SharedProgram'],
        ['StagedProgram'],
        ['ProgramImage', 'LineageReloadState'],
        ['CodeLease', 'Catalog'],
      ],
      [
        ['SharedProgram', 'StagedProgram', 'publication'],
        ['StagedProgram', 'ProgramImage', 'image'],
        ['StagedProgram', 'LineageReloadState', 'reload'],
        ['ProgramImage', 'CodeLease', 'code'],
        ['LineageReloadState', 'Catalog', 'catalog'],
      ],
    ),
  },
  adopt: {
    title: ['Adopt a new image', '采用新镜像'],
    exampleSource: { key: 'runtime/vm/tests/async_execution', line: 810 },
    example: [
      'One named call skips v2 and v3. Input 5 already produces 35 in the v4 helper while the v1 task waits.',
      '一次按名称调用跳过 v2 和 v3。v1 的任务仍在等待，输入 5 已经能通过 v4 的辅助函数得到 35。',
    ],
    Flow: flow(
      [
        'An actor can skip several publications. The captured image contains all its static recipes, and the actor needs one local cell per slot.',
        '执行实例可以跳过多个已发布版本。捕获的镜像已包含全部静态变量初始化方案，执行实例为每个槽位准备一个本地状态。',
      ],
      branch(
        step(
          'runtime/vm/publication',
          46,
          'published_epoch.load()',
          ['Epoch changed?', '版本号变化？'],
          [
            'Compare the published epoch with the active image using Acquire ordering. An unchanged epoch avoids locking.',
            '以 Acquire 顺序读取已发布的版本号，与当前镜像比较。版本一致时无需加锁。',
          ],
          ['SharedProgram', 'ProgramImage'],
        ),
        ['Changed', '已变化'],
        step(
          'runtime/vm/publication',
          40,
          'snapshot()',
          ['Capture one image', '获取一份镜像'],
          [
            'Clone the committed image under the lock. It fixes the static count even if another publication follows.',
            '锁内克隆已提交镜像。即使随后又有发布，本次使用的静态变量总数也已经确定。',
          ],
          ['SharedProgram', 'ProgramImage'],
        ),
        true,
        ['Same', '相同'],
      ),
      step(
        'runtime/vm',
        527,
        'literal_collection_due()',
        ['Check literal pressure', '检查字面量回收需求'],
        [
          'When switching images, the actor may need to collect before argument decoding or task dispatch. External roots and parked tasks are already registered.',
          '切换镜像时，可能需要在参数解码或调度任务前执行垃圾回收。外部根和挂起任务已登记。',
        ],
        ['ProgramImage', 'ParkedChain'],
      ),
      step(
        'runtime/vm',
        534,
        'statics.extend()',
        ['Match the static count', '补齐静态槽位'],
        [
          'Extend cells and roots for the selected image, including on first entry with an unchanged epoch. Failure leaves the actor on its previous image.',
          '按选定镜像补齐静态槽和堆根。即使版本号相同，首次进入也要执行此步骤。失败时仍保留原来的镜像。',
        ],
        ['StaticCells', 'ProgramImage', 'Recipe'],
        'retire',
      ),
      step(
        'runtime/vm',
        535,
        'native.refresh()',
        ['Refresh backend state', '刷新后端状态'],
        [
          'Refresh this actor’s backend using the selected image and whether a new image was captured.',
          '根据选定的镜像和本次是否取得新镜像，刷新该执行实例的后端状态。',
        ],
        ['ProgramImage', 'CodeLease'],
      ),
      step(
        'runtime/vm',
        537,
        'self.active = image',
        ['Install the snapshot', '采用捕获的镜像'],
        [
          'If a new image was captured, it becomes the root for subsequent ordinary calls. Previously captured leases keep their own units.',
          '如果取得了新镜像，后续普通调用就使用它的分派根。先前捕获的租约仍保留各自的单元。',
        ],
        ['ProgramImage', 'CodeLease'],
      ),
    ),
    Data: data(
      [
        'One image determines the required number of cells. Its initializer recipes are shared. Each actor keeps independent cell states.',
        '镜像决定执行实例需要多少静态槽。各实例共享初始化方案，分别维护本地状态。',
      ],
      [
        ['SharedProgram'],
        ['StagedProgram'],
        ['ProgramImage'],
        ['StaticCells', 'Recipe'],
        ['CodeLease'],
      ],
      [
        ['SharedProgram', 'StagedProgram', 'publication'],
        ['StagedProgram', 'ProgramImage', 'image'],
        ['ProgramImage', 'StaticCells', ['size', '确定数量']],
        ['ProgramImage', 'Recipe', 'statics'],
        ['Recipe', 'CodeLease', 'lease'],
      ],
    ),
  },
  resume: {
    title: ['Restore saved frames', '恢复旧栈帧'],
    exampleSource: { key: 'runtime/vm/tests/async_execution', line: 892 },
    example: [
      'Completing the pending operand with 5 wakes the task. Its v1 continuation still adds 100 after the helper returns.',
      '等待对象以 5 完成，唤醒旧任务。辅助函数返回后，v1 的恢复代码仍加 100。',
    ],
    Flow: flow(
      [
        'Restore the saved calls and values so execution can continue at the pause. A frame from an older image still needs its saved code even if new calls now use a newer version.',
        '恢复就是把暂停时保存的调用和局部值放回执行栈。新调用可能已经用上新版，旧栈帧仍要靠保存的代码从原处接着运行。',
      ],
      step(
        'runtime/vm/parking',
        124,
        'requirements()',
        ['Count restoration needs', '计算恢复容量'],
        [
          'Count frames and maximum bank ends. Each saved lease whose Arc differs from the current root needs a separate entry.',
          '统计帧数和两组槽位的最大边界。保存的租约只要与当前根的 Arc 不同，就要另占一个条目。',
        ],
        ['ParkedChain', 'ProgramImage'],
      ),
      step(
        'runtime/vm/parking',
        128,
        'reserve_chain()',
        ['Reserve scratch', '预留执行空间'],
        [
          'Check runtime limits and reserve slots, frames and image entries before reconstructing the chain.',
          '先按运行时限制预留槽位、栈帧和镜像条目，再重建调用链。',
        ],
        ['ParkedChain'],
      ),
      step(
        'runtime/vm/parking',
        129,
        'refs.resize()',
        ['Restore the banks', '恢复两组槽位'],
        [
          'Fill reference slots with null and replay saved positions. Expose scalar storage and copy the prefix.',
          '引用区先填空值，再按绝对位置写回保存的引用。接着恢复标量区和前缀。',
        ],
        ['ParkedRef', 'ParkedChain'],
      ),
      branch(
        step(
          'runtime/vm/parking',
          137,
          'Arc::ptr_eq()',
          ['Same lease?', '同一份租约？'],
          [
            'Index zero refers to the active root. Only pointer identity permits that shortcut. A unit and a root can share an image ID.',
            '索引零表示当前分派根。只有指针相同时才能使用零。单元和分派根可能具有相同的镜像标识。',
          ],
          ['ParkedFrame', 'CodeLease'],
        ),
        ['Different', '不同'],
        step(
          'runtime/vm/parking',
          140,
          'images.push()',
          ['Keep the saved lease', '保留原租约'],
          [
            'Append the saved lease and use the resulting one-based image index.',
            '追加保存的租约，将从一开始的镜像索引写入栈帧。',
          ],
          ['CodeLease'],
        ),
        true,
      ),
      step(
        'runtime/vm/parking',
        143,
        'frames.push()',
        ['Restore the frame', '写回栈帧'],
        [
          'Push the frame with its restored image selector. Repeat in the original frame order.',
          '写回已恢复镜像索引的栈帧，按原有顺序继续恢复。',
        ],
        ['ParkedFrame'],
      ),
    ),
    Data: data(
      [
        'The saved lease selects the exact body. The current image still supplies the active dispatch root for ordinary calls.',
        '保存的租约选定原函数体，当前镜像继续提供普通调用使用的分派根。',
      ],
      [['ParkedChain'], ['ParkedRef', 'ParkedFrame'], ['ProgramImage', 'CodeLease']],
      [
        ['ParkedChain', 'ParkedRef', 'refs'],
        ['ParkedChain', 'ParkedFrame', 'frames'],
        ['ParkedFrame', 'CodeLease', 'lease'],
        ['ProgramImage', 'CodeLease', 'code'],
      ],
    ),
  },
  call: {
    title: ['Resolve an ordinary call', '解析普通调用'],
    exampleSource: { key: 'runtime/vm/tests/async_execution', line: 894 },
    example: [
      'The v4 helper returns 5 + 30 to the v1 caller. The caller still adds 100, so the result is 135.',
      'v4 的辅助函数把 5 + 30 返回给 v1 调用者。调用者仍然加 100，结果为 135。',
    ],
    Flow: flow(
      [
        'An ordinary call uses the actor’s adopted root, including when the caller resumes from an older unit. A lexical helper instead follows its caller’s exact edge.',
        '普通调用通过执行实例已采用的分派根查找目标，即使调用者刚从旧单元恢复。词法辅助函数则沿调用者保留的精确引用查找。',
      ],
      step(
        'runtime/vm/call',
        71,
        'direct_target()',
        ['Use the adopted image', '使用已采用的镜像'],
        [
          'Read the stable function slot in the current image. The caller keeps its selected lease.',
          '在当前镜像中读取稳定函数槽位，调用者仍保留先前选定的租约。',
        ],
        ['ProgramImage', 'ScriptCall'],
      ),
      step(
        'runtime/code/slots',
        120,
        'BindingPages::get()',
        ['Find the active binding', '查找活跃绑定'],
        [
          'Divide the stable slot number by 64 to select a page. The remainder selects the binding on that page.',
          '用稳定槽位编号除以 64 确定页号，余数确定页内位置。',
        ],
        ['Dispatch', 'BindingPages', 'ActiveSlot'],
      ),
      step(
        'runtime/code/lease',
        80,
        'active.unit.body()',
        ['Read the local body', '读取单元内的函数体'],
        [
          'The slot supplies both the defining unit and its local body index. A missing slot or body returns None before admission.',
          '槽位同时提供定义单元和单元内的函数体索引。找不到槽位或函数体时，在进入调用前返回 None。',
        ],
        ['ActiveSlot', 'CodeLease', 'PreparedFunc'],
      ),
      step(
        'runtime/code/lease',
        82,
        'body.native_index',
        ['Choose the frame index', '确定栈帧索引'],
        [
          'Use the Native address when present. Otherwise the active root interprets the stable slot number as its body index.',
          '有 Native 地址时就使用该地址，否则当前分派根使用稳定槽位编号作为函数体索引。',
        ],
        ['PreparedFunc', 'Addresses'],
      ),
      step(
        'runtime/vm/call',
        72,
        'Some(Self { … })',
        ['Build the direct call', '构造普通调用'],
        [
          'Borrow the prepared function with no retained lease or closure prefix. The active root owns the callee.',
          '借用已准备的函数体，无需另存租约或附加闭包前缀。当前分派根持有被调函数。',
        ],
        ['ScriptCall', 'PreparedFunc'],
      ),
      step(
        'runtime/vm/call',
        114,
        'handoff.reserve()',
        ['Reserve the child frame', '预留子帧'],
        [
          'On the general admission path, reserve the child frame with its result destination and check machine stack space.',
          '在通用调用路径中为子帧预留空间，指定返回位置并检查机器栈余量。',
        ],
        ['ScriptCall'],
      ),
      step(
        'runtime/vm/call',
        116,
        'reserved.enter()',
        ['Enter the body', '进入函数体'],
        [
          'Enter with the active root. When the helper returns, the parked caller continues under its own lease.',
          '使用当前分派根进入函数体。辅助函数返回后，调用者按自己的租约继续执行。',
        ],
        ['CodeLease', 'PreparedFunc'],
      ),
    ),
    Data: data(
      [
        'The root’s pages map ordinary slots to exact units. ScriptCall borrows the selected function for admission.',
        '分派根的绑定页把普通槽位映射到定义单元。ScriptCall 在调用准备阶段借用选定的函数体。',
      ],
      [
        ['Dispatch'],
        ['BindingPages'],
        ['ActiveSlot'],
        ['CodeLease'],
        ['PreparedFunc', 'ScriptCall'],
      ],
      [
        ['Dispatch', 'BindingPages', 'active_funcs'],
        ['BindingPages', 'ActiveSlot', '0'],
        ['ActiveSlot', 'CodeLease', 'unit'],
        ['CodeLease', 'PreparedFunc', 'body()'],
        ['ScriptCall', 'PreparedFunc', 'body'],
      ],
    ),
  },
  retire: {
    title: ['Extend static cells safely', '安全扩展静态槽位'],
    parent: 'adopt',
    exampleSource: { key: 'runtime/vm/publication', line: 190 },
    example: [
      'Reservation fails and the actor stays on A. A later attempt captures B. Even though C is published meanwhile, the actor adopts B with one slot. It gets C’s second slot on a later retry.',
      '预留失败时执行实例仍使用 A。重试捕获 B 后，即使 C 已先发布，本次也只采用具有一个槽位的 B。之后再次重试才补齐 C 的第二个槽位。',
    ],
    Flow: flow(
      [
        'Shared recipes survive through the current image. Each actor extends its existing cells and heap roots together without replaying skipped updates.',
        '当前镜像保留共享初始化方案。执行实例同时扩展已有静态槽和堆根，无需逐次重放跳过的更新。',
      ],
      branch(
        step(
          'runtime/vm/statics',
          80,
          'checked_sub()',
          ['Find missing cells', '计算缺少的槽位'],
          [
            'Subtract the current length from the captured count. Shrinking the prefix signals StaleImage.',
            '从捕获的槽位总数中减去当前数量。若数量减少则返回 StaleImage。',
          ],
          ['StaticCells', 'ProgramImage'],
        ),
        ['None', '无需新增'],
        step(
          'runtime/vm/statics',
          82,
          'Ok(())',
          ['Keep existing cells', '沿用已有槽位'],
          [
            'Return without allocation when all required slots exist.',
            '所有槽位都已存在时，无需分配即可返回。',
          ],
          ['StaticCells'],
        ),
        false,
        ['Extend', '扩展'],
      ),
      step(
        'runtime/vm/statics',
        85,
        'try_reserve()',
        ['Reserve cells', '预留本地槽位'],
        [
          'Reserve room without changing the visible cell count.',
          '先预留空间，保持可见槽位数量不变。',
        ],
        ['StaticCells'],
      ),
      step(
        'runtime/vm/statics',
        91,
        'reserve_static_roots()',
        ['Reserve matching roots', '预留对应堆根'],
        [
          'Reserve the matching root bank. An allocation failure still leaves both logical lengths unchanged.',
          '为对应的堆根预留空间。即使此时分配失败，两组记录的有效长度也都不会改变。',
        ],
        ['StaticCells'],
      ),
      step(
        'runtime/vm/statics',
        92,
        'resize_with()',
        ['Append cold cells', '追加未初始化的槽位'],
        [
          'Create cold cells and commit the corresponding roots without calling script or allocating in between. Existing values and failures survive.',
          '追加未初始化的槽位并提交相应堆根，两个动作之间不会运行脚本或分配内存。原有的值和失败状态保持不变。',
        ],
        ['StaticCells'],
      ),
      step(
        'runtime/vm/statics',
        166,
        'static_recipe()',
        ['On first access', '首次访问时读取方案'],
        [
          'Later, the first access to a cold cell uses the initializer selected by its recipe. Adoption itself does not run the initializer.',
          '之后首次访问未初始化的槽位时，再根据初始化方案选取代码。采用镜像时不会运行初始化器。',
        ],
        ['Recipe', 'CodeLease', 'ProgramImage'],
      ),
    ),
    Data: data(
      [
        'The actor owns the cells. The image supplies an initializer lease and body index for each stable slot.',
        '静态槽位由执行实例持有。镜像为每个稳定槽位提供初始化器租约和函数体索引。',
      ],
      [
        ['ProgramImage'],
        ['StaticCells', 'Recipe'],
        ['CodeLease'],
      ],
      [
        ['ProgramImage', 'StaticCells', 'static_count()'],
        ['ProgramImage', 'Recipe', 'statics'],
        ['Recipe', 'CodeLease', 'lease'],
      ],
    ),
  },
}
