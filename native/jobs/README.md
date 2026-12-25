# Windows job management

Build with `cargo build --release --manifest-path native/Cargo.toml -p nightwire-jobs` from the checkout. The Rust supervisor and agent use the library directly. Each independent tree gets a non-inheritable kill-on-close Job Object. The launcher creates the child suspended, assigns it to the job, verifies the primary thread owner and resumes it. Keep the job alive until the tree can stop. An abrupt owner exit between creation and assignment can leave a suspended process, though it cannot run agent code in that state.

## Python compatibility

When launched from this checkout, the Python agent runner prefers `native/target/release/nightwire-job.exe` if built. A helper beside `nightwire/winjob.py` takes precedence. The helper joins the parent's named job before starting the target and exits with the target's exit code. No new Python interpreter is needed. The legacy Python supervisor retains its Python launcher. Python-only releases without this executable continue to use the Python helper. Building the checkout does not replace a worker running from a separate release directory.

## Verify

- `cargo test --manifest-path native/Cargo.toml -p nightwire-jobs` exercises descendant cleanup and independent sibling trees.
- `.\.venv\Scripts\python.exe -m unittest tests.test_winjob` checks crash cleanup, argument and stream forwarding, and exit status with the selected compatibility helper.
- `.\.venv\Scripts\python.exe native/jobs/benchmark.py` compares the Python and Rust compatibility helpers for the same synthetic child. It measures a developer build on the local machine and excludes child memory. The Rust worker has no helper process.
