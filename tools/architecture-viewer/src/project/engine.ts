import type { Profiles } from './schema'

export const engine: Profiles = {
  'kagari-compiler': {
    name: ['Program lowering', '程序编译与字节码生成'],
    purpose: [
      'Turn checked source modules into a complete Compact program or a patch for one installation.',
      '把已通过语义检查的源码模块编译成完整的 Compact 程序，或面向指定安装版本的补丁。',
    ],
    input: 'CheckedCompilation, SourceChanges',
    output: 'CompactProgram, Patch',
    steps: [
      [
        ['Collect concrete requests', '收集具体实例'],
        [
          'Start with exports and queue the concrete layouts and function instances they require.',
          '从导出项出发，把所需的具体类型布局和函数实例加入队列，继续收集它们引用的定义。',
        ],
      ],
      [
        ['Build checked MIR', '生成并验证中间表示'],
        [
          'Lower the requested bodies into MIR and let the middle end verify and optimize them under the selected arithmetic policy.',
          '把收集到的函数体转换成中间表示，交给中端按程序选定的算术规则进行验证和优化。',
        ],
      ],
      [
        ['Emit Compact', '发射字节码'],
        [
          'Encode the verified bodies and resolve references within the program or against the installed directory for a patch.',
          '将验证后的函数体编码成指令，完整程序在内部解析引用，补丁则还要对照已安装的目录。',
        ],
      ],
    ],
    example: [
      'emit_patch encodes just the supplied changes and records references to installed definitions for independent verification.',
      'emit_patch 只编码本次提交的变更，并记录对已安装定义的引用，留给补丁验证器独立核对。',
    ],
    source: 'crates/kagari-compiler/src/bytecode/compact_emit.rs:110',
    links: [
      [
        'kagari-sema',
        [
          'Receives checked modules and source changes from semantic analysis.',
          '从语义分析接收已检查的模块和源码变更。',
        ],
      ],
      [
        'kagari-mir',
        [
          'Sends concrete bodies to MIR and receives verified program facts.',
          '向中端提交具体函数体，取回经过验证的程序信息。',
        ],
      ],
      [
        'kagari-bytecode',
        [
          'Supplies a Compact program or patch to the bytecode verifier.',
          '将完整程序或补丁交给字节码验证器。',
        ],
      ],
    ],
  },
  'kagari-mir': {
    name: ['MIR verification and optimization', '中间表示验证与优化'],
    purpose: [
      'Check concrete functions and simplify their control flow while preserving observable effects.',
      '检查具体函数的中间表示，在保留可观察副作用的前提下简化控制流。',
    ],
    input: 'MirProgram, PassOptions',
    output: 'VerifiedMirProgram',
    steps: [
      [
        ['Check function bodies', '检查函数体'],
        [
          'Verify frame slots, operand types and where each value is defined before it can be used.',
          '核对栈帧槽位和指令操作数的类型，沿控制流检查每个值在被读取之前是否已有定义。',
        ],
      ],
      [
        ['Simplify control flow', '简化控制流'],
        [
          'Fold constants and propagate copies when optimization is enabled. Release mode also simplifies loops and memory accesses.',
          '启用优化时折叠常量并传播复制结果，发布模式还会优化循环和内存访问，保留有副作用的操作。',
        ],
      ],
      [
        ['Verify the result', '验证最终结果'],
        [
          'After the passes finish, validate the resulting module and combine verified modules into a program for emission.',
          '优化结束后重新验证最终模块，再把通过检查的模块组合成程序，交给编译器发射字节码。',
        ],
      ],
    ],
    example: [
      'With OptLevel::None, optimize_with returns the checked module immediately. An enabled pass sequence verifies its output before returning.',
      '选择 OptLevel::None 时，optimize_with 直接返回原有的已验证模块。启用优化时，它会在返回前验证处理结果。',
    ],
    source: 'crates/kagari-mir/src/passes.rs:101',
    links: [
      [
        'kagari-compiler',
        [
          'Receives lowered bodies from the compiler and returns verified MIR.',
          '从编译器接收转换后的函数体，向其返回已验证的中间表示。',
        ],
      ],
      [
        'kagari-exec',
        [
          'Uses executable declaration identities to check linked signatures.',
          '引用执行契约中的声明标识，核对链接后的函数签名。',
        ],
      ],
    ],
  },
  'kagari-exec': {
    name: ['Executable contracts', '执行契约'],
    purpose: [
      'Define the identities, layouts and calling conventions shared by bytecode, native backends and the runtime.',
      '为字节码、原生后端和运行时定义统一的标识、数据布局与调用约定。',
    ],
    input: 'ModuleIdentity, Ty',
    output: 'ExecutableModule, JitBody, JitVmCtx',
    parallel: true,
    steps: [
      [
        ['Describe declarations', '描述可执行声明'],
        [
          'Give modules, exports and callable signatures a common representation that consumers can read without source analysis.',
          '用统一的结构描述模块、导出项和可调用函数的签名，让执行层无需访问源码也能读取这些声明。',
        ],
      ],
      [
        ['Describe native values', '描述原生值布局'],
        [
          'Record scalar and reference homes, block arguments and call operands so both backends agree on where each value lives.',
          '记录标量和引用各自的存放位置，以及基本块参数和调用操作数，让两个后端理解同一份函数表示。',
        ],
      ],
      [
        ['Define the entry ABI', '约定机器码入口'],
        [
          'Specify how generated code receives a context and arguments, writes the result and reports a fault location.',
          '规定生成的机器码如何接收上下文与实参、写回结果，并在失败时向运行时报告故障位置。',
        ],
      ],
    ],
    example: [
      'JitTrap::Overflow.status(7) packs the trap kind and word offset into one status. from_status recovers both fields.',
      'JitTrap::Overflow.status(7) 将溢出类型和指令字偏移 7 编进同一个状态值，from_status 可以还原这两个字段。',
    ],
    source: 'crates/kagari-exec/src/jit.rs:1265',
    links: [
      [
        'kagari-types',
        ['Uses semantic types in executable declarations.', '从类型层引入语义类型，用于描述可执行声明。'],
      ],
      [
        'kagari-codegen',
        [
          'Supplies the native body and instruction definitions used by shared optimization.',
          '向共享优化层提供原生函数体与指令定义。',
        ],
      ],
      [
        'kagari-runtime',
        [
          'Supplies the entry signature and status format that the runtime decodes.',
          '向运行时提供机器码入口签名和返回状态格式。',
        ],
      ],
    ],
  },
  'kagari-bytecode': {
    name: ['Compact bytecode and verification', '字节码编解码与验证'],
    purpose: [
      'Encode portable Compact programs and independently check the executable facts needed by the runtime.',
      '编码可移植的 Compact 程序，独立检查运行时所需的执行信息。',
    ],
    input: 'CompactProgram, .kbc',
    output: 'VerifiedCompactProgram, CompactArtifact',
    steps: [
      [
        ['Read the delivery', '读取交付文件'],
        [
          'Separate the executable payload from optional source material and resolve companion packages against available providers.',
          '读取文件外层结构，分离可执行内容和可选的源码附件，再结合依赖包与可用的内置模块解析引用。',
        ],
      ],
      [
        ['Verify executable facts', '检查执行条件'],
        [
          'Verify declarations and instructions, derive control flow and determine which references must survive each pending await.',
          '核对声明和指令，推导函数的控制流，确定任务在每个等待点挂起期间必须保留哪些引用。',
        ],
      ],
      [
        ['Package the result', '封装验证结果'],
        [
          'Keep the verified program and fingerprint together. Attach source for inspection only if it matches the program.',
          '将验证后的程序和指纹一起保存，只有源码附件与程序相符时，才向检查工具提供源码。',
        ],
      ],
    ],
    example: [
      'CompactArtifact::load keeps a valid executable when its optional source attachment is stale. Cancellation still stops the load.',
      '可选源码附件失效时，CompactArtifact::load 仍保留验证通过的程序。收到取消请求时则会终止加载。',
    ],
    source: 'crates/kagari-bytecode/src/artifact.rs:309',
    links: [
      [
        'kagari-compiler',
        [
          'Receives newly emitted programs and patches from the compiler.',
          '从编译器接收新发射的程序和补丁。',
        ],
      ],
      [
        'kagari-image-data',
        [
          'Reads bundled byte slices to resolve platform dependencies.',
          '从内置镜像表读取字节，解析平台依赖。',
        ],
      ],
      [
        'kagari-runtime',
        [
          'Supplies verified instructions and suspension maps for execution.',
          '向运行时提供已验证的指令与挂起时的引用存活信息。',
        ],
      ],
    ],
  },
  'kagari-codegen': {
    name: ['Shared native optimization', '原生后端共享优化'],
    purpose: [
      'Analyze projected functions and share optimization decisions and physical operations across native backends.',
      '分析从字节码投影出的函数，为两个原生后端提供共同的优化判断与底层操作。',
    ],
    input: 'JitBody, OptConfig, Binding',
    output: 'Graph, Analysis, Schedule',
    steps: [
      [
        ['Analyze each body', '分析函数体'],
        [
          'Use definitions and control flow to derive dominance, live references, cancellation points and arithmetic proofs.',
          '根据值的定义和控制流计算支配关系，找出仍然存活的引用、取消检查点和可证明的数值范围。',
        ],
      ],
      [
        ['Evaluate rewrites', '评估改写'],
        [
          'Try call expansion and memory optimizations within the available budget. Record which targets the result depends on.',
          '在预算内尝试展开调用和优化内存访问，记录改写结果依赖的目标函数，便于绑定变化时选择原实现。',
        ],
      ],
      [
        ['Plan physical operations', '规划底层操作'],
        [
          'Use effects to plan call boundaries and numeric proofs to choose the checks each backend must emit.',
          '依据副作用安排调用时需要暴露的栈帧，再依据数值范围决定后端生成运算时需要保留哪些检查。',
        ],
      ],
    ],
    example: [
      'For checked addition, an OverflowCheck::Fits proof permits a plain add. Without a sufficient proof, generated code checks for overflow at the original PC.',
      '在检查溢出的加法中，OverflowCheck::Fits 允许直接相加。证明不足时，生成的代码仍在原指令位置检查溢出。',
    ],
    source: 'crates/kagari-codegen/src/compact/physical/numeric.rs:119',
    links: [
      [
        'kagari-exec',
        [
          'Consumes the shared JitBody and NativeSsa definitions.',
          '从执行契约读取 JitBody 和 NativeSsa 的定义。',
        ],
      ],
      [
        'kagari-codegen-cranelift',
        [
          'Provides graph analyses and call plans to the Cranelift JIT.',
          '向 Cranelift 即时编译器提供图分析结果和调用计划。',
        ],
      ],
      [
        'kagari-codegen-llvm',
        [
          'Provides the rebindable graph and emission order to LLVM lowering.',
          '向 LLVM 后端提供可重新绑定的函数图和发射顺序。',
        ],
      ],
    ],
  },
  'kagari-codegen-cranelift': {
    name: ['Cranelift machine code', 'Cranelift 机器码生成'],
    purpose: [
      'Compile projected functions into an in-memory JIT image or a Windows x64 object file.',
      '把投影后的函数编译成内存中的即时编译镜像或 Windows x64 目标文件。',
    ],
    input: 'JitBody, CraneliftBackend',
    output: 'JitImage, NativeObjectProduct',
    steps: [
      [
        ['Choose a target', '选择编译目标'],
        [
          'Use the host ISA for JIT compilation or the Windows x64 baseline for portable deployment within that target.',
          '即时编译采用当前机器的指令集，离线编译采用约定的基础指令集，让目标文件适用于同一平台的其他机器。',
        ],
      ],
      [
        ['Lower function bodies', '生成底层指令'],
        [
          'Translate the shared operations into Cranelift IR. JIT plans may request both a specialized entry and a general one.',
          '把共享操作转换为底层指令，用调用计划确定即时编译的函数是否需要同时生成专用入口和通用入口。',
        ],
      ],
      [
        ['Return code and bounds', '交付代码和边界信息'],
        [
          'Finalize executable addresses and stack bounds for JIT or export object bytes and per-function metadata for linking.',
          '即时编译完成后交付入口地址和栈空间上界，离线编译则交付目标文件字节及各函数的元数据。',
        ],
      ],
    ],
    example: [
      'A JIT function with planned calls receives a general entry alongside its current-binding version. The runtime can choose between them before entry.',
      '即时编译函数存在已规划的调用时，后端会为当前绑定的实现再配一个通用入口，供运行时在进入前选择。',
    ],
    source: 'crates/kagari-codegen-cranelift/src/jit/compact.rs:98',
    links: [
      [
        'kagari-codegen',
        [
          'Receives shared graph facts and the JIT call schedule.',
          '接收共享分析结果和即时编译的调用计划。',
        ],
      ],
      [
        'kagari',
        [
          'Returns a JIT image through the engine adapter or an object to the AOT builder.',
          '向引擎适配器返回即时编译镜像，或向离线构建器返回目标文件。',
        ],
      ],
    ],
  },
  'kagari-codegen-llvm': {
    name: ['LLVM offline compilation', 'LLVM 离线编译'],
    purpose: [
      'Produce Windows x64 LLVM IR and object code together with evidence for native stack bounds.',
      '生成 Windows x64 平台的 LLVM 中间表示和目标代码，提供核对原生栈空间上界所需的信息。',
    ],
    input: 'JitBody, Unsupported',
    output: 'Module, Emission',
    steps: [
      [
        ['Plan offline calls', '规划离线调用'],
        [
          'Build a rebindable graph and use the shared schedule to order functions and identify eligible direct calls.',
          '按可重新绑定的规则构造函数图，依据共享调用计划确定发射顺序，并识别可以直接调用的函数。',
        ],
      ],
      [
        ['Write LLVM IR', '生成中间表示'],
        [
          'Emit each function and mark its original slot only on success. Apply the coverage policy to unsupported operations.',
          '逐个生成函数，成功后才在原来的函数槽位标记已覆盖，遇到不支持的操作时按配置决定是否跳过。',
        ],
      ],
      [
        ['Compile and inspect', '编译并检查目标文件'],
        [
          'Run the LLVM optimizer and object emitter, then reconcile stack reports with the generated machine code.',
          '调用工具链优化中间表示并生成目标文件，把栈空间报告与实际机器代码核对后交给打包流程。',
        ],
      ],
    ],
    example: [
      'In Interpret mode, an unsupported function rolls the IR string back to its starting length. The body stays unselected so it can run in the interpreter.',
      '在 Interpret 模式下，后端遇到不支持的函数会撤回刚写入的文本，保留未选中的槽位，供解释器执行。',
    ],
    source: 'crates/kagari-codegen-llvm/src/lib.rs:95',
    links: [
      [
        'kagari-codegen',
        [
          'Receives optimized bodies and a shared call schedule.',
          '从共享优化层接收优化后的函数体与调用计划。',
        ],
      ],
      [
        'kagari-exec',
        [
          'Uses the common calling convention and native bundle target.',
          '从执行契约取得调用约定和原生部署包的目标平台。',
        ],
      ],
      [
        'kagari',
        [
          'Supplies the module and selected body set to the AOT builder.',
          '向离线构建器交付中间表示和实际生成的函数集合。',
        ],
      ],
    ],
  },
  'kagari-image-data': {
    name: ['Embedded bytecode inputs', '内置字节码数据'],
    purpose: [
      'Expose immutable byte slices for the platform packages enabled in a build.',
      '按构建时启用的功能提供内置平台包的只读字节。',
    ],
    input: 'Cargo features, .kbc',
    output: 'CORE, IMAGES',
    steps: [
      [
        ['Select packages', '选择内置包'],
        [
          'Cargo features select the image groups. A build without those features can leave the image table empty.',
          '构建时按功能开关选择要嵌入的镜像组，单独使用字节码库时可以让镜像表保持为空。',
        ],
      ],
      [
        ['Embed bytes', '嵌入原始字节'],
        [
          'Include the selected files at compile time and give the foundation image a single static storage location.',
          '在编译时读入选中的字节码文件，为基础镜像保留一份静态存储，让不同使用方共享同一地址。',
        ],
      ],
      [
        ['Expose the image table', '提供镜像表'],
        [
          'List group names and byte slices in dependency order. Readers handle verification and provider binding.',
          '按照依赖顺序列出每组的名称和只读字节切片，后续由读取方负责验证内容并绑定具体实现。',
        ],
      ],
    ],
    example: [
      'When foundation is enabled, the core row of IMAGES points to the same CORE slice used by the Core image reader.',
      '启用 foundation 后，IMAGES 的 core 条目和基础镜像读取器使用同一份 CORE 字节切片。',
    ],
    source: 'crates/kagari-image-data/src/lib.rs:15',
    links: [
      [
        'kagari-core-image',
        ['Supplies the raw CORE slice to the foundation reader.', '向基础镜像读取器提供 CORE 原始字节。'],
      ],
      [
        'kagari-bytecode',
        ['Supplies IMAGES to the archive catalog.', '向字节码归档目录提供 IMAGES 镜像表。'],
      ],
      [
        'kagari-stdlib',
        [
          'Supplies feature-selected bytes for standard library selection.',
          '向标准库选择逻辑提供构建时启用的镜像字节。',
        ],
      ],
    ],
  },
  'kagari-core-image': {
    name: ['Core image verification', '基础镜像验证'],
    purpose: [
      'Share verified bytecode and source-free executable declarations for the bundled Core and Alloc packages.',
      '为内置的 Core 和 Alloc 包共享已验证的字节码与无需源码即可读取的可执行声明。',
    ],
    input: 'CORE, core.map',
    output: 'CompactArtifact, ExecutableModule',
    steps: [
      [
        ['Pair bytes and selectors', '配对字节码与映射表'],
        [
          'Pair the embedded Core byte slice with the selector map that identifies the bundled provider declarations.',
          '把内置基础镜像的字节切片和随包附带的选择器映射表放在一起，供后续识别提供方声明。',
        ],
      ],
      [
        ['Share verified bytes', '共享验证结果'],
        [
          'Serialize the first load and publish only a successfully verified artifact. Later readers can reuse the same instance.',
          '首次读取时串行执行验证，只有成功后才保存结果，后续读取方可以直接复用同一个程序实例。',
        ],
      ],
      [
        ['Read provider declarations', '读取提供方声明'],
        [
          'Filter module owners to Core and Alloc and use the executable fingerprint when reading their selector map.',
          '筛出归属两个基础包的模块，结合可执行程序的指纹读取映射表，提取编译器需要的模块声明。',
        ],
      ],
    ],
    example: [
      'A cancelled first load leaves the shared slot empty. A later successful load lets two readers obtain the same artifact by reference.',
      '首次加载被取消后，共享位置仍为空。后续加载成功时，两个读取方可以取得指向同一程序的引用。',
    ],
    source: 'crates/kagari-core-image/src/lib.rs:111',
    links: [
      ['kagari-image-data', ['Reads the embedded CORE byte slice.', '从内置数据层取得 CORE 字节切片。']],
      [
        'kagari-bytecode',
        [
          'Asks the artifact reader to verify the embedded bytes.',
          '将嵌入的字节交给字节码读取器独立验证。',
        ],
      ],
      [
        'kagari-compiler',
        [
          'Supplies Core and Alloc declarations during source admission.',
          '向编译器的源码接入流程提供 Core 和 Alloc 的声明。',
        ],
      ],
    ],
  },
  'kagari-runtime': {
    name: ['Program linking and execution', '程序链接与执行'],
    purpose: [
      'Link verified programs to installed providers and run calls, tasks and garbage collection within each actor.',
      '将验证通过的程序链接到已安装的实现，在各执行实例内管理调用、异步任务和垃圾回收。',
    ],
    input: 'VerifiedCompactProgram, HostInstallation',
    output: 'ProgramImage, Returned, Fault',
    steps: [
      [
        ['Link the program', '链接程序'],
        [
          'Resolve verified declarations against the installed providers and assemble the code and lookup tables used by an actor.',
          '把验证过的声明与已安装的实现逐一匹配，组织执行所需的函数体和查找表，交给执行实例使用。',
        ],
      ],
      [
        ['Select the target', '选择调用目标'],
        [
          'Resolve ordinary calls through the current image. A retained closure or Future keeps the code chosen when it was created.',
          '普通调用从当前镜像选择函数，已经创建的闭包和异步对象则保留创建时选定的代码。',
        ],
      ],
      [
        ['Run the frame', '执行栈帧'],
        [
          'Reserve frame storage and check stack space before entering an eligible machine function or interpreting bytecode.',
          '为调用预留栈帧存储并检查栈空间，在进入函数之前选择可用的机器码入口或解释执行字节码。',
        ],
      ],
      [
        ['Complete or suspend', '完成调用或挂起'],
        [
          'Return a value or propagate a fault. If a task must wait, preserve its frames and keep live references rooted until it resumes.',
          '执行完成后返回结果或传播故障，任务需要等待时则保存栈帧，并让垃圾回收器继续追踪仍然存活的引用。',
        ],
      ],
    ],
    example: [
      'After a reload, an old closure can make an ordinary call to a new implementation. An exact helper call still follows the original caller’s code lease.',
      '热更新后，旧闭包中的普通调用可以进入新实现，而指定的辅助函数仍通过调用方原有的代码租约查找。',
    ],
    source: 'crates/kagari-runtime/src/vm/call.rs:70',
    links: [
      [
        'kagari-bytecode',
        [
          'Receives checked instructions and reference maps from verification.',
          '从字节码验证器接收已检查的指令和引用映射。',
        ],
      ],
      [
        'kagari-exec',
        [
          'Uses shared call and trap conventions to enter native code and decode its result.',
          '使用执行契约的调用和故障约定进入机器码并解读结果。',
        ],
      ],
      [
        'kagari',
        [
          'Exposes linked programs and execution services to the embedding API.',
          '向嵌入接口提供链接后的程序和执行服务。',
        ],
      ],
    ],
  },
}
