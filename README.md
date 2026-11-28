# app-migration-dolt

A small Rust CLI testing **DoltLite** (embedded SQLite with Git-style version control) for managing schema and data migrations inside a single `.db` file—compared to classical `up.sql` / `down.sql` migrations.

## Classical Migrations vs. Embedded DoltLite

| | Classical (SQLite + `up`/`down`) | Embedded DoltLite |
| :--- | :--- | :--- |
| **Forward logic (`up`)** | Write DDL + data transforms | **Same** — you still write transforms for user data |
| **Rollbacks (`down`)** | Hand-write `down.sql` (often lossy/untested) | **None** — `dolt_reset('--hard', 'v1')` snaps everything back |
| **Crash / failure safety** | Manual `.db.bak` backups; partial DDL can corrupt state | Runs on an isolated branch; drop branch on error, `main` stays untouched |
| **Dropped/rewritten data** | Gone unless backed up externally | Still queryable in commit history (`v1`, `v2`, `v3`) |
| **Diffs & history** | Read `.sql` files and guess | Native row-level diffs (`dolt_diff_<table>`) and `dolt_log` |
| **Version tracking** | `schema_migrations` table / `user_version` | Built-in branches, commits, and tags inside `app.db` |

> **Bottom line:** DoltLite doesn't eliminate forward data-transformation code—it eliminates `down.sql`, backup/recovery plumbing, and irreversible data loss.

## How Each Migration Runs

```mermaid
flowchart LR
    A["main (vN)"] --> B["branch migrate-vN+1"]
    B --> C["DDL + data transform + checks"]
    C -- pass --> D["commit -> merge -> tag vN+1"]
    C -- fail --> E["drop branch (main untouched)"]
```

## Versions in This Demo

| Tag | What Changes |
| :--- | :--- |
| **`v1`** | `users(id, name, config_json)` with flat JSON configs |
| **`v2`** | Adds `role` column + reshapes `config_json` (`ConfigV1` → `ConfigV2`) |
| **`v3`** | Adds `roles` table, rebuilds `users` with `email` (`UNIQUE`) + `role_id` FK + index |
| **`v4`** | Splits `config_json` into `user_preferences`, adds `migration_audit`, drops `config_json` |

## Try It

```bash
# 1. Start at v1 and upgrade to v3
cargo run -- init
cargo run -- upgrade --to 3
cargo run -- show

# 2. Fail mid-way through v4 (after creating 2 tables + migrating 1 row) -> main stays at v3
cargo run -- upgrade --to 4 --fail
cargo run -- show

# 3. Run the real v4 upgrade and inspect row diffs
cargo run -- upgrade --to 4
cargo run -- diff v3 v4 --table user_preferences

# 4. Roll back across multiple schema versions with zero down.sql
cargo run -- downgrade v2
cargo run -- show
cargo run -- downgrade v4
cargo run -- history
```

Inspect `app.db` directly (like `sqlite3`, plus Git-style system tables):
```bash
brew install doltlite
doltlite app.db
# Inside doltlite>: .tables | SELECT * FROM dolt_tags; | SELECT * FROM dolt_log;
```

## Trade-offs & License
* **Not `sqlite3`-compatible:** `app.db` uses Prolly-tree chunks, so vanilla `sqlite3` and Litestream cannot read it.
* **Storage:** Branches share unchanged chunks; run `dolt_gc()` after deleting old tags/branches to reclaim space.
* **License:** Apache 2.0 (DoltLite) + Public Domain (upstream SQLite).
