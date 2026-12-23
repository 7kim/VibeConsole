# ratatui is tried on Live before it is adopted

Accepted 7 December 2026 (v7.10 refactor review), carried into v9.

After the move to crossterm, only the Live page is drawn with ratatui, and the decision to go on or go back is made from that page. A whole rewrite of the drawing code would have been a bet with nothing to compare.
