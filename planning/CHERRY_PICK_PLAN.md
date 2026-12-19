# Exact single-commit replay planning

The read-only replay planner compares the selected commit against its own parent, then applies that change set to the exact active native commit using the same bounded three-way path/text planner as merge. It does not compare merge bases between destination and source, move either branch, write synthesized objects or read dirty working files. A merge source requires an explicit one-based parent; a root source is treated as a change from an empty tree.

This is a planning gate, not a writable cherry-pick. The next step needs a dedicated journal intent with exact replay source and original parent retained by operation history, a resulting commit whose only parent is the current destination tip, and process cuts covering conflict/state/receipt recovery. Do not repurpose merge completion records or silently create a second parent to get a writable demonstration.
