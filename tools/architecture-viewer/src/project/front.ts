import type { Profiles } from './schema'

export const front: Profiles = {
  'kagari-base': {
    name: ['Identity and cancellation', '身份、位置与取消'],
    purpose: [
      'Supplies shared names, byte ranges and cancellation signals to callers across the workspace.',
      '为各层提供统一的包与模块身份、源码字节范围和取消信号。',
    ],
    input: 'PackageId, offsets, Waker',
    output: 'ModuleIdentity, Span, CancellationToken',
    parallel: true,
    steps: [
      [
        ['Build module paths', '构造模块路径'],
        [
          'Pack segment text and byte ends with a package ID so callers can derive a child or its parent.',
          '把路径各段的文本和结束偏移与包身份一起保存，调用方可以据此生成子模块或查找父模块。',
        ],
      ],
      [
        ['Mark byte ranges', '标记字节范围'],
        [
          'Record a half-open span in UTF-8 bytes. The caller supplies the file and revision when interpreting it.',
          '用左闭右开的字节区间记录源码位置，调用方结合对应文件和版本解释区间并检查切片边界。',
        ],
      ],
      [
        ['Signal cancellation', '传递取消信号'],
        [
          'Share cancellation state across token clones and release the subscriber lock before waking listeners.',
          '令牌副本共享取消状态，首次取消时取出仍然有效的订阅者，释放锁后逐一唤醒。',
        ],
      ],
    ],
    example: [
      'In a>>2 the two > tokens occupy [1, 2) and [2, 3), together spanning [1, 3).',
      '在 a>>2 中，两个 > 分别占用 [1, 2) 和 [2, 3)，合起来是 [1, 3)。',
    ],
    source: 'crates/kagari-base/src/span.rs:6',
    links: [
      [
        'kagari-source',
        [
          'Supplies module identities and byte spans to source documents.',
          '向源码文档提供模块身份和字节范围。',
        ],
      ],
      [
        'kagari-syntax',
        [
          'Supplies the cancellation token polled during parsing.',
          '向解析器提供可在解析过程中检查的取消令牌。',
        ],
      ],
    ],
  },
  'kagari-types': {
    name: ['Language types and operations', '语言类型与运算'],
    purpose: [
      'Defines the types and operation rules shared by source analysis and execution.',
      '定义源码分析和执行层共用的类型结构、类型变换与运算规则。',
    ],
    input: 'DefinitionId, Ty, IntegerBinaryOp',
    output: 'TyKind, NominalTy, ArithmeticError',
    parallel: true,
    steps: [
      [
        ['Describe types', '表达类型结构'],
        [
          'Represent nominal types with a declaration, ordered arguments and associated types keyed by declaration ID.',
          '用声明身份、有序的类型实参和按成员身份索引的关联类型来表示一个具体的具名类型。',
        ],
      ],
      [
        ['Compare requirements', '比对类型要求'],
        [
          'Match declarations and arguments, then compare each associated type specified by the required view.',
          '先比较声明和全部位置实参，再逐个比对要求中明确指定的关联类型，允许实现提供额外结果。',
        ],
      ],
      [
        ['Evaluate integers', '执行整数运算'],
        [
          'Apply checked or wrapping arithmetic at the chosen width and report division and remainder by zero separately.',
          '按整数宽度和溢出策略执行加减乘运算，除法与取余则分别报告除数为零的错误。',
        ],
      ],
    ],
    example: [
      'With matching declarations and arguments, NominalTy::satisfies accepts an extra associated type but rejects a different value for a required one.',
      '声明和实参相同时，NominalTy::satisfies 允许多给一个关联类型，但指定成员的类型不同就会失败。',
    ],
    source: 'crates/kagari-types/src/ty.rs:61',
    links: [
      [
        'kagari-base',
        [
          'Uses DefinitionId from the identity layer to identify nominal declarations.',
          '从基础层取得 DefinitionId 来标识具名类型声明。',
        ],
      ],
      [
        'kagari-sema',
        ['Provides the Ty values used in semantic type tables.', '向语义分析提供类型表记录的 Ty 值。'],
      ],
      [
        'kagari-exec',
        [
          'Provides nominal types and substitution operations to executable call contracts.',
          '向可执行调用契约提供具名类型和类型替换操作。',
        ],
      ],
    ],
  },
  'kagari-source': {
    name: ['Source snapshots', '源码快照'],
    purpose: [
      'Keeps source text, file identities, package scopes and diagnostics tied to a revision.',
      '管理源码文本、文件身份与包作用域，让诊断能定位到相应的源码版本。',
    ],
    input: 'CapturedSource, PackageEnvironment',
    output: 'SourceSnapshot, SourceFile, FileSpan',
    steps: [
      [
        ['Identify documents', '识别文档'],
        [
          'Validate module identities and source keys, reject duplicates and reuse the file ID for an existing key.',
          '检查模块身份和文档键是否有效且唯一，已有文档再次出现时沿用原来的文件编号。',
        ],
      ],
      [
        ['Publish a snapshot', '生成源码快照'],
        [
          'Collect the effective files and package environment into one revision that readers can share.',
          '把当前生效的文件和包环境放入同一份带版本的快照，让多个读取方共享一致的源码视图。',
        ],
      ],
      [
        ['Project edits', '应用局部编辑'],
        [
          'Replace matching files in a new view while retaining their module assignments and sharing unchanged files.',
          '按文件编号把编辑结果映射回原来的模块，在新快照里替换命中的文件，其余文件仍然共享。',
        ],
      ],
    ],
    example: [
      'with_projected_edits keeps the previous module identity for an edited file and returns None if no edited ID belongs to the view.',
      'with_projected_edits 沿用被编辑文件的模块身份。如果所有文件编号都不在当前视图中，结果为 None。',
    ],
    source: 'crates/kagari-source/src/source_database.rs:278',
    links: [
      [
        'kagari-package',
        [
          'Receives captured documents and dependency aliases from package discovery.',
          '接收包发现阶段收集的文档和依赖别名。',
        ],
      ],
      [
        'kagari-syntax',
        [
          'Passes SourceFile text and identity to the parser.',
          '向解析器提供带有文件身份的 SourceFile 文本。',
        ],
      ],
      [
        'kagari-sema',
        [
          'Supplies the source snapshot for semantic preparation.',
          '向语义分析提供准备项目所需的源码快照。',
        ],
      ],
    ],
  },
  'kagari-package': {
    name: ['Package discovery', '包解析与源码发现'],
    purpose: [
      'Resolves a workspace and captures the source modules needed by a selected root package.',
      '解析工作区依赖，收集指定根包及其依赖所需的源码模块。',
    ],
    input: 'SourceInput, PackageSelection, GraphLimits',
    output: 'ResolvedGraph, ProgramInputs, SourceSnapshot',
    steps: [
      [
        ['Resolve packages', '解析包依赖'],
        [
          'Normalize manifests and resolve local and Host inputs into package selections and named dependency edges.',
          '规范化清单内容，解析本地包和宿主提供的包，记录选中的包以及每条依赖边使用的别名。',
        ],
      ],
      [
        ['Discover modules', '发现模块'],
        [
          'Walk the selected dependency closure and discover modules under each package root, collecting independent failures.',
          '从选定根包遍历依赖闭包，按各包的入口发现源码模块，保留独立包的发现错误以便一并报告。',
        ],
      ],
      [
        ['Capture sources', '收集源码输入'],
        [
          'For a complete capture, turn dependencies into aliases and send module keys, display origins and text to the source database.',
          '完整收集后，把依赖关系整理为包内别名，将模块键、原始显示路径和正文交给源码数据库。',
        ],
      ],
    ],
    example: [
      'For module math, the document key is package://<package-id>/math/source.kgr. Display uses the original file path.',
      '模块 math 的文档键是 package://<包标识>/math/source.kgr，显示时仍使用原始文件路径。',
    ],
    source: 'crates/kagari-package/src/snapshot.rs:104',
    links: [
      [
        'kagari-syntax',
        [
          'Uses the syntax parser to discover module declarations.',
          '调用语法解析器识别源码中的模块声明。',
        ],
      ],
      [
        'kagari-source',
        [
          'Sends captured sources and package scopes to SourceDatabase::replace_captured.',
          '将采集的源码和包作用域交给 SourceDatabase::replace_captured。',
        ],
      ],
    ],
  },
  'kagari-syntax': {
    name: ['Lossless parsing', '无损语法解析'],
    purpose: [
      'Parses one source file into a navigable tree that retains original tokens and recovery diagnostics.',
      '将单个源文件解析为可遍历的语法树，同时保留原始词元和错误恢复诊断。',
    ],
    input: 'SourceFile, ParseOptions',
    output: 'Parse, ModuleSyntax, DiagnosticBuffer',
    steps: [
      [
        ['Scan tokens', '扫描词元'],
        [
          'Lex the input into token kinds and byte ranges, then build the shared lexical table over the source text.',
          '扫描源码得到每个词元的种类和字节范围，构建共享词法表，后续节点可以据此找回原文。',
        ],
      ],
      [
        ['Parse the grammar', '构造语法树'],
        [
          'Build grammar fields directly and keep punctuation, missing roles and skipped tokens during recovery.',
          '按语法规则直接构造节点字段，保留标点、缺失的成分和恢复时跳过的词元，方便工具查看残缺源码。',
        ],
      ],
      [
        ['Expose syntax views', '提供语法视图'],
        [
          'Return a Parse with a module view, token iterator and diagnostics so each caller can decide whether to continue.',
          '把模块视图、词元迭代器和诊断放在同一份解析结果中，调用方据此决定能否继续处理。',
        ],
      ],
    ],
    example: [
      'Parsing fn total() -> i32 { 1 + 2 } yields a function named total whose body has a tail expression.',
      '解析 fn total() -> i32 { 1 + 2 } 后，函数视图能读出名称 total，函数体包含尾表达式。',
    ],
    source: 'crates/kagari-syntax/src/lib.rs:20',
    links: [
      ['kagari-source', ['Reads the source text from SourceFile.', '从 SourceFile 读取当前文件的正文。']],
      [
        'kagari-hir',
        [
          'Supplies the module syntax view used by structural lowering.',
          '向构建高层中间表示的模块提供语法视图。',
        ],
      ],
      [
        'kagari-format',
        [
          'Provides original tokens and grammar nodes to the formatter.',
          '向格式化器提供原始词元及语法节点。',
        ],
      ],
    ],
  },
  'kagari-hir': {
    name: ['Structural program model', '程序结构与模块图'],
    purpose: [
      'Turns parsed declarations and bodies into indexed nodes and connects module scopes through imports.',
      '把声明和函数体转换为按编号访问的节点，再根据导入关系连接各模块的作用域。',
    ],
    input: 'SourceFile, ModuleSyntax',
    output: 'LoweredModule, HirNodes, ModuleGraph',
    steps: [
      [
        ['Lower module syntax', '转换模块结构'],
        [
          'Pair the syntax view with its source revision and lower declarations, retaining placeholders for incomplete syntax.',
          '把模块语法视图与对应版本的源码配对，将声明转换为结构化记录，遇到缺失成分时保留占位节点。',
        ],
      ],
      [
        ['Index body nodes', '索引函数体节点'],
        [
          'Store expressions and blocks in module tables. Typed IDs connect each function to its body and child expressions.',
          '把表达式和语句块存入模块的节点表，用带种类的编号把函数、函数体及子表达式连接起来。',
        ],
      ],
      [
        ['Connect imports', '连接模块导入'],
        [
          'Resolve import directives into module scopes with precise declaration references for later name resolution.',
          '根据导入指令建立模块作用域，让可见名称指向明确的声明，供语义分析继续解析函数体内的引用。',
        ],
      ],
    ],
    example: [
      'In fn add(x: i32) -> i32 { x + 1 }, the tail node is Binary. Its left ID points to a name and its right ID to a literal.',
      '在 fn add(x: i32) -> i32 { x + 1 } 中，尾表达式是二元运算节点，左右编号分别指向名称和字面量。',
    ],
    source: 'crates/kagari-hir/src/lower.rs:54',
    links: [
      ['kagari-syntax', ['Reads ModuleSyntax from the parser.', '读取解析器给出的模块语法视图。']],
      [
        'kagari-sema',
        [
          'Supplies the lowered module, node IDs and module scopes for semantic analysis.',
          '向语义分析提供转换后的模块、节点编号及模块作用域。',
        ],
      ],
    ],
  },
  'kagari-sema': {
    name: ['Semantic analysis', '语义分析'],
    purpose: [
      'Resolves names and checks types for editor queries and compilation of a complete dependency closure.',
      '解析名称并检查类型，为编辑器提供可查询的分析结果，为编译器检查完整的依赖闭包。',
    ],
    input: 'SourceSnapshot, LoweredModule',
    output: 'ProjectView, TypeTable, CheckedProgram',
    steps: [
      [
        ['Prepare declarations', '准备声明和签名'],
        [
          'Prepare the module graph, declarations and signatures so queries can request facts at the depth they need.',
          '从源码快照准备模块图、声明和签名，让查询按需要取得分析结果，减少无关函数体的检查。',
        ],
      ],
      [
        ['Check selected bodies', '检查选中的函数体'],
        [
          'Resolve uses to bindings and record expression types and chosen calls against the original node IDs.',
          '把函数体里的引用解析到对应绑定，沿用结构层的节点编号记录表达式类型和选中的调用目标。',
        ],
      ],
      [
        ['Check a program', '检查完整程序'],
        [
          'For compilation, traverse the dependency closure and check source revisions and diagnostics before returning CheckedProgram.',
          '编译时按依赖关系检查根模块及其依赖，核对源码版本并汇总诊断，检查通过后交出完整程序。',
        ],
      ],
    ],
    example: [
      'In fn add(x: i32) -> i32 { val y = x + 1; y }, the expression ID for x + 1 retrieves i32 from the type table.',
      '在 fn add(x: i32) -> i32 { val y = x + 1; y } 中，用 x + 1 的表达式编号可以从类型表查到 i32。',
    ],
    source: 'crates/kagari-sema/src/lib.rs:204',
    links: [
      [
        'kagari-hir',
        [
          'Reads structural nodes and import scopes from HIR.',
          '读取高层中间表示中的结构节点和导入作用域。',
        ],
      ],
      [
        'kagari-analyzer',
        [
          'Offers ProjectView for on-demand editor queries.',
          '向编辑器查询层提供可按需访问的 ProjectView。',
        ],
      ],
      [
        'kagari-compiler',
        [
          'Supplies checked source modules for compiler elaboration.',
          '向编译器提供已检查的源码模块，供其展开具体调用。',
        ],
      ],
    ],
  },
  'kagari-analyzer': {
    name: ['Editor queries', '编辑器查询'],
    purpose: [
      'Maps editor positions to declarations, types and navigation destinations in a semantic snapshot.',
      '将编辑器中的源码位置映射到语义快照里的声明、类型和跳转目标。',
    ],
    input: 'ProjectView, FileId, offset',
    output: 'SnapshotQueries, Declaration, FileSpan',
    steps: [
      [
        ['Locate the module', '定位光标所在模块'],
        [
          'Find the smallest inline module containing the cursor in the physical file, falling back to the file module.',
          '根据物理文件和字节偏移查找包含光标的最内层内联模块，没有匹配项时使用文件本身的模块。',
        ],
      ],
      [
        ['Select query facts', '选择查询所需信息'],
        [
          'Use the selected body when the offset belongs to one, otherwise inspect declaration and signature sites.',
          '光标位于函数体内时使用对应函数体的分析结果，其他位置则从声明与签名中查找目标。',
        ],
      ],
      [
        ['Return a destination', '返回跳转位置'],
        [
          'Return the authored source span for navigation and request a parameter binding only when its identity is needed.',
          '跳转时直接返回声明的源码范围，只有需要区分参数绑定身份时，才进一步查询所属函数体。',
        ],
      ],
    ],
    example: [
      'On a parameter declaration, definition_location returns site.origin. A request for the binding itself can open the owning body.',
      '光标位于参数声明时，definition_location 直接返回 site.origin。查询参数绑定本身时才可能打开所属函数体。',
    ],
    source: 'crates/kagari-analyzer/src/snapshot.rs:109',
    links: [
      ['kagari-sema', ['Borrows ProjectView from semantic analysis.', '借用语义分析生成的项目视图。']],
      [
        'kagari-format',
        [
          'Calls the formatter for document and range formatting requests.',
          '把整篇文档和选区的格式化请求交给格式化器。',
        ],
      ],
      [
        'kagari-lint',
        [
          'Requests findings for selected files before publishing editor diagnostics.',
          '发布编辑器诊断前，向静态检查模块请求指定文件的检查结果。',
        ],
      ],
    ],
  },
  'kagari-format': {
    name: ['Source formatting', '源码格式化'],
    purpose: [
      'Produces formatted text or a range edit while preserving syntax and comment placement.',
      '在保留语法结构和注释归属的前提下，生成整篇源码或指定范围的替换文本。',
    ],
    input: 'SourceFile, Options, Span',
    output: 'String, RangeEdit, FormatError',
    steps: [
      [
        ['Select syntax', '选择格式化范围'],
        [
          'Parse the file and collect comments. For a range, find a suitable fragment, using recovery evidence when needed.',
          '解析文件并收集注释，选区格式化时定位可替换的完整片段，遇到语法错误则检查能否安全恢复。',
        ],
      ],
      [
        ['Lay out the text', '排版源码'],
        [
          'Convert syntax and comments into a layout document, then print it with the chosen indentation and newline style.',
          '把语法节点和所附注释转换成排版文档，根据缩进与换行设置生成文本，选区还需考虑原行前缀。',
        ],
      ],
      [
        ['Verify the result', '核对改写结果'],
        [
          'Reparse changed output as a complete file and check preservation before returning text or an edit.',
          '输出发生变化时重新解析完整文件，检查语法和注释是否保留，确认后再交出全文或选区替换。',
        ],
      ],
    ],
    example: [
      'format_range rejects a range whose endpoint falls between the two bytes of a CRLF newline with InvalidRange.',
      '如果选区端点落在 CRLF 换行的两个字节之间，format_range 会返回 InvalidRange。',
    ],
    source: 'crates/kagari-format/src/lib.rs:135',
    links: [
      [
        'kagari-syntax',
        [
          'Uses the parser for the original file and for checking changed output.',
          '调用语法解析器读取原文件并检查修改后的全文。',
        ],
      ],
      [
        'kagari-analyzer',
        [
          'Returns text or a range edit to the editor formatting handler.',
          '向编辑器的格式化请求处理器返回全文或选区替换。',
        ],
      ],
    ],
  },
  'kagari-lint': {
    name: ['Optional diagnostics', '可选静态检查'],
    purpose: [
      'Collects naming and usage findings from selected modules and applies the requested diagnostic policy.',
      '在选定模块中检查命名和绑定使用情况，再根据指定策略生成可选诊断。',
    ],
    input: 'ProjectView, FileId, Policy',
    output: 'LintEvidence, DiagnosticRecord',
    steps: [
      [
        ['Select modules', '确定检查范围'],
        [
          'Select authored modules of the root package or the requested physical files together with their inline modules.',
          '按根包选择用户编写的模块，或按指定物理文件选择其中的全部内联模块，确定本次检查范围。',
        ],
      ],
      [
        ['Collect findings', '收集规则命中项'],
        [
          'Gather enclosing policy scopes and inspect naming and binding use in the selected modules using semantic facts.',
          '收集上层模块声明的规则设置，利用所选模块的语义分析结果检查命名方式和绑定的读写情况。',
        ],
      ],
      [
        ['Apply policy', '应用诊断策略'],
        [
          'Retain the findings and replay them under the requested policy to produce diagnostic records at the selected level.',
          '保留规则命中项，按当前策略决定哪些需要显示及其诊断级别，策略改变时可以复用已有结果。',
        ],
      ],
    ],
    example: [
      'unused_binding warns about val unused = record_event(); but accepts _unused. The initializer may have effects, so the rule offers no deletion.',
      'unused_binding 会提示 val unused = record_event(); 中未使用的绑定，改名为 _unused 可表明用意。初始化可能产生副作用，因此规则不会建议删除。',
    ],
    source: 'crates/kagari-lint/src/registry.rs:40',
    links: [
      [
        'kagari-sema',
        [
          'Reads module views and requests analysis for the selected modules.',
          '从语义层读取模块视图，并请求分析选定的模块。',
        ],
      ],
      [
        'kagari-analyzer',
        [
          'Returns evidence that editor handlers turn into diagnostics.',
          '向编辑器处理器返回可按策略生成诊断的检查结果。',
        ],
      ],
    ],
  },
}
