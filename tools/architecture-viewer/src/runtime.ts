import { terms } from './terms'
import { action, at, graph, typeNode, type Chapter } from './model'

const park = action(
  'park',
  ['Park the frame', '挂起栈帧'],
  'ParkedChain::capture()',
  'Snowflake',
  'blue',
  'runtime/vm/parking',
  49,
  [
    'Save the suspended frames, selected leases, scalar prefix and required references. The pending operand has its own root. This example follows VM code.',
    '保存挂起的栈帧、选定的代码租约、标量槽前缀和必需引用。等待中的操作数有独立的根。本例展示 VM 执行路径。',
  ],
  'ParkedChain',
  'ParkedFrame',
  'CodeLease',
)
const prepare = action(
  'prepare',
  ['Prepare successor', '准备新版本'],
  'StagedProgram::prepare_change()',
  'Workflow',
  'purple',
  'runtime/code/patch',
  79,
  [
    'Verify the compiler’s patch against the captured installation directory. Link changes into a private candidate that shares unaffected bindings with its base.',
    '根据捕获的安装目录验证编译器产生的补丁。把变更链接到私有候选版本，未受影响的绑定继续与基准版本共享。',
  ],
  'Catalog',
  'StagedProgram',
  'LineageReloadState',
  'ProgramImage',
)
const publish = action(
  'publish',
  ['Publish image', '发布镜像'],
  'SharedProgram::publish_checked()',
  'GitMerge',
  'purple',
  'runtime/vm/publication',
  70,
  [
    'Stage any backend change, check the exact predecessor under the lock and reject a stale candidate. Replace the committed program and announce its epoch before unlocking.',
    '如需切换后端，先做好准备。在锁内核对基准镜像，拒绝过期的候选版本。替换已提交的程序并发布版本号，随后解锁。',
  ],
  'SharedProgram',
  'StagedProgram',
  'ProgramImage',
)
const adopt = action(
  'adopt',
  ['Adopt image', '采用新镜像'],
  'Vm::adopt()',
  'RefreshCw',
  'orange',
  'runtime/vm',
  518,
  [
    'An actor checks the published epoch. When it differs, the actor captures one image and prepares its own static cells and heap roots before switching.',
    '执行实例检查已发布的版本号。若版本不同，就获取一份镜像，先补齐本实例的静态变量槽与堆根，再切换到该镜像。',
  ],
  'StaticCells',
  'ProgramImage',
  'Recipe',
)
const resume = action(
  'resume',
  ['Restore frames', '恢复栈帧'],
  'ParkedChain::restore()',
  'CirclePlay',
  'teal',
  'runtime/vm/parking',
  122,
  [
    'Restore the saved slots and frames. Keep each lease distinct from the active root whenever the Arc pointers differ, even within the same version.',
    '还原保存的槽位和栈帧。即使版本号相同，只要租约与当前根的 Arc 指针不同，也要单独保留该租约。',
  ],
  'ParkedFrame',
  'ParkedChain',
  'CodeLease',
)
const direct = action(
  'call',
  ['Call current helper', '调用当前辅助函数'],
  'ScriptCall::direct()',
  'ArrowRightLeft',
  'blue',
  'runtime/vm/call',
  70,
  [
    'An ordinary inner call resolves its slot through the adopted image. The old caller can execute a newer helper without changing its own body.',
    '普通内部调用通过已采用的镜像解析函数槽位。旧版调用者保持自身函数体不变，仍可执行新版辅助函数。',
  ],
  'ScriptCall',
  'ProgramImage',
  'ActiveSlot',
  'Dispatch',
)
const image = typeNode(
  'ProgramImage',
  [
    'The actor sees an immutable dispatch and storage view. Heap objects and retained code can outlive this view.',
    '每个执行实例看到一份不可变的分派和存储视图。堆对象和保留的代码可以比这份视图存活更久。',
  ],
  'FileBox',
  'blue',
  'CodeLease',
)
const lease = typeNode(
  'CodeLease',
  [
    'A root resolves ordinary calls. A captured lease retains the defining unit, pairing it with the selecting image’s descriptors when that image reuses an older definition.',
    '分派根负责解析普通调用。捕获的租约保留定义单元。如果新镜像复用了旧定义，租约还要记住选择该定义时的镜像描述符。',
  ],
  'LockKeyhole',
  'purple',
  'Storage',
  'Descriptors',
)
const frame = typeNode(
  'ParkedFrame',
  [
    'A saved frame has a unit-local body index. Its lease supplies the exact code needed to interpret that index.',
    '挂起帧保存单元内的函数体索引。租约保留对应的代码单元，确保恢复时能正确解释该索引。',
  ],
  'Snowflake',
  'blue',
  'CodeLease',
)
const dispatch = typeNode(
  'Dispatch',
  [
    'Ordinary calls resolve stable slots through shared pages. A Native directory can also resolve an address to its defining unit and local index.',
    '普通调用通过共享页面查找稳定槽位。Native 地址表还可以把地址解析为定义单元及单元内的索引。',
  ],
  'GitFork',
  'teal',
  'BindingPages',
  'ActiveSlot',
  'Addresses',
)
const unit = typeNode(
  'Unit',
  [
    'Each directed cycle of exact references has one lifetime. Its outgoing references retain the required child units.',
    '精确引用形成的环共享生命周期。向外的引用使必需的子单元保持存活。',
  ],
  'Boxes',
  'orange',
  'PreparedFunc',
)
const staged = typeNode(
  'StagedProgram',
  [
    'A linked image and its reload facts move into the current publication together. A candidate identifies its exact predecessor.',
    '已链接镜像与对应的更新依据一起发布。候选版本记录它所基于的确切前一个镜像。',
  ],
  'Package',
  'purple',
  'LineageReloadState',
)
const publication = typeNode(
  'SharedProgram',
  [
    'A mutex protects one committed program. An atomic epoch lets actors skip the lock while their image remains current.',
    '互斥锁保护已提交的程序。执行实例可先读取原子版本号，版本一致时无需加锁。',
  ],
  'GitMerge',
  'purple',
  'StagedProgram',
)

