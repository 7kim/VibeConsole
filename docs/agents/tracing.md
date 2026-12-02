# Tracing code

Trace before reading or changing Rust. Load the LSP first: `ToolSearch select:LSP` (it is deferred).

## Steps

1. **Ready check**, once per session: `workspaceSymbol` for a name you know exists (e.g. `main`). Empty means rust-analyzer is still indexing: `documentSymbol` on one file shows the server is up; retry `workspaceSymbol` before trusting any empty cross-file answer. Done when it returns the symbol.
2. **Callers** of every function you will change: `incomingCalls` (functions) or `findReferences` (types, consts, fields, test helpers). Done when every caller is listed and you know whether the fix belongs in the shared function.
3. **grep** the same name, every time, also when the LSP found callers. Done when both lists agree or the extra hits are explained.
4. Say which one you relied on.

## Which tool

| Question | Use |
|---|---|
| Who calls it | `incomingCalls` / `findReferences`, then `grep` |
| What it touches | `outgoingCalls` |
| Where it is defined | `goToDefinition` |
| Trait implementations | `goToImplementation` |
| Type or signature | `hover` |
| A file's outline | `documentSymbol`, before reading the whole file |
| Scripts, emulators, `.claude/skills`, docs, mise tasks, config keys, names inside strings | `grep` |

## Gotchas

- Symbols inside `#[cfg(test)] mod tests` can come back empty: `findReferences` said "No references found" for `stand_in`, which had four callers (2 Dec 2026). `grep` is the answer there.
- Skill files reach the binary through `include_str!` in `src/runtime.rs`; the LSP does not see the Markdown, `grep` does.
