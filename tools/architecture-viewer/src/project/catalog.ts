import {
  Layers3,
  FolderTree,
  Code2,
  FileBox,
  Cpu,
  Blocks,
  Library,
  Plug,
  Wrench,
  type LucideIcon,
} from 'lucide-react'
import type { Label } from '../language'
import type { Id } from '../model'
import { apps } from './apps'
import { engine } from './engine'
import { front } from './front'
import type { Profiles } from './schema'
import inventory from './inventory.json'

export const profiles: Profiles = { ...front, ...engine, ...apps }
export type Excerpt = { path: string; start: number; line: number; src: string }
type Entry = {
  folder: string
  dependencies: string[]
  roots: string[]
  snippet: Excerpt
  modules: (Excerpt & { name: string })[]
}
export const entries: Record<string, Entry> = inventory
export const names = Object.keys(entries).sort()
export const deep: Partial<Record<string, Id>> = {
  'kagari-mir': 'mir',
  'kagari-bytecode': 'bytecode',
  'kagari-runtime': 'runtime',
}
export type Group = {
  id: string
  title: Label
  scope: Label
  icon: LucideIcon
  color: string
  crates: string[]
}
function group(
  id: string,
  title: Label,
  scope: Label,
  icon: LucideIcon,
  color: string,
  members: string,
): Group {
  return {
    id,
    title,
    scope,
    icon,
    color,
    crates: members.split(' ').map((n) => (n === 'kagari' ? n : 'kagari-' + n)),
  }
}
export const groups = [
  group(
    'foundation',
    ['Foundations', '公共基础'],
    [
      'Identify packages, locate source text and share type definitions.',
      '标识包与声明，定位源码，共享类型定义。',
    ],
    Layers3,
    'blue',
    'base types source package',
  ),
  group(
    'frontend',
    ['Language front end', '语言前端'],
    ['Parse text, resolve names and check types.', '把源码解析为语法树，解析名称并检查类型。'],
    FolderTree,
    'teal',
    'syntax hir sema',
  ),
  group(
    'compiler',
    ['Compiler & MIR', '编译与中端'],
    [
      'Lower checked functions, optimize MIR and describe execution layouts.',
      '生成并优化 MIR，确定调用和数据布局。',
    ],
    Code2,
    'purple',
    'compiler mir exec',
  ),
  group(
    'artifacts',
    ['Bytecode & images', '字节码与镜像'],
    [
      'Decode and verify Compact, including bundled bytecode.',
      '读取和验证 Compact 字节码，提供内置镜像。',
    ],
    FileBox,
    'orange',
    'bytecode image-data core-image',
  ),
  group(
    'runtime',
    ['Runtime', '运行时'],
    ['Link a program, run tasks and switch versions.', '链接程序，执行任务，管理对象和代码版本。'],
    Cpu,
    'teal',
    'runtime',
  ),
  group(
    'native',
    ['Native backends', '原生后端'],
    ['Translate verified operations into machine code.', '将验证后的操作转换为目标平台的机器码。'],
    Blocks,
    'blue',
    'codegen codegen-cranelift codegen-llvm',
  ),
  group(
    'library',
    ['Libraries', '标准库'],
    [
      'Pair library declarations with their installed implementations.',
      '组织核心库与标准库源码，安装对应的实现。',
    ],
    Library,
    'purple',
    'core-source std-source stdlib',
  ),
  group(
    'host',
    ['Host & entry points', '宿主与应用入口'],
    [
      'Embed Kagari in Rust, run it from a shell or host it in a browser.',
      '从 Rust、命令行或浏览器接入 Kagari。',
    ],
    Plug,
    'orange',
    'kagari derive cli web',
  ),
  group(
    'tools',
    ['Developer tools', '开发工具'],
    [
      'Query code, format it, check rules and test behavior.',
      '提供编辑器查询、格式化、静态检查和验证工具。',
    ],
    Wrench,
    'blue',
    'analyzer format lint bench syntax-fuzz',
  ),
]
export const owners = Object.fromEntries(groups.flatMap((g) => g.crates.map((n) => [n, g])))
const assigned = groups.flatMap((g) => g.crates)
if (assigned.length !== names.length || names.some((n) => !owners[n]))
  throw Error('Workspace group mismatch')

export function short(name: string) {
  return name.replace(/^kagari-/, '')
}
export const directoryLabel: Label = ['Crate index', 'Crate 索引']
export const mapLabel: Label = ['System map', '系统全景']
export const groupLabel: Label = ['Subsystems', '子系统']

