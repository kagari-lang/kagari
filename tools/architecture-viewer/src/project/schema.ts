import type { Label } from '../language'

export type Profile = {
  name: Label
  purpose: Label
  input: string
  output: string
  steps: [Label, Label][]
  parallel?: boolean
  example: Label
  source: string
  links: [string, Label][]
}
export type Profiles = Record<string, Profile>
