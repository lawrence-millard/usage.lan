# Contributing

Thanks for wanting to help out. This is a small, self-hosted project — keep things simple and in the spirit of the codebase.

## Development setup

Run the following from the repository root unless noted otherwise.

1. Enter the Rust workspace. `dashboard/rust-toolchain.toml` selects nightly
   (currently a rolling channel, not a dated pin), the WebAssembly target, and
   `rust-src`. Rustup installs these when you first run Cargo here:

   ```sh
   cd dashboard
   rustup show
   rustup component add rustfmt
   ```

2. For the UI, install [trunk](https://trunkrs.dev/):

   ```sh
   cargo install trunk
   ```

3. Build the UI, then run the backend from `dashboard/`:

   ```sh
   cd crates/usage-ui
   trunk build --release
   cd ../..
   USAGE_PORT=8080 cargo run -p usage-server
   ```

   Open <http://localhost:8080>. The backend serves both the API and the built UI.
   For a UI-only live-reload preview, run `trunk serve` from
   `dashboard/crates/usage-ui/`; it does not serve the backend API.

## What to work on

Good first issues: add a new data source, expand the pricing table (`dashboard/crates/usage-core/src/pricing.rs`), improve the dashboard UI in `dashboard/crates/usage-ui/src/main.rs`.

## Code style

- Format both workspaces with nightly, starting from `dashboard/`:

  ```sh
  cargo fmt --all
  (cd crates/usage-ui && cargo fmt --all)
  ```

  The UI is a separate workspace; formatting the core/server workspace does not
  format the UI.
- Keep changes scoped to the crate they belong to — shared types and pricing live in `usage-core`.
- Don't add comments unless they explain something non-obvious.

## Pull requests

- Open the PR against `main`.
- Describe what changed and why, and note anything about your local setup that's relevant.
- Keep PRs small and reviewable. If a change is large, open an issue first to discuss it.

## Testing

From `dashboard/`, run the same checks as CI:

```sh
cargo fmt --all --check
(cd crates/usage-ui && cargo fmt --all --check)
cargo build --workspace --all-targets
cargo test --workspace
TZ=America/New_York cargo test -p usage-server
```

The build and test commands cover both `usage-core` and `usage-server`, including
their unit, integration, and documentation tests when present. If you add
non-trivial logic (e.g. a new aggregator or parser), add a small unit test alongside
it.

CI also repeats server tests in `America/New_York` to exercise local-date
aggregation in a timezone with daylight-saving transitions.

CI checks UI formatting but does not build or test the UI. For UI changes, also
run `trunk build --release` from `dashboard/crates/usage-ui/` and exercise the
dashboard in a browser. Its multithreaded WebAssembly build uses nightly
`build-std`, `rust-src`, and shared-memory flags from the UI's `.cargo/config.toml`;
it is not part of the native core/server workspace build.
