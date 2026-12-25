# Process isolation

The worker uses Windows Job Objects to keep child agent processes tied to their turn. Use `cargo test --manifest-path native/Cargo.toml --release -p nightwire-jobs` to check descendant termination and sibling isolation.
