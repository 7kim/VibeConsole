# Akai writes need a verified program

Accepted 7 December 2026 (v7.10 refactor review), carried into v9.

Feedback writes to the Akai take a `Verified` value that only the program check can make (step 8). A write to an unverified program then does not compile, where today a runtime check must be remembered at every call.
