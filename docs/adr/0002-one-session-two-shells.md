# One session, two shells

Accepted 7 December 2026 (v7.10 refactor review), carried into v9.

The `Session` holds what VibeConsole does and knows nothing about how it is shown. The terminal is its first shell and the Tauri app its second, so `vibeconsole-core` never depends on a terminal crate. The design guard test fails if it does.
