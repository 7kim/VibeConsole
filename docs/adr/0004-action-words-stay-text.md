# Action words stay text

Accepted 7 December 2026 (v7.10 refactor review), carried into v9.

Actions are saved as words in the JSON (`media:next`), not as nested objects. Existing files keep loading unchanged, and the same word works in the config, a profile and an AI reply.