export const runtime: Chapter = {
  id: 'runtime',
  title: terms.reload.label,
  color: 'teal',
  icon: 'RefreshCw',
  about: [
    'Trace publication, actor adoption and the exact VM code retained by a suspended Future.',
    '了解新版本如何发布、执行实例如何切换镜像，以及挂起的 Future 如何保留选定的 VM 代码。',
  ],
  views: {
    Flow: graph(
      [
        'A parked task spans three publications in the linked test. The actor adopts once before resuming.',
        '示例测试中，任务挂起期间经历三次发布。执行实例在恢复任务前只切换一次镜像。',
      ],
      [
        at(park, -162, 0),
        at(prepare, 162, 0),
        at(publish, 162, 1),
        at(adopt, 162, 2),
        at(resume, -162, 3),
        at(direct, 0, 4),
      ],
      [
        ['prepare', 'publish', ['Candidate', '候选版本']],
        ['publish', 'adopt', ['New epoch', '新版本号']],
        ['park', 'resume', ['Retained frame', '保留的栈帧'], 'dash'],
        ['adopt', 'resume', ['On wake', '唤醒时']],
        ['resume', 'call', ['Ordinary call', '普通调用']],
      ],
    ),
    Data: graph(
      [
        'Publication shares one image and its reload metadata. Each actor owns its own static cells and sizes them from the captured image.',
        '发布时共享镜像和对应的热更新信息。各执行实例根据自己捕获的镜像确定本地静态变量的槽位数。',
      ],
      [
        at({ ...publication, id: 'Publication' }, 0, 0),
        at(staged, -165, 1),
        at(
          {
            ...typeNode(
              'StaticCells',
              [
                'An actor extends its cells to the selected image’s static count. A new slot starts cold and uses the image’s recipe on first access.',
                '执行实例按选定镜像的静态变量总数补齐槽位。新槽处于未初始化状态，首次访问时使用镜像中的初始化方案。',
              ],
              'PackageCheck',
              'orange',
              'Recipe',
            ),
            id: 'Adoption',
          },
          165,
          1,
        ),
        at(
          typeNode(
            'LineageReloadState',
            [
              'The installation directory, stable slot maps and Native bindings used to prepare later patches.',
              '准备后续补丁所需的安装目录、稳定槽位映射和 Native 绑定。',
            ],
            'Database',
          ),
          -165,
          2,
        ),
        at(image, 165, 2),
        at(lease, 165, 3),
        at(dispatch, -165, 3),
      ],
      [
        ['Publication', 'StagedProgram', 'publication'],
        ['StagedProgram', 'LineageReloadState', 'reload'],
        ['StagedProgram', 'ProgramImage', 'image', 'elbow'],
        ['ProgramImage', 'Adoption', ['Static count', '静态槽位数'], 'dash'],
        ['ProgramImage', 'CodeLease', 'code'],
        ['CodeLease', 'Dispatch', 'Root'],
      ],
    ),
    Ownership: graph(
      [
        'VM after adoption. The parked frame retains an old unit while ordinary calls use the active root.',
        '切换版本后的 VM。挂起的栈帧保留旧代码单元，普通调用则使用当前分派根。',
      ],
      [
        at(
          typeNode(
            'ParkedChain',
            [
              'A suspended chain owns its saved frames, scalar slots, reference records and root handles.',
              '挂起的调用链持有保存的栈帧、标量槽、引用记录和根句柄。',
            ],
            'Layers3',
          ),
          -168,
          0,
        ),
        at(image, 168, 0),
        at(frame, -168, 1),
        at({ ...lease, version: 'v4', caption: ['Dispatch root · v4', '分派根 · v4'] }, 168, 1),
        at(
          { ...lease, id: 'saved', version: 'v1', caption: ['Selected unit · v1', '选定单元 · v1'] },
          -168,
          2,
        ),
        at(dispatch, 168, 2),
        at(unit, -168, 3),
        at(
          {
            ...typeNode(
              'BindingPages',
              [
                'Each page holds up to 64 stable slots. A patch updates the affected bindings and shares untouched pages with its base.',
                '每页最多容纳 64 个稳定槽位。补丁只更新受影响的绑定，未修改的页面继续与基准版本共享。',
              ],
              'Database',
              'teal',
              'ActiveSlot',
            ),
            id: 'BodyTable',
          },
          168,
          3,
        ),
      ],
      [
        ['ParkedChain', 'ParkedFrame', terms.owns.label],
        ['ProgramImage', 'CodeLease', 'Arc'],
        ['ParkedFrame', 'saved', 'Arc'],
        ['CodeLease', 'Dispatch', 'Storage::Root'],
        ['saved', 'Unit', 'Storage::Unit'],
        ['Dispatch', 'BodyTable', 'active_funcs'],
      ],
    ),
  },
  scenario: ['Resume after reload', '热更新后恢复执行'],
  test: { key: 'runtime/vm/tests/async_execution', line: 732 },
  steps: [
    [
      'park',
      [
        'An actor starts delayed in v1 and reaches a pending await. The old resume body adds 100.',
        '执行实例在 v1 启动 delayed，随后在 await 处挂起。旧版恢复代码会将结果加 100。',
      ],
    ],
    [
      'prepare',
      [
        'Each replacement changes the helper and the resume expression. The last candidate adds 30 in the helper and 300 in its own resume body.',
        '每次替换都修改辅助函数和恢复表达式。最后一个候选版本的辅助函数加 30，恢复代码加 300。',
      ],
    ],
    [
      'publish',
      [
        'Publish v2, v3 and v4 while the first task is still waiting.',
        '第一个任务仍在等待时，依次发布 v2、v3 和 v4。',
      ],
    ],
    [
      'adopt',
      [
        'A named call adopts v4, skipping two publications. The old dispatch and old helper are released, but the v1 resume unit is still live.',
        '一次按名称调用使执行实例跳过两个版本，直接采用 v4。旧分派表和旧辅助函数被释放，v1 的恢复单元仍然存活。',
      ],
    ],
    [
      'resume',
      [
        'Completing the pending operand with 5 wakes the old frame. Its continuation still adds 100.',
        '等待的操作返回 5，唤醒旧栈帧。原先选定的恢复代码仍然加 100。',
      ],
    ],
    [
      'call',
      [
        'The v4 helper adds 30. The test asserts 5 + 30 + 100 = 135 for the parked task.',
        'v4 的辅助函数加 30。测试断言挂起任务的结果是 5 + 30 + 100 = 135。',
      ],
    ],
  ],
}
