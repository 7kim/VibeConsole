# The refactor lands before the desktop app

Accepted 7 December 2026 (v7.10 refactor review), carried into v9.

The session is taken out of the terminal code first, in twelve steps with no behaviour change unless a step says so, and the Tauri app is built on the result. Building the app first would have copied the terminal's logic into a second place.
