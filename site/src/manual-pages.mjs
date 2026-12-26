// Installation, library and reference route metadata.
export const manualPages = Object.freeze([
  Object.freeze({
    path: 'start/installation',
    group: 'Start',
    title: 'Install from source',
    description: 'Build the kg CLI from source and verify your toolchain.',
    zh: Object.freeze({
      title: '从源码安装',
      description: '从源码构建 kg 命令行工具并验证开发环境。',
    }),
  }),
  Object.freeze({
    path: 'start/editors',
    group: 'Start',
    title: 'Editor setup',
    description: 'Install VS Code or Zed support with the bundled kagari-analyzer language server.',
    zh: Object.freeze({
      title: '编辑器与 LSP 配置',
      description: '安装内置 kagari-analyzer 语言服务器的 VS Code 或 Zed 扩展。',
    }),
  }),
  Object.freeze({
    path: 'library/overview',
    group: 'Standard library',
    title: 'Standard library and prelude',
    description: 'Navigate core, alloc and std modules, prelude names and runtime assertions.',
    zh: Object.freeze({
      title: '标准库总览与 Prelude',
      description: '了解 core、alloc、std 分层、默认 Prelude 与运行时断言。',
    }),
  }),
  Object.freeze({
    path: 'library/collections',
    group: 'Standard library',
    title: 'Collections and read-only views',
    description: 'Use arrays, Vec, VecDeque, HashMap, HashSet and live read-only List/Map/Set interfaces.',
    zh: Object.freeze({
      title: '集合与只读视图',
      description: '使用数组、Vec、VecDeque、HashMap、HashSet 与实时只读视图 List/Map/Set。',
    }),
  }),
  Object.freeze({
    path: 'library/strings-iteration',
    group: 'Standard library',
    title: 'Strings, formatting and iterators',
    description: 'Format text with string interpolation, slice UTF-8 safely and chain lazy iterators.',
    zh: Object.freeze({
      title: '字符串、格式化与迭代器',
      description: '掌握字符串插值与格式说明、安全 UTF-8 切片以及惰性迭代器链。',
    }),
  }),
  Object.freeze({
    path: 'library/math-random',
    group: 'Standard library',
    title: 'Numbers, math and random',
    description: 'Use checked/wrapping integer methods, FloatMath operations and deterministic seeded Rng streams.',
    zh: Object.freeze({
      title: '数值、数学与随机数',
      description: '使用显式溢出整数运算、FloatMath 浮点数学函数与可复现随机流 Rng。',
    }),
  }),
  Object.freeze({
    path: 'library/json-log',
    group: 'Standard library',
    title: 'IO, JSON and structured logging',
    description: 'Write to host output, parse and serialize exact JSON values and emit structured log events.',
    zh: Object.freeze({
      title: 'IO、JSON 与结构化日志',
      description: '使用宿主输出、精确解析与序列化 JSON，并发送结构化日志事件。',
    }),
  }),
  Object.freeze({
    path: 'reference/cli',
    group: 'Reference',
    title: 'CLI, lint, format and debugging',
    description: 'Run kg commands, configure formatting and lints, consume JSON diagnostics and understand debugger hooks.',
    zh: Object.freeze({
      title: 'CLI、Lint、格式化与调试',
      description: '掌握 kg 全命令速查、格式化与 Lint 配置、JSON 诊断输出以及调试器现状。',
    }),
  }),
  Object.freeze({
    path: 'reference/status',
    group: 'Reference',
    title: 'Status and limits',
    description: 'See what is ready today, what is experimental and what is planned across Kagari.',
    zh: Object.freeze({
      title: '当前状态与边界',
      description: '一目了然了解 Kagari 当前已稳定可用、实验性受限与规划中的能力。',
    }),
  }),
  Object.freeze({
    path: 'reference/specifications',
    group: 'Reference',
    title: 'Specifications and sources',
    description: 'Jump directly to the authoritative language, runtime, bytecode and SDK specifications in the repository.',
    zh: Object.freeze({
      title: '规范索引与源码地图',
      description: '快速直达仓库中的语法、运行时、字节码与宿主 SDK 权威规范与示例源码。',
    }),
  }),
]);
