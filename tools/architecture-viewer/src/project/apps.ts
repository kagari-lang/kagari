import type { Profiles } from './schema'

export const apps: Profiles = {
  'kagari-core-source': {
    name: ['Foundation sources', '基础库源码'],
    purpose: [
      'Make the authored Core and Alloc modules available to source analysis under stable package identities.',
      '为源码分析提供 Core 和 Alloc 的原始模块文本及稳定的包标识。',
    ],
    input: 'core/*.kgr, alloc/*.kgr',
    output: 'LibrarySource, SourceSnapshot',
    steps: [
      [
        ['Identify modules', '标识基础模块'],
        [
          'Assign each bundled file a package, a module path and a source URI that tools can use when reporting locations.',
          '为每份内置源码指定所属包、模块路径和文件地址，让分析工具能够准确指出声明所在的文件。',
        ],
      ],
      [
        ['Share source files', '共享源码文档'],
        [
          'Build the foundation documents on first use and share them so repeated analyses keep the same process-local file identities.',
          '首次使用时创建基础库文档，后续分析共享这些文档，使同一进程内的文件标识保持稳定。',
        ],
      ],
      [
        ['Extend the snapshot', '补全源码快照'],
        [
          'Add the shared documents and the core and alloc aliases to the source assembly, then finish a new snapshot.',
          '把共享文档和两个基础包的导入别名加入源码集合，再生成包含应用与基础库的新快照。',
        ],
      ],
    ],
    example: [
      'The alloc alias points to kagari-alloc. Its module list includes string and buffer, so analysis can resolve alloc::buffer.',
      'alloc 别名指向 kagari-alloc 包。该包列出了 string 和 buffer 两个模块，分析器因此能解析 alloc::buffer。',
    ],
    source: 'library/core/src/lib.rs:55',
    links: [
      [
        'kagari-source',
        [
          'Adds foundation files and aliases to a SourceAssembly.',
          '向源码层的 SourceAssembly 添加基础库文件和别名。',
        ],
      ],
      [
        'kagari-analyzer',
        [
          'Supplies foundation documents to the editor workspace.',
          '向编辑器的分析工作区提供基础库文档。',
        ],
      ],
      [
        'kagari',
        [
          'Supplies the foundation library to SDK source sessions.',
          '向嵌入接口的源码会话提供基础库模块。',
        ],
      ],
    ],
  },
  'kagari-std-source': {
    name: ['Standard library sources', '标准库源码'],
    purpose: [
      'Provide the selected standard library documents and the default imports offered to client packages.',
      '提供按功能选取的标准库源码，以及可供应用包使用的默认导入。',
    ],
    input: 'std/*.kgr, Cargo features',
    output: 'LibrarySource, SourceFile, prelude',
    steps: [
      [
        ['Collect available modules', '收集可用模块'],
        [
          'Group the authored files under kagari-std, include enabled submodules and keep optional output documents separately accessible.',
          '把标准库文件归入同一个包，按构建选项收录可用的子模块，并单独提供可选的输出模块文档。',
        ],
      ],
      [
        ['Compose default imports', '组合默认导入'],
        [
          'Start with the common prelude and append the collection and math imports available in the selected configuration.',
          '以公共预导入文件为基础，按可用的集合库与数学库组合追加对应声明，形成默认导入内容。',
        ],
      ],
      [
        ['Apply package defaults', '指定默认导入范围'],
        [
          'Add the documents to the assembly and give only the recipient packages the std alias and the prelude.',
          '把标准库文档加入源码集合，仅为指定的接收包设置标准库别名和默认导入，保留其他包原有的配置。',
        ],
      ],
    ],
    example: [
      'With both features available, prelude(true, false) adds the collections imports and leaves out the math extension.',
      '当两项功能都可用时，prelude(true, false) 会加入集合库的默认导入，省去数学库的扩展部分。',
    ],
    source: 'library/std/src/lib.rs:30',
    links: [
      [
        'kagari-source',
        [
          'Adds aliases and default imports to selected packages in the source assembly.',
          '向源码集合中指定的包添加别名和默认导入。',
        ],
      ],
      [
        'kagari-stdlib',
        [
          'Supplies documents and prelude fragments for the selected standard modules.',
          '向标准库安装层提供模块文档和预导入片段。',
        ],
      ],
      [
        'kagari-analyzer',
        [
          'Supplies standard library metadata to workspace analysis.',
          '向工作区分析提供标准库的包与模块信息。',
        ],
      ],
    ],
  },
  'kagari-stdlib': {
    name: ['Standard library installation', '标准库安装'],
    purpose: [
      'Combine selected standard modules, verified bytecode and Rust adapters into providers for an engine.',
      '将选中的标准模块、已验证的字节码及 Rust 适配器组合成引擎可安装的实现。',
    ],
    input: 'StdModule, Selection, InstallationOptions',
    output: 'CompactProviders',
    steps: [
      [
        ['Include dependencies', '补全模块依赖'],
        [
          'Expand the requested groups to include their required providers and process dependencies before the groups that use them.',
          '从宿主选择的标准模块组出发，补齐各组依赖的实现，并安排先安装依赖项再安装使用方。',
        ],
      ],
      [
        ['Read embedded images', '读取内置镜像'],
        [
          'Obtain the verified foundation and each selected image with its matching selector map. Source builds can also select matching documents.',
          '读取验证过的基础镜像及各组镜像，配上对应的选择器映射表，支持源码时还可选取匹配的文档。',
        ],
      ],
      [
        ['Install Rust adapters', '安装宿主适配器'],
        [
          'Apply the output and JSON options to the selected adapters, then ask the runtime to check their declarations and install them.',
          '按宿主设置的输出方式和 JSON 大小限制配置各组适配器，交给运行时核对声明并安装相应的实现。',
        ],
      ],
    ],
    example: [
      'Selecting Json also selects Collections. The installation order places Collections first even when the caller requests Json alone.',
      '即使宿主只选择 Json，安装列表也会自动加入 Collections，并把它排在 Json 前面。',
    ],
    source: 'crates/kagari-stdlib/src/selection.rs:60',
    links: [
      [
        'kagari-std-source',
        [
          'Reads authored modules when source support is enabled.',
          '启用源码支持后从标准库源码包读取模块文档。',
        ],
      ],
      [
        'kagari-image-data',
        [
          'Looks up each selected group in the embedded image table.',
          '按组名从内置镜像表获取所选模块组的字节。',
        ],
      ],
      [
        'kagari-runtime',
        [
          'Sends images, selector maps and Rust adapters to runtime installation.',
          '向运行时提交镜像、选择器映射表和 Rust 适配器。',
        ],
      ],
    ],
  },
  kagari: {
    name: ['Rust embedding SDK', 'Rust 嵌入接口'],
    purpose: [
      'Give Rust hosts a public API to configure an engine, load or compile programs and call script functions.',
      '为 Rust 宿主提供配置引擎、加载或编译程序以及调用脚本函数的公开接口。',
    ],
    input: 'EngineBuilder, ArtifactInput, SourceFile',
    output: 'Program, SharedProgram, Runtime',
    steps: [
      [
        ['Configure the engine', '配置引擎'],
        [
          'Choose library modules, register host interfaces and select an execution backend supported by the build.',
          '选择需要的库模块，注册脚本可见的宿主接口，并在构建支持的范围内指定程序的执行方式。',
        ],
      ],
      [
        ['Prepare a program', '准备可执行程序'],
        [
          'Compile source when enabled or read an existing artifact. Link the verified program with the configured providers.',
          '启用源码功能时可编译脚本，也可直接加载已有字节码，将验证后的程序与引擎配置的实现链接起来。',
        ],
      ],
      [
        ['Bind calls and create actors', '绑定函数并创建执行实例'],
        [
          'Bind public functions by path and signature, then create isolated actors from a fixed program or a shared installation.',
          '按照公开路径和签名绑定脚本函数，再从固定程序或可更新的共享安装中创建相互隔离的执行实例。',
        ],
      ],
    ],
    example: [
      'Program::into_shared creates a live installation. Actors created before this conversion keep the original program when updates are published.',
      'Program::into_shared 创建可更新的共享安装。转换前已经创建的执行实例仍使用原程序，不受后续发布影响。',
    ],
    source: 'crates/kagari/src/program.rs:45',
    links: [
      [
        'kagari-compiler',
        [
          'Sends checked source to the compiler for program and patch emission.',
          '把已检查的源码交给编译器生成完整程序或补丁。',
        ],
      ],
      [
        'kagari-bytecode',
        ['Uses the artifact reader to obtain verified bytecode.', '调用字节码读取器取得验证后的程序。'],
      ],
      [
        'kagari-runtime',
        [
          'Delegates linking, actor creation and invocation to the runtime.',
          '将链接、创建执行实例和函数调用交给运行时。',
        ],
      ],
    ],
  },
  'kagari-cli': {
    name: ['Command-line tools', '命令行工具'],
    purpose: [
      'Turn kg and kgc requests into project, formatting, compilation and execution operations with diagnostics and exit codes.',
      '把 kg 和 kgc 命令转成项目管理、格式化、编译或执行操作，并报告诊断和退出状态。',
    ],
    input: 'kg, kgc, argv',
    output: 'Report, ExitCode, .kbc',
    steps: [
      [
        ['Parse the request', '解析命令参数'],
        [
          'Read the command and options, identify a file or project and check whether the requested execution backend is available.',
          '读取命令与选项，识别目标文件或项目，并在分派命令前检查当前构建是否支持所选的执行方式。',
        ],
      ],
      [
        ['Dispatch the operation', '分派具体操作'],
        [
          'Delegate source checks, linting, formatting and builds to their respective libraries while handling paths and streams here.',
          '将源码检查、静态分析、格式化和构建交给相应的库处理，命令行层负责文件路径和输入输出。',
        ],
      ],
      [
        ['Report the outcome', '报告处理结果'],
        [
          'Render diagnostics using the requested output settings and translate success or failure into a process exit code.',
          '根据用户选择的输出格式展示诊断与处理结果，再将命令成功或失败的状态转换成进程退出码。',
        ],
      ],
    ],
    example: [
      'For a file that needs formatting, kg fmt --check reports KG_FORMAT_DIFFERENCE and leaves the file untouched.',
      '对格式不合要求的文件执行 kg fmt --check 时，命令会报告 KG_FORMAT_DIFFERENCE 并保留原文件。',
    ],
    source: 'crates/kagari-cli/src/formatting.rs:70',
    links: [
      [
        'kagari-package',
        ['Uses the package layer to read project configuration.', '从包管理层读取项目配置。'],
      ],
      [
        'kagari-format',
        [
          'Sends source and options to the formatter and receives the formatted text.',
          '向格式化器提交源码与选项，接收排版后的文本。',
        ],
      ],
      [
        'kagari',
        ['Uses the embedding SDK for program compilation and execution.', '调用嵌入接口编译和执行程序。'],
      ],
    ],
  },
  'kagari-derive': {
    name: ['Rust derive macros', 'Rust 派生宏'],
    purpose: [
      'Generate Rust implementations for script values, host types, native data and shared snapshots at compile time.',
      '在编译期为脚本值、宿主类型、原生数据和共享快照生成所需的 Rust 实现。',
    ],
    input: 'TokenStream, DeriveInput',
    output: 'TokenStream',
    steps: [
      [
        ['Parse a Rust type', '读取类型声明'],
        [
          'Read the declaration and its attributes and dispatch to the derive selected by the author.',
          '读取结构体或枚举的声明与属性，按开发者选用的派生宏，将类型交给相应的代码生成逻辑。',
        ],
      ],
      [
        ['Check the requested shape', '检查类型结构'],
        [
          'Apply the rules for that derive and point compile errors at the unsupported field, representation or generic parameter.',
          '按照所选派生宏的规则检查字段、内存表示和泛型参数，将不支持的用法定位到原声明并报告编译错误。',
        ],
      ],
      [
        ['Emit implementations', '生成接口实现'],
        [
          'Resolve the SDK or runtime paths and emit conversion methods, schemas or field selectors for the Rust compiler.',
          '解析嵌入接口或运行时的依赖路径，生成值转换方法、数据结构描述或字段选择器，交给编译器检查。',
        ],
      ],
    ],
    example: [
      'SharedType omits a selector for a field marked #[kagari(skip)] but still checks that field when proving the entire snapshot can be shared.',
      'SharedType 遇到 #[kagari(skip)] 时会省去该字段的选择器，但验证整个快照能否共享时仍会检查这个字段。',
    ],
    source: 'crates/kagari-derive/src/shared.rs:36',
    links: [
      [
        'kagari',
        [
          'Exports derive macros through the SDK and targets its support paths in generated code.',
          '由嵌入接口公开派生宏，生成的代码引用该接口提供的支持路径。',
        ],
      ],
      [
        'kagari-runtime',
        [
          'Generated implementations can target runtime types directly for callers using the runtime crate.',
          '直接使用运行时库时，派生宏生成的实现可引用运行时的类型。',
        ],
      ],
    ],
  },
  'kagari-web': {
    name: ['Browser sessions', '浏览器运行会话'],
    purpose: [
      'Run one active script entry per browser Worker session and return results, diagnostics and output as JSON.',
      '在浏览器工作线程的每个会话内运行一个活动入口，以 JSON 返回结果、诊断和脚本输出。',
    ],
    input: 'BrowserSession, source, .kbc',
    output: 'Response, JSON',
    steps: [
      [
        ['Prepare a candidate', '准备候选程序'],
        [
          'Compile an in-memory source file when supported or verify supplied bytecode. Replace the current runtime only after linking succeeds.',
          '按构建能力编译内存中的源码或验证传入的字节码，候选程序链接成功后才替换当前的运行实例。',
        ],
      ],
      [
        ['Drive one entry', '推进入口任务'],
        [
          'Queue the zero-argument entry and drive ready tasks. Inspect the entry outcome separately from overall actor readiness.',
          '把无参数入口加入任务队列，推进已就绪的任务，单独读取入口结果以区分任务完成和暂时等待。',
        ],
      ],
      [
        ['Return owned data', '返回独立结果'],
        [
          'Convert the completed value or failure into a JSON response and drain buffered output without requiring another execution step.',
          '将完成后的结果值或错误转换为独立的响应数据，还允许浏览器单独读取缓冲输出，无需再次推进任务。',
        ],
      ],
    ],
    example: [
      'The browser test returns the largest u64 as the decimal string 18446744073709551615 with a u64 tag, preserving every digit in JSON.',
      '浏览器测试把最大的 u64 值以十进制字符串 18446744073709551615 返回，并附上 u64 类型标签，完整保留每一位。',
    ],
    source: 'crates/kagari-web/src/tests.rs:50',
    links: [
      [
        'kagari',
        [
          'Uses the optional source session to compile in-memory scripts.',
          '通过可选的源码会话编译内存中的脚本。',
        ],
      ],
      [
        'kagari-bytecode',
        [
          'Sends uploaded artifact bytes for independent verification.',
          '把传入的字节码文件交给验证器独立检查。',
        ],
      ],
      [
        'kagari-runtime',
        [
          'Queues and drives the verified entry through the runtime.',
          '向运行时提交验证后的入口任务并推进执行。',
        ],
      ],
    ],
  },
  'kagari-bench': {
    name: ['Performance comparisons', '性能对比工具'],
    purpose: [
      'Run matched workloads, check which backend executed them and report preparation and execution costs separately.',
      '运行可对照的工作负载，核实实际执行的后端，并分别报告准备和执行成本。',
    ],
    input: 'Options, Suite, .kbc',
    output: 'Report, BackendCounts',
    steps: [
      [
        ['Choose a workload', '选取测试负载'],
        [
          'Select a suite and arithmetic settings, then prepare the inputs and expected results for that comparison.',
          '根据参数选择测试套件与算术检查设置，为要比较的执行方式准备可对照的输入和预期结果。',
        ],
      ],
      [
        ['Prepare backends', '准备各个后端'],
        [
          'Set up the interpreter, JIT and optional AOT comparison. Record initialization, program preparation and native code size separately.',
          '准备解释器、即时编译器及可选的离线编译版本，分别记录后端初始化、程序准备和机器码大小。',
        ],
      ],
      [
        ['Check and measure', '核实路径并采样'],
        [
          'Inspect backend frame counts to classify coverage, then check each batch result when reporting execution samples.',
          '依据各后端执行的栈帧计数判断实际覆盖情况，报告执行样本时核对每批调用的累计结果。',
        ],
      ],
    ],
    example: [
      'A JIT probe with both JIT and interpreted frames is reported as mixed. If no JIT frame ran, it is classified as unsupported.',
      '即时编译探测若同时观察到机器码帧和解释帧，会标为 mixed。如果没有进入即时编译代码，则标为 unsupported。',
    ],
    source: 'benchmarks/src/comparison.rs:150',
    links: [
      [
        'kagari',
        [
          'Uses the SDK to configure JIT and prepare comparable executions.',
          '通过嵌入接口配置即时编译，准备可对照的执行环境。',
        ],
      ],
      [
        'kagari-bytecode',
        ['Reads verified artifacts for the comparison runs.', '从字节码层取得经过验证的程序用于对比。'],
      ],
      [
        'kagari-runtime',
        [
          'Reads observed frame counts and native code sizes from the runtime.',
          '从运行时读取实际栈帧计数和机器码大小。',
        ],
      ],
    ],
  },
  'kagari-syntax-fuzz': {
    name: ['Fuzzing and replay', '模糊测试与回放'],
    purpose: [
      'Exercise parser recovery and optional formatting, bytecode and execution checks with generated or replayed inputs.',
      '使用生成或回放的输入检验语法错误恢复，并按需检查格式化、字节码和执行行为。',
    ],
    input: '&[u8], ParseOptions',
    output: 'bool, Outcome, Coverage',
    parallel: true,
    steps: [
      [
        ['Check recovery', '检查语法恢复'],
        [
          'Run the syntax target with default and reduced limits, then check token coverage, diagnostics and recovered tree locations.',
          '语法目标分别使用默认和收紧的限制解析输入，检查词元覆盖范围、诊断位置和恢复后的语法树。',
        ],
      ],
      [
        ['Exercise formatting', '测试格式化操作'],
        [
          'Decode formatting options and a token selection from an optional header to exercise whole-file and range edits.',
          '格式化目标从可选的输入头读取排版选项和词元位置，分别检查整个文件的排版与局部编辑操作。',
        ],
      ],
      [
        ['Compare execution routes', '对照执行结果'],
        [
          'For generated typed cases, compare interpreter and JIT observations with expected outcomes and exercise collection under stress.',
          '差分测试目标针对生成的类型明确的样例，对照解释执行和即时编译的结果，并在频繁回收时检查行为。',
        ],
      ],
    ],
    example: [
      'The syntax checker joins token texts and requires an exact match to the input, so a recovery path that drops a character fails the check.',
      '语法检查会把所有词元的文本重新拼起来，要求与输入完全相同，因此错误恢复时漏掉一个字符也会触发断言。',
    ],
    source: 'fuzz/src/syntax.rs:56',
    links: [
      [
        'kagari-syntax',
        [
          'Feeds source to the parser and checks its tokens, diagnostics and tree.',
          '向解析器输入源码，检查返回的词元、诊断和语法树。',
        ],
      ],
      [
        'kagari-format',
        [
          'Sends generated whole-file and range requests to the formatter.',
          '向格式化器提交生成的全文和范围格式化请求。',
        ],
      ],
      [
        'kagari-runtime',
        [
          'Compares outcomes collected from separate runtime instances.',
          '从不同运行实例收集结果并进行对照。',
        ],
      ],
    ],
  },
}
