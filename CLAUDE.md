# Development standard

- **TDD by default.** For new behavior or a bug fix: write the test, run it and see it fail for the right reason, write the least code that passes, then refactor. Say so when a change has no test (docs, config, wiring) and why.
- **Never push without tests.** Every push with behavior changes carries its tests. Before pushing, all three must pass: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`. After pushing, check that CI is green; if it is red, fix it before anything else.
- Tests never use real keys, the network, a real WhatsApp number or money: use fakes and local servers. Test behavior, not private details. Never weaken or delete a test just to make it pass.
- **Clean code:** names that explain, small functions with one job, errors handled and never hidden, comments only for the why.
- **SOLID, the Rust way:** one responsibility per module; the harness depends on traits (`Model`), not on DeepSeek or WhatsApp; small traits. Create a trait only when there are two real users, and a test fake counts as one. No abstraction "for later".
- The user is learning Rust: explain new concepts briefly when they first appear.
