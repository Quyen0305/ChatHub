# Third-party notices

- Messenger: `mautrix/meta`, https://github.com/mautrix/meta — GNU AGPL-3.0-or-later. Pinned in go.mod to commit `d9c56fd312df586590bd453e8139940615ce0511`; dependency source and original license are downloaded through Go modules. ChatHub imports `pkg/messagix`; it does not run Matrix or redistribute the upstream bridge as its own work.
- Messenger encryption: `go.mau.fi/whatsmeow`, https://github.com/tulir/whatsmeow — MPL-2.0; retained in Go module cache, version in go.mod/go.sum. Uses libsignal and protocol dependencies with their original notices.
- Zalo: `zca-js`, https://github.com/RFS-ADRENO/zca-js — MIT. Version 2.2.0 pinned in package-lock.json; original source/license is included in the dependency installed by npm. node_modules is not committed.
- Zalo PC native decoder: uses a compatible Zalo PC installation supplied separately by the user. No Zalo application package or native binary is redistributed in this repository.
- Rust: windows-sys (MIT OR Apache-2.0), serde_json (MIT OR Apache-2.0), with transitive dependencies and licenses in Cargo registry. Exact versions in Cargo.lock.
- SQLite: github.com/mattn/go-sqlite3 (MIT); SQLite public domain. Go transitive dependency versions in go.mod/go.sum and source/license retained in local Go module cache.

These are unofficial connectors, not endorsed by Meta or Zalo. This local source handoff is not a claim of permission from either platform. Keep notices and satisfy applicable licenses before distributing modified binaries or offering a network service.
