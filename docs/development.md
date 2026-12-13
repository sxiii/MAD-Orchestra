# Development

Part of the [README](../README.md).



```sh
cargo test        # unit + integration tests (mock + fake-engine e2e)
cargo clippy      # lint
cargo fmt         # format

# control-center UI (separate wasm crate)
cd ui && cargo fmt
cargo test                            # host tests (pure helpers)
cargo test --target wasm32-unknown-unknown   # wasm tests (headless browser)
./build.sh
```

CI (GitHub Actions) runs fmt, clippy `-D warnings`, tests, and a release
build on every push.