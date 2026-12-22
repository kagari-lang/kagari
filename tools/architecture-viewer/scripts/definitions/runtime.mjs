export const runtime = {
  Descriptors: {
    caption: ['Shared type metadata', '共享类型元数据'],
    fields: {
      image_id: [
        'Unique identity of the image supplying these descriptors.',
        '提供这些描述符的镜像的唯一标识。',
      ],
      lineage_id: [
        'Identifies the installation shared by compatible versions.',
        '标识兼容版本共同所属的安装实例。',
      ],
      epoch: ['Publication version within this installation.', '当前安装实例内的发布版本号。'],
      aggregates: [
        'Contracts describing aggregate values owned by this version.',
        '描述本版本聚合值的契约。',
      ],
      storage_layouts: [
        'Packed enum domains and scalar product layouts.',
        '紧凑枚举取值域和标量值记录的布局。',
      ],
      dto_schemas: [
        'Shared schemas used to convert values across the DTO boundary.',
        '跨 DTO 边界转换数据时共享的结构定义。',
      ],
      collections: ['Shared bindings for the installed collection types.', '已安装集合类型共用的绑定。'],
    },
  },
  CodeLease: {
    caption: ['Executable lifetime', '可执行代码的生命周期'],
    fields: {
      descriptors: [
        'Shared identity and layout metadata retained with the code.',
        '随代码一同保留的共享标识和布局信息。',
      ],
      storage: [
        'An active dispatch root, a defining unit or a reused unit with a newer selection.',
        '当前分派根、定义代码的单元，或在新版本中再次选中的既有单元。',
      ],
    },
  },
  Storage: {
    caption: ['Code ownership mode', '代码持有方式'],
    fields: {
      Root: ['Owns the directory that resolves ordinary calls.', '持有解析普通调用的分派目录。'],
      Unit: [
        'Owns prepared bodies and the exact targets they depend on.',
        '持有已准备的函数体及其依赖的特定版本目标。',
      ],
      Selected: [
        'Keeps the defining unit directly while the lease carries the selecting image’s descriptors.',
        '直接保留定义代码的单元。外层租约携带选择该单元时的镜像描述符。',
      ],
    },
  },
  Dispatch: {
    caption: ['Active call targets', '当前调用目标'],
    fields: {
      addresses: [
        'Optional map from Native body addresses to their units and local indices.',
        '可选的 Native 函数体地址表，按地址查找所属单元和单元内索引。',
      ],
      active_funcs: [
        'Resolve each stable function slot to the implementation this image selects.',
        '将稳定函数槽位映射到此镜像选定的实现。',
      ],
      compiled: [
        'Execution backend and compiled code for this root.',
        '此分派根使用的执行后端及编译产物。',
      ],
      closure_tags: ['Optional dispatch tags for generated closures.', '用于分派生成闭包的可选标签表。'],
    },
  },
  BindingPages: {
    caption: ['Paged function slots', '分页函数槽位'],
    fields: {
      0: [
        'Shares pages of up to 64 bindings. A draft copies a shared page when it first edits it.',
        '每页最多保存 64 条绑定。草稿首次修改某个共享页面时才复制该页。',
      ],
    },
  },
  Addresses: {
    caption: ['Native body addresses', 'Native 函数体地址表'],
    fields: {
      rows: [
        'Occupied addresses record a defining unit and a body index local to it.',
        '已用地址记录定义代码的单元及单元内的函数体索引。',
      ],
      free: ['Vacant address indices available for reuse.', '可供重新分配的空闲地址索引。'],
    },
  },
  ActiveSlot: {
    caption: ['Stable slot binding', '稳定槽位绑定'],
    fields: {
      labels: ['Optional names of the function and its parameters.', '可选的函数名和参数名。'],
      unit: ['Lease on the unit that defines this implementation.', '保留该实现所属单元的代码租约。'],
      body: ['Index of the implementation inside its unit.', '实现所在单元内的函数体索引。'],
      uniform_transport: [
        'Whether callers can rely on one physical calling convention.',
        '调用者能否依赖统一的物理调用约定。',
      ],
      named_callable: [
        'Records that a surviving named function value can call this slot.',
        '标识仍然存活的具名函数值能否通过此槽位调用。',
      ],
      introduced_in: [
        'Identity of the introducing image, distinguishing competing drafts that reuse a slot.',
        '首次引入该槽位的镜像标识，用于区分复用同一槽位的并发草稿。',
      ],
    },
  },
  ProgramImage: {
    caption: ['Installed program view', '已安装的程序视图'],
    fields: {
      overflow: ['Arithmetic overflow policy for this image.', '此镜像的算术溢出策略。'],
      code: ['Shared dispatch root consulted by ordinary calls.', '普通调用查询的共享分派根。'],
      literals: [
        'Backing storage for string literals referenced by heap values.',
        '为堆中引用的字符串字面量提供底层存储。',
      ],
      interfaces: ['Linked interface views and dispatch tables.', '链接后的接口视图及分派表。'],
      statics: ['Static bindings in stable slot order.', '按稳定槽位顺序排列的静态变量绑定。'],
      host: ['Installed Host interfaces and access bindings.', '已安装的 Host 接口及访问绑定。'],
      natives: ['Installed Native call targets for this image.', '此镜像已安装的 Native 调用目标。'],
      entry: ['Optional function slot used for program entry.', '可选的程序入口函数槽位。'],
    },
  },
  Catalog: {
    caption: ['Installation metadata', '安装信息目录'],
    fields: {
      Installed: [
        'Verified directory shared by patch admission, reflection and slot lookup.',
        '补丁验证、反射和槽位查询共用的已验证目录。',
      ],
      Fixed: [
        'Keeps exports, function slots and interface views for an installation that cannot accept patches.',
        '仅供执行的安装实例保留导出信息、函数槽位和接口视图，无法接收补丁。',
      ],
    },
  },
  LineageReloadState: {
    caption: ['Update metadata', '热更新元数据'],
    fields: {
      root: ['Root module identity used for successor checks.', '检查后续版本时使用的根模块标识。'],
      catalog: [
        'Lookup metadata for this installation. Only an installed directory can verify patches.',
        '当前安装实例的查询信息。验证补丁需要已安装的更新目录。',
      ],
      iterations: [
        'Installed pairs of stable slots for recognizing fixed iteration protocols.',
        '按稳定槽位记录已安装的函数对，用于识别固定的迭代协议。',
      ],
      static_slots: ['Stable slot assignments for static variables.', '静态变量的稳定槽位分配。'],
      interface_slots: [
        'Stable indices for interface dispatch across reloads.',
        '热更新前后保持稳定的接口分派索引。',
      ],
      native_slots: ['Stable slot assignments for Native targets.', 'Native 调用目标的稳定槽位分配。'],
      native_bindings: [
        'Shared Native provider bindings when installed.',
        '安装后共享的 Native 提供方绑定。',
      ],
      jit: ['JIT preparation settings to apply to the successor.', '准备后续版本时使用的 JIT 配置。'],
    },
  },
  StagedProgram: {
    caption: ['Image and reload facts', '镜像与更新依据'],
    fields: {
      base_image_id: [
        'Expected predecessor at commit time. Absent for a fresh installation.',
        '提交时预期的前一个镜像标识。首次安装时为空。',
      ],
      image: ['Executable view published for actors to adopt.', '发布后供执行实例采用的可执行镜像。'],
      reload: [
        'Compatibility metadata committed alongside the image.',
        '与镜像一起提交的兼容性元数据。',
      ],
    },
  },
  PreparedFunc: {
    caption: ['Linked function body', '已链接的函数体'],
    fields: {
      native_index: [
        'Optional address used to enter this body through the Native directory.',
        '经 Native 地址表进入此函数体时使用的可选地址。',
      ],
      machine: [
        'Shared machine-code body installed at most once for this definition.',
        '此定义对应的共享机器码函数体，最多安装一次。',
      ],
      values: ['Optional VM placements for multi-component values.', '多组件值在 VM 中的可选存储布局。'],
      local_refs: [
        'Local reference slot count before the outgoing window.',
        '传出参数窗口之前的局部引用槽位数。',
      ],
      local_roots: [
        'Optional maps of live local references used during GC.',
        'GC 使用的可选局部引用活跃图。',
      ],
      local_scalars: [
        'Local scalar span in the prepared frame.',
        '准备好的栈帧中局部标量占用的槽位数。',
      ],
      bank_extents: [
        'Reference and scalar spans including outgoing argument storage.',
        '两组槽位的总长度，均含传出参数空间。',
      ],
      vm_extents: [
        'Full VM spans including component locations and staging.',
        'VM 实际所需的两组槽位长度，含组件存储和暂存区。',
      ],
      ref_param_count: [
        'Reference parameter count for placing incoming arguments.',
        '放置传入实参时使用的引用参数数量。',
      ],
      scalar_param_count: [
        'Scalar parameter count for placing incoming arguments.',
        '放置传入实参时使用的标量参数数量。',
      ],
      boundary: [
        'Optional transfer layouts for Native entry and callbacks.',
        'Native 入口与回调可用的参数和结果传递布局。',
      ],
      closure_captures: [
        'Hidden reference and scalar prefixes. Some also identifies zero-capture closures.',
        '隐藏的引用和标量捕获前缀。零捕获闭包也用 Some 标识。',
      ],
      closure_tag: [
        'Keeps the closure dispatch identity live with its defining unit.',
        '在定义单元存活期间保留闭包的分派标识。',
      ],
      signature: ['Callable parameter and return types.', '可调用对象的参数类型与返回类型。'],
      symbols: [
        'Method version and instruction origins used to report locations.',
        '报告源码位置时使用的方法版本与指令来源。',
      ],
      entry_pc: [
        'First executable record in the prepared instruction sequence.',
        '准备后的指令序列中首条可执行记录的位置。',
      ],
      is_async: [
        'True for a body that resumes an asynchronous operation.',
        '此函数体是否负责恢复异步执行。',
      ],
      overflow: [
        'Policy that also applies when this body is retained or inlined.',
        '保留或内联此函数体后仍适用的溢出策略。',
      ],
      projection: [
        'Prepared control and instruction records for execution.',
        '执行所需的控制流和指令记录。',
      ],
      aggregate_sites: [
        'Layout information for operations on aggregate values.',
        '聚合值操作所需的布局信息。',
      ],
      numeric_sites: [
        'Prepared scalar operations for numeric instruction sites.',
        '为数值指令准备的标量操作。',
      ],
      hash_plans: ['Optional hashing plan for each source slot.', '各源槽位可选的哈希计算方案。'],
      structural_debug: [
        'Source slots and types used for structural Debug formatting.',
        '结构化 Debug 格式化所需的源槽位和类型。',
      ],
      storage_sites: [
        'Specialized storage records sorted by local slot.',
        '按局部槽位排序的特殊存储记录。',
      ],
      closure_sites: [
        'Closure receiver types and known targets by slot.',
        '按槽位记录的闭包接收者类型和已知调用目标。',
      ],
      interface_calls: [
        'Resolved metadata for interface calls in this body.',
        '本函数体内接口调用已解析的元数据。',
      ],
      interface_views: ['Interface view IDs needed by local operands.', '局部操作数所需的接口视图 ID。'],
      constants: ['Module constants shared with this body.', '本函数体与所属模块共享的常量。'],
      debug_locals: [
        'Named Watch locations and their valid ranges.',
        '具名 Watch 变量的存储位置和有效区间。',
      ],
      debug_local_types: [
        'Optional Watch type for each debug local.',
        '各调试局部变量对应的可选 Watch 类型。',
      ],
      host_fields: [
        'Installed Host field accesses used by this body.',
        '本函数体使用的已安装 Host 字段访问绑定。',
      ],
    },
  },
  Unit: {
    caption: ['Defining code unit', '代码定义单元'],
    fields: {
      local: [
        'Body indices and prepared functions that share this lifetime.',
        '生命周期相同的函数体索引及对应的已准备函数。',
      ],
      on_release: [
        'Test-only hook invoked when the unit is released.',
        '单元释放时触发的钩子，仅用于测试。',
      ],
      children: [
        'Outgoing references retaining exact targets in other units.',
        '指向其他单元并保留其中指定调用目标的引用。',
      ],
    },
  },
  ParkedChain: {
    caption: ['Suspended call stack', '已挂起的调用栈'],
    fields: {
      frames: [
        'Saved call frames with their selected code leases.',
        '保存的调用帧和各自选定的代码租约。',
      ],
      refs: [
        'Reference values and their original positions for restoration.',
        '恢复时要放回原槽位的引用值及其位置。',
      ],
      scalars: [
        'Copied scalar prefix needed to rebuild the stack.',
        '重建调用栈所需的标量槽位前缀副本。',
      ],
      max_ends: [
        'Largest bank ends across the chain for reserving scratch space.',
        '调用链中两组槽位各自的最大末端，用于预留恢复空间。',
      ],
      top_ends: [
        'Bank ends of the top frame after the chain is restored.',
        '恢复调用链后栈顶帧的两组槽位末端。',
      ],
      _refs: [
        'Optional GC root keeping the saved references alive.',
        '使已保存引用保持存活的可选 GC 根。',
      ],
      _awaited: [
        'Independent GC root for the pending Await operand.',
        '单独保护等待中的 Await 操作数的 GC 根。',
      ],
    },
  },
  ParkedRef: {
    caption: ['Saved reference', '保存的引用'],
    fields: {
      index: ['Absolute position in the reference bank on restore.', '恢复时在引用槽组中的绝对位置。'],
      slot: ['Non-null GC reference saved from that position.', '从该位置保存的非空 GC 引用。'],
      watch_only: [
        'Only Watch needs this edge. An inaccessible value can be omitted.',
        '仅 Watch 需要的引用。不可访问时允许省略。',
      ],
    },
  },
  ParkedFrame: {
    caption: ['Suspended frame', '挂起的栈帧'],
    fields: {
      frame: [
        'Saved position, bank bases and return destination for resumption.',
        '恢复执行所需的指令位置、槽位组基址和返回目标。',
      ],
      lease: ['Keeps the exact body selected before suspension alive.', '保留挂起前选定的确切函数体。'],
    },
  },
  SharedProgram: {
    caption: ['Publication coordinator', '共享发布入口'],
    fields: {
      published_epoch: [
        'Atomic version checked by actors before taking the lock.',
        '执行实例在加锁前读取的原子版本号。',
      ],
      publication: [
        'Lock protecting the committed image and its matching reload metadata.',
        '保护当前已提交镜像及其配套热更新信息的互斥锁。',
      ],
    },
  },
  StaticCells: {
    caption: ['Actor-local static state', '执行实例的静态变量状态'],
    fields: {
      cells: [
        'One state per stable slot. A ready reference lives in the corresponding heap root.',
        '每个稳定槽位记录一份状态。初始化完成的引用保存在对应的堆根中。',
      ],
      fail_root_reserve: [
        'Test-only switch that simulates failure before reserving static roots.',
        '仅用于测试，在预留静态根之前模拟分配失败。',
      ],
    },
  },
  Recipe: {
    caption: ['Static initializer selection', '静态变量初始化器选择'],
    fields: {
      lease: [
        'Retains the initializer selected for the slot across versions and actors.',
        '跨版本、跨执行实例保留该槽位选定的初始化代码。',
      ],
      body: ['Initializer index within this lease.', '初始化函数在该租约中的函数体索引。'],
    },
  },
  ScriptCall: {
    caption: ['Selected script call', '选定的脚本调用'],
    fields: {
      index: [
        'Body index interpreted in the selected code lease.',
        '在选定的代码租约内解释的函数体索引。',
      ],
      body: ['Borrowed prepared function for this invocation.', '本次调用借用的已准备函数体。'],
      retained: [
        'Optional lease for a retained target. Ordinary calls use the adopted image.',
        '保留目标可用的代码租约。普通调用使用已采用的镜像。',
      ],
      prefix: [
        'Implicit captures or interface receiver preceding user arguments.',
        '位于用户实参之前的隐式捕获值或接口接收者。',
      ],
    },
  },
}
