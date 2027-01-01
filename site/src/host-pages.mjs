// Embedding guide inventory; navigation places this group before Reference.
export const hostPages = Object.freeze([
  Object.freeze({
    path: 'host/overview',
    group: 'Embedding',
    title: 'First Rust host',
    description: 'Build an Engine, compile or load bytecode, and call typed Kagari functions from Rust.',
    zh: Object.freeze({
      title: '第一个 Rust 宿主',
      description: '构建 Engine、编译或加载字节码，并从 Rust 类型安全地调用 Kagari 函数。',
    }),
  }),
  Object.freeze({
    path: 'host/native',
    group: 'Embedding',
    title: 'Native functions, types and Serde',
    description: 'Register Rust closures, Serde records, managed native structs and exported declarations for editors.',
    zh: Object.freeze({
      title: '原生函数、类型与 Serde 互操作',
      description: '注册 Rust 闭包、Serde 记录、托管 native struct，并为编辑器导出原生声明。',
    }),
  }),
  Object.freeze({
    path: 'host/ownership',
    group: 'Embedding',
    title: 'Host objects, scopes and cancellation',
    description: 'Choose between record copies, runtime-managed native payloads and scoped host borrows with cooperative cancellation.',
    zh: Object.freeze({
      title: '宿主对象、作用域与协作式取消',
      description: '在记录拷贝、托管 native 对象与作用域 host 借用之间做选型，并掌握重入与协作式取消。',
    }),
  }),
  Object.freeze({
    path: 'host/reload',
    group: 'Embedding',
    title: 'Hot reload',
    description: 'Publish compatible script updates atomically while preserving active calls and persistent statics.',
    zh: Object.freeze({
      title: '热重载实战',
      description: '原子发布兼容的新脚本版本，同时保留进行中的调用帧与持久化 static 状态。',
    }),
  }),
  Object.freeze({
    path: 'host/deployment',
    group: 'Embedding',
    title: 'Execution modes, async and deployment',
    description: 'Ship source-free .kbc bytecode, drive script async tasks and enable optional JIT or AOT backends.',
    zh: Object.freeze({
      title: '执行模式、异步驱动与部署',
      description: '脱离源码部署 .kbc 字节码、由 Rust 宿主驱动异步任务，以及按需启用 JIT 与 AOT 后端。',
    }),
  }),
]);
