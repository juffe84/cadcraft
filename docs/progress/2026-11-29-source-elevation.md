# Source line elevation and deletion

Drawing a terrain source line now continues the previous two points' elevation
grade over horizontal distance by default. The editor's **Extrapolate Elevation**
checkbox switches this on and off; command-line users can use `Extrapolate` and
`Level`. Explicit XYZ input and object-snap elevations take precedence. The next
segment uses the resulting last two points. Undo and Clear update the grade.
Vertical segments disable extrapolation with an explanatory message.

The automation command `tin.source.draw` accepts `extrapolate: true` to calculate
omitted elevations after the first two points. It rejects extrapolation from a
vertical segment. Its default remains false for existing automation callers.

**Delete Source Line** is visible before selection, with instructions to select a
source point or segment. It deletes the entire selected source entity through
`tin.source.delete`; Undo restores the source and linked surface.

The checkbox and delete button use standard egui keyboard focus, translated names
and existing theme colours. Regression coverage exercises elevation precedence,
grade changes, undo, automation, deletion and the checkbox's keyboard interaction.
Test coordinates are synthetic inputs authored for this change; no external
fixtures or assets were added.

Validation:

- `cargo build --release -p cadcraft --locked --offline` passed.
- `cargo check -p cadcraft-ui-egui --locked --offline` passed.
- `cargo test -p cadcraft-engine --lib cmd::terrain::linked --locked --offline`: 15 passed.
- `cargo test -p cadcraft-ui-egui --lib surface_editor::tests --locked`: 7 passed.
- `cargo clippy -p cadcraft-engine -p cadcraft-ui-egui --all-targets --locked --offline -- -D warnings` passed.
- `cargo fmt --all -- --check`, `git diff --check`, `cargo xtask layers` and `cargo xtask assets` passed.
- `cargo xtask parity` passed after downloading the CLI dependencies and regenerated
  `docs/parity-checklist.md`.
- `cargo xtask wasm` could not complete: the installed Rust toolchain lacks the
  `wasm32-unknown-unknown` standard library (E0463).

The full crate test suites were not run; the tests above cover the changed terrain
workflow, its keyboard control and existing editing behavior in plan and orbit.
