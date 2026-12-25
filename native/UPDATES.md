# Native releases

Follow [migration and recovery](../docs/maintenance.md) and [the supervisor guide](supervisor/README.md). Release inputs are the Cargo workspace, its locked dependencies, assets and the Koji bridge. Cargo builds and tests the isolated source snapshot. The supervisor verifies the worker, supervisor and bridge against the release manifest before startup.

Keep executable builds, profiles and credentials outside Git. After changing command names or options, update the guild schema in `worker/src/commands.json` and run the native `register` command.
