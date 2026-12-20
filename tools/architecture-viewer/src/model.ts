import type { Label } from './language'
import snapshot from './snapshot.json'
import {
  FileCode2,
  Workflow,
  ScanLine,
  ShieldCheck,
  Eye,
  GitFork,
  Boxes,
  Box,
  Database,
  ListChecks,
  PackageCheck,
  CirclePlay,
  GitMerge,
  Layers3,
  Zap,
  RefreshCw,
  Network,
  Snowflake,
  Variable,
  Waypoints,
  Package,
  LockKeyhole,
  GitBranch,
  ArrowRightLeft,
  Code2,
  FileBox,
} from 'lucide-react'

export const icons = {
  FileCode2,
  Workflow,
  ScanLine,
  ShieldCheck,
  Eye,
  GitFork,
  Boxes,
  Box,
  Database,
  ListChecks,
  PackageCheck,
  CirclePlay,
  GitMerge,
  Layers3,
  Zap,
  RefreshCw,
  Network,
  Snowflake,
  Variable,
  Waypoints,
  Package,
  LockKeyhole,
  GitBranch,
  ArrowRightLeft,
  Code2,
  FileBox,
}
export type Tint = 'purple' | 'blue' | 'teal' | 'orange'
export type Icon = keyof typeof icons
export type View = 'Flow' | 'Data' | 'Ownership'
export type Id = 'mir' | 'bytecode' | 'runtime'
export type SymbolName = keyof typeof snapshot.symbols
export type Loc = { key: keyof typeof snapshot.files; line: number }
export const { files, revision } = snapshot
export const symbols = snapshot.symbols as Record<
  SymbolName,
  Loc & {
    kind: 'struct' | 'enum'
    caption: [string, string]
    fields: { name: string; type: string; line: number; meaning: [string, string] }[]
  }
>
export type Item = {
  id: string
  title: Label
  caption: Label
  icon: Icon
  color: Tint
  summary: Label
  types: SymbolName[]
  loc: Loc
  version?: string
  child?: string
  role: 'Function' | 'Enum' | 'Struct' | 'Operation'
}
export type Edge = [string, string, Label?, ('dash' | 'loop' | 'bypass' | 'elbow' | 'return')?]
export type Graph = { nodes: Placed[]; edges: Edge[]; hint: Label }
export type Placed = Item & { x: number; y: number }
export type Chapter = {
  id: Id
  title: Label
  icon: Icon
  color: Tint
  about: Label
  views: Record<View, Graph>
  scenario: Label
  test: Loc
  steps: [string, Label][]
}

export function action(
  id: string,
  title: Label,
  caption: Label,
  icon: Icon,
  color: Tint,
  key: Loc['key'],
  line: number,
  summary: Label,
  ...types: SymbolName[]
): Item {
  return { id, title, caption, icon, color, loc: { key, line }, summary, types, role: 'Function' }
}
export function typeNode(
  name: SymbolName,
  summary: Label,
  icon: Icon = 'Box',
  color: Tint = 'blue',
  ...related: SymbolName[]
): Item {
  const { key, line, kind } = symbols[name]
  return {
    id: name,
    title: name,
    caption: symbols[name].caption,
    icon,
    color,
    loc: { key, line },
    summary,
    types: [name, ...related],
    role: kind === 'enum' ? 'Enum' : 'Struct',
  }
}
export function at(n: Item, x: number, row: number): Placed {
  return { ...n, x, y: row * 124 }
}
export function graph(hint: Label, nodes: Placed[], edges: Edge[]): Graph {
  return { hint, nodes, edges }
}
