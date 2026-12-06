# Third-party notices

- Messenger: `mautrix/meta`, https://github.com/mautrix/meta — GNU AGPL-3.0-or-later. Kept with original source and license in `research/mautrix-meta`. ChatHub imports `pkg/messagix`; it does not run Matrix or redistribute the upstream bridge as its own work.
- Messenger encryption: `go.mau.fi/whatsmeow`, https://github.com/tulir/whatsmeow — MPL-2.0; retained in Go module cache, version in go.mod/go.sum. Uses libsignal and protocol dependencies with their original notices.
- Zalo: `zca-js`, https://github.com/RFS-ADRENO/zca-js — MIT. Original source/license in `research/zca-js`, installed package in `workers/zalo/node_modules/zca-js`.
- Rust: windows-sys (MIT OR Apache-2.0), serde_json (MIT OR Apache-2.0), with transitive dependencies and licenses in Cargo registry. Exact versions in Cargo.lock.
- SQLite: github.com/mattn/go-sqlite3 (MIT); SQLite public domain. Go transitive dependency versions in go.mod/go.sum and source/license retained in local Go module cache.

These are unofficial connectors, not endorsed by Meta or Zalo. This local source handoff is not a claim of permission from either platform. Keep notices and satisfy applicable licenses before distributing modified binaries or offering a network service.
