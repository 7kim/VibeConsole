# Split the terminal in three parts, then review

Accepted 7 December 2026 (v7.10 refactor review), carried into v9.

Lights, agents and run mode leave the `Terminal` struct first. The split is reviewed before anything else moves, since a wrong seam is cheap to change after three parts and dear after ten. The design guard test keeps the terminal file from growing meanwhile.