// Each path shows selected handoffs. An owner can appear twice in a path.
type Path = {
  id: string
  title: Label
  note: Label
  steps: [string, Label][]
}
function path(id: string, title: Label, note: Label, ...steps: [string, Label][]): Path {
  return {
    id,
    title,
    note,
    steps: steps.map(([n, label]) => [n === 'kagari' ? n : 'kagari-' + n, label]),
  }
}
const verify: [string, Label] = ['bytecode', ['Verify', '验证字节码']]
const parse: [string, Label] = ['syntax', ['Parse', '语法解析']]
const lower: [string, Label] = ['hir', ['Lower to HIR', '生成 HIR']]
const codegen: [string, Label] = ['codegen', ['Build SSA', '构建 SSA']]
const run: [string, Label] = ['runtime', ['Run in VM', 'VM 执行']]
export const paths = [
  path(
    'source',
    ['Source', '源码执行'],
    [
      'The compiler emits Compact after MIR optimization. Source and external bytecode share the same verifier.',
      '编译器把优化后的 MIR 转成 Compact。源码和外部字节码从验证这一步开始共用执行路径。',
    ],
    ['package', ['Load files', '收集源码']],
    parse,
    lower,
    ['sema', ['Check types', '语义检查']],
    ['compiler', ['Lower to MIR', '生成 MIR']],
    ['mir', ['Optimize', '优化函数']],
    ['compiler', ['Emit', '生成字节码']],
    verify,
    run,
  ),
  path(
    'bytecode',
    ['Bytecode', '字节码加载'],
    [
      'An external .kbc file can be verified and installed without loading source or replaying type inference.',
      '外部 .kbc 文件可以直接解码和验证，无需源码或编译历史。安装时仍要核对宿主提供的接口。',
    ],
    ['kagari', ['Load artifact', '读取制品']],
    ['bytecode', ['Decode', '解码']],
    verify,
    ['runtime', ['Link providers', '链接实现']],
    run,
  ),
  path(
    'analysis',
    ['Editor', '编辑器分析'],
    [
      'The analyzer queries a recoverable semantic view. An incomplete edit can still provide navigation results.',
      '编辑器分析允许源码暂时不完整。查询直接使用语义分析结果，无需生成可执行程序。',
    ],
    ['source', ['Snapshot', '源码快照']],
    parse,
    lower,
    ['sema', ['Resolve names', '解析名称']],
    ['analyzer', ['Query', '编辑器查询']],
  ),
  path(
    'vm',
    ['VM', 'VM 执行'],
    [
      'The VM prepares the verified instructions and frames. A pending task can leave the execution stack and resume later.',
      '虚拟机根据验证结果准备指令和栈帧。遇到未完成的等待操作时，任务可以暂时离开执行栈。',
    ],
    verify,
    ['runtime', ['Link image', '链接镜像']],
    ['runtime', ['Set up frame', '准备栈帧']],
    ['runtime', ['Dispatch', '指令派发']],
    ['runtime', ['Return or wait', '返回或挂起']],
  ),
  path(
    'jit',
    'JIT',
    [
      'Eligible functions can run as machine code. The interpreter remains available when optional compilation is skipped.',
      '符合条件的函数可以即时编译为机器码。跳过可选编译时仍可由解释器执行。',
    ],
    verify,
    ['runtime', ['Select body', '选择函数体']],
    ['exec', ['JIT inputs', '执行布局']],
    codegen,
    ['codegen-cranelift', ['Compile', '生成机器码']],
    ['runtime', ['Call', '调用']],
  ),
  path(
    'aot',
    'AOT',
    [
      'This path follows offline object generation with Cranelift. The LLVM overview describes its separate offline lowering.',
      '这里展示 Cranelift 离线生成目标文件的路径。LLVM 的离线编译能力在原生后端单独介绍。',
    ],
    ['cli', ['Build', '构建入口']],
    verify,
    codegen,
    ['codegen-cranelift', ['Emit object', '生成目标文件']],
    ['kagari', ['Assemble', '组装制品']],
  ),
  path(
    'reload',
    ['Reload', '热更新'],
    [
      'An update targets an installed version. A running instance can adopt it while suspended calls retain their selected code.',
      '更新以已安装的版本为基准。执行实例可以采用新镜像，暂停的函数仍保留原先选定的代码。',
    ],
    ['sema', ['Check changes', '检查变更']],
    ['compiler', ['Lower changes', '编译变更']],
    ['mir', ['Check bodies', '验证函数体']],
    ['compiler', ['Emit patch', '生成补丁']],
    ['runtime', ['Prepare', '准备更新']],
    ['runtime', ['Publish', '发布镜像']],
    ['runtime', ['Adopt', '采用镜像']],
  ),
  path(
    'embed',
    ['Embedding', 'Host 嵌入'],
    [
      'The host selects providers and builds an engine. Script code can only call the interfaces that were installed.',
      '宿主选择要提供的接口并构建引擎。脚本只能调用已经安装的接口。',
    ],
    ['kagari', ['Configure', '配置引擎']],
    ['stdlib', ['Optional std', '可选标准库']],
    ['kagari', ['Load program', '加载程序']],
    verify,
    ['runtime', ['Install', '安装接口']],
    ['runtime', ['Invoke', '调用函数']],
  ),
]
for (const p of paths) for (const [n] of p.steps) if (!owners[n]) throw Error(p.id + ' → ' + n)
export type Page = { kind: 'system' | 'subsystem' | 'crate' | 'directory'; key: string; module?: string }
export function projectPage(kind: string, key = '', module?: string): Page | undefined {
  if (kind === 'system') return { kind, key: paths.find((p) => p.id === key)?.id ?? '' }
  if (kind === 'subsystem' && groups.some((g) => g.id === key)) return { kind, key }
  if (kind === 'crate' && Object.hasOwn(entries, key))
    return { kind, key, module: entries[key].modules.find((m) => m.name === module)?.name }
  if (kind === 'directory') return { kind, key: '' }
}
