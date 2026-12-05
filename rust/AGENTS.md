# WindowDock Rust workspace

- Use edition 2024 and Rust 1.100.1 for development. Keep the code buildable on the declared minimum Rust 1.100.0. Check changes with both toolchains.
- Use English for source comments, diagnostics, tests, and technical documentation. Keep translatable interface strings in the locale catalog.
- For language and library questions, use the local Rust Language Reference skill at `B:/1/rust-tooling/plugins/rust-reference/skills/rust-language-reference/SKILL.md` on this workstation. Use Rust Compiler Workbench from the same package for compiler errors or patch-release differences. Check relevant behavior using the supported compiler and target.
- Keep `unsafe` in the Win32 boundary and document the safety argument at each call site. Use window and process identity checks before changing a foreign HWND. Test against fixture windows controlled by the test and restore the original state before the host closes.
- Use the 0.3.0 Windows release and its integration tests as the behavior reference. Preserve the profile schema, hook protocol, accessibility, and recovery behavior at their normal entry points. Use a separate profile while testing the rewrite.
- Run `cargo fmt --all -- --check`, `cargo clippy --locked --workspace --all-targets -- -D warnings`, and `cargo test --locked --workspace`. Use the real Windows desktop for HWND integration tests.
