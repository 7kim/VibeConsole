# Profile files and AI replies stay tab-separated text

Accepted 7 December 2026 (v7.10 refactor review), carried into v9.

Only the config files are JSON. Profile files and AI replies keep their tab-separated lines: they are written by agents and shared by hand, and the parser that refuses a malformed line is already tested against random input.
