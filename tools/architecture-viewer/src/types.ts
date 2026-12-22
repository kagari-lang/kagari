import rawData from './data.json'
import type { Label } from './language'

export type FieldInfo = {
  name: string
  type: string
  pub: boolean
  doc: string
  line: number
  refs: string[]
}

export type MethodInfo = {
  name: string
  vis: string
  sig: string
  doc: string
  path: string
  line: number
  loc: number
  branches: number
}

export type TransformEdge = {
  from: string
  to: string
  fn: string
  crate: string
  stage: string
  path: string
  line: number
  doc: string
  sig: string
  crossCrate: boolean
}

export type CallSpineNode = {
  id: string
  display: string
  crate: string
  stage: string
  loc: number
  doc: string
  sig: string
  path: string
  line: number
  children: CallSpineNode[]
  repeated?: boolean
}

export type CallSpine = {
  id: string
  label: Label
  root: CallSpineNode
}

export type TypeInfo = {
  id: string
  crate: string
  stage: string
  module: string
  name: string
  kind: 'struct' | 'enum' | 'trait'
  vis: 'pub' | 'pub(crate)' | 'pub(super)' | 'priv'
  doc: string
  path: string
  line: number
  fieldCount: number
  fields: FieldInfo[]
  truncatedFields: boolean
  fieldRefs: string[]
  usedByTypes: string[]
  usedByCount: number
  crossCrateRefs: number
  producedBy: TransformEdge[]
  consumedBy: TransformEdge[]
  methodCount: number
  pubMethodCount: number
  implFileCount: number
  methods: MethodInfo[]
  fnDegree: number
  centrality: number
}

export type CrateSubmodule = {
  name: string
  prodLoc: number
  files: number
  pubMod: boolean
  consumers: { crate: string; refs: number }[]
}

export type LargeFile = {
  crate: string
  path: string
  loc: number
  testLoc: number
  unsafe: number
}

export type CrateInfo = {
  folder: string
  stage: string
  prodFiles: number
  testFiles: number
  prodLoc: number
  testLoc: number
  unsafeCount: number
  pubUseCount: number
  oversizedCount: number
  violationCount: number
  largeFiles: LargeFile[]
  declaredDeps: string[]
  submodules: CrateSubmodule[]
  actualDeps: { to: string; refs: number; submodules: string[] }[]
  unusedManifestDeps: string[]
}

export type ArchData = {
  revision: string
  shortRev: string
  revDate: string
  revSubject: string
  isHead: boolean
  totals: {
    crates: number
    prodFiles: number
    testFiles: number
    prodLoc: number
    testLoc: number
    unsafeCount: number
    pubUseCount: number
    oversizedFiles: number
    violationFiles: number
    pubTypes: number
    transforms: number
    callSpines: number
  }
  pipeline: {
    stages: { stage: string; types: string[] }[]
    edges: TransformEdge[]
    spines: CallSpine[]
  }
  types: Record<string, TypeInfo>
  diff: {
    hasBase: boolean
    baseRev: string
    baseDate: string
    baseSubject: string
    commits: number
    addedTotal?: number
    removedTotal?: number
    changedTotal?: number
    addedTypes: {
      id: string
      crate: string
      stage: string
      name: string
      kind: string
      vis?: string
      fieldCount: number
      doc: string
      path: string
      line: number
    }[]
    removedTypes: {
      id: string
      crate: string
      name: string
      kind: string
      fieldCount: number
      path: string
      line: number
    }[]
    changedTypes: {
      id: string
      crate: string
      stage: string
      name: string
      kind: string
      beforeCount: number
      afterCount: number
      delta: number
      addedFields: string[]
      removedFields: string[]
      doc: string
      path: string
      line: number
    }[]
    crateLocDeltas: { crate: string; before: number; after: number; delta: number }[]
  }
  crates: Record<string, CrateInfo>
  edges: { from: string; to: string; refs: number; submodules: string[] }[]
  radar: {
    oversizedFiles: LargeFile[]
    godStructs: { crate: string; name: string; fields: number; pub: boolean; path: string; line: number }[]
    godEnums: { crate: string; name: string; variants: number; pub: boolean; path: string; line: number }[]
    godObjects: {
      id: string
      crate: string
      name: string
      kind: string
      vis: string
      methods: number
      pubMethods: number
      implFiles: number
      fields: number
      path: string
      line: number
    }[]
    longFunctions: {
      crate: string
      display: string
      loc: number
      branches: number
      vis: string
      path: string
      line: number
    }[]
    duplicateShells: {
      a: { id: string; crate: string; name: string; fields: number; path: string; line: number }
      b: { id: string; crate: string; name: string; fields: number; path: string; line: number }
      shared: string[]
      jaccard: number
    }[]
    singleVariantEnums: {
      crate: string
      name: string
      variants: number
      pub: boolean
      path: string
      line: number
    }[]
    singleImplTraits: { crate: string; name: string; path: string; line: number; impls: number }[]
    singleConsumerSubmodules: {
      crate: string
      submodule: string
      prodLoc: number
      files: number
      consumers: { crate: string; refs: number }[]
    }[]
    unusedManifestDeps: { from: string; to: string; testRefs: number }[]
    parallelSuffixes: {
      suffix: string
      count: number
      crates: { crate: string; count: number }[]
      samples: { crate: string; kind: string; name: string; path: string; line: number }[]
    }[]
    zeroExternalPubTypes: {
      crate: string
      kind: string
      name: string
      path: string
      line: number
      prodRefs: number
      testRefs: number
    }[]
  }
}

export const data = rawData as unknown as ArchData

export const STAGE_META: Record<string, { label: Label; short: Label; color: string }> = {
  frontend: { label: ['Frontend (Syntax & HIR)', '语言前端'], short: ['Frontend', '前端'], color: 'teal' },
  sema: { label: ['Semantic Analysis', '语义检查'], short: ['Sema', '语义'], color: 'blue' },
  compiler: { label: ['Compiler & MIR', '编译与 MIR'], short: ['MIR', '编译/MIR'], color: 'purple' },
  bytecode: { label: ['Exec & Bytecode', '契约与字节码'], short: ['Bytecode', '字节码'], color: 'orange' },
  runtime: { label: ['Runtime & VM', '运行时与 VM'], short: ['Runtime', '运行时'], color: 'teal' },
  codegen: { label: ['Native Codegen', '原生后端'], short: ['Codegen', '原生后端'], color: 'blue' },
  host: { label: ['Host & Entry', '宿主与入口'], short: ['Host', '宿主入口'], color: 'orange' },
  stdlib: { label: ['Standard Libraries', '标准库'], short: ['Stdlib', '标准库'], color: 'purple' },
  tools: { label: ['Developer Tools', '开发工具'], short: ['Tools', '工具'], color: 'blue' },
  foundation: { label: ['Foundations', '公共基础'], short: ['Base', '基础层'], color: 'blue' },
  other: { label: ['Other', '其他'], short: ['Other', '其他'], color: 'teal' },
}

export function shortCrate(name: string) {
  return name.replace(/^kagari-/, '')
}

export function fmtLoc(n: number) {
  return n >= 1000 ? (n / 1000).toFixed(1) + 'k' : String(n)
}

export function fmtNum(n: number) {
  return n.toLocaleString('en-US')
}

export type ViewTab = 'pipeline' | 'types' | 'diff' | 'radar'
