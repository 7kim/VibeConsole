# Every error carries a stage

Accepted 7 December 2026 (v7.10 refactor review), carried into v9.

Errors get a `Stage` enum in place of a stage written into the message, so the compiler sees a missing one. It comes after step 7, when the code that raises them has settled in its modules.
