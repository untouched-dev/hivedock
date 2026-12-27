export const TARGETS = [
  { id: 'claude_cli', label: 'Claude Code', color: 'bg-amber-500', remote: true },
  { id: 'codex_cli', label: 'Codex CLI', color: 'bg-emerald-500', remote: false },
  { id: 'gemini', label: 'Gemini CLI', color: 'bg-blue-500', remote: false },
  { id: 'antigravity', label: 'Antigravity', color: 'bg-purple-500', remote: false },
] as const

export function targetOf(id: string) {
  return TARGETS.find((t) => t.id === id)
}
