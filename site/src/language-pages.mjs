// Language guide inventory; navigation owns integration and learning order.
export const languagePages = Object.freeze([
  Object.freeze({
    path: 'language/variables',
    group: 'Language',
    title: 'Variables, constants and primitives',
    description: 'Declare val and var bindings, scalar constants and fixed-width primitive types.',
    zh: Object.freeze({
      title: '变量、常量与基本类型',
      description: '使用 val/var 声明绑定、标量常量与固定宽度基本类型。',
    }),
  }),
  Object.freeze({
    path: 'language/values',
    group: 'Language',
    title: 'Values, shared objects and memory',
    description: 'Understand GC-managed shared objects, value structs, equality vs identity and Kagari memory semantics.',
    zh: Object.freeze({
      title: '值语义、共享对象与内存模型',
      description: '掌握 GC 共享对象、value struct、值相等与对象同一性以及内存管理模型。',
    }),
  }),
  Object.freeze({
    path: 'language/control-flow',
    group: 'Language',
    title: 'Operators and control flow',
    description: 'Write expression-oriented branches, loops, ranges and checked arithmetic.',
    zh: Object.freeze({
      title: '运算符与控制流',
      description: '掌握表达式导向的分支、循环、范围迭代与安全溢出算术。',
    }),
  }),
  Object.freeze({
    path: 'language/functions',
    group: 'Language',
    title: 'Functions and closures',
    description: 'Define typed functions, pass callables and capture lexical state in closures.',
    zh: Object.freeze({
      title: '函数与闭包',
      description: '编写强类型函数、传递可调用值以及理解闭包的词法捕获规则。',
    }),
  }),
  Object.freeze({
    path: 'language/data-model',
    group: 'Language',
    title: 'Structs, enums, tuples and defaults',
    description: 'Model data with structs, value structs, enums, tuples, #[derive] and struct updates.',
    zh: Object.freeze({
      title: '结构体、枚举、元组与默认值',
      description: '用结构体、value struct、枚举、元组、#[derive] 与结构体更新语法建模数据。',
    }),
  }),
  Object.freeze({
    path: 'language/patterns',
    group: 'Language',
    title: 'Patterns and destructuring',
    description: 'Destructure records, match exhaustively with guards and unwrap with if val and while val.',
    zh: Object.freeze({
      title: '模式匹配与解构',
      description: '解构数据结构、编写带守卫的穷尽 match 以及使用 if val 与 while val。',
    }),
  }),
  Object.freeze({
    path: 'language/error-handling',
    group: 'Language',
    title: 'Error handling',
    description: 'Propagate Option and Result with ?, chain fallbacks and distinguish traps from recoverable errors.',
    zh: Object.freeze({
      title: '错误处理',
      description: '使用 Option、Result 与 ? 传播业务错误，并区分可恢复错误与运行时 Trap。',
    }),
  }),
  Object.freeze({
    path: 'language/traits',
    group: 'Language',
    title: 'Generics, traits and interfaces',
    description: 'Write generic bounds, derive standard traits, use associated types and choose dynamic interfaces.',
    zh: Object.freeze({
      title: '泛型、Trait 与接口',
      description: '编写泛型约束、派生标准 Trait、使用关联类型并合理选择动态接口。',
    }),
  }),
  Object.freeze({
    path: 'language/modules',
    group: 'Language',
    title: 'Modules, visibility and statics',
    description: 'Organize code into modules, control visibility and persist runtime state in lazy statics.',
    zh: Object.freeze({
      title: '模块、可见性与静态状态',
      description: '按模块组织代码、控制访问可见性并在惰性 static 中保持运行期状态。',
    }),
  }),
  Object.freeze({
    path: 'language/packages',
    group: 'Language',
    title: 'Projects, packages and workspaces',
    description: 'Structure Kagari.toml packages, share dependencies across workspaces and configure project tooling.',
    zh: Object.freeze({
      title: '项目、包与工作区',
      description: '组织 Kagari.toml 包清单、在多包工作区共享依赖并配置团队工具规范。',
    }),
  }),
  Object.freeze({
    path: 'language/async',
    group: 'Language',
    title: 'Async and structured concurrency',
    description: 'Write cold async functions, compose futures with join and spawn host-owned tasks in a TaskScope.',
    zh: Object.freeze({
      title: '异步编程与结构化并发',
      description: '编写冷异步函数、用 join 组合 Future 并在宿主 TaskScope 中安全派生并发任务。',
    }),
  }),
]);
