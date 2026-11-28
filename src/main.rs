use clap::{Parser, Subcommand};
use doltlite::{Connection, Value};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

type AnyResult<T> = Result<T, Box<dyn std::error::Error>>;

/// Demo CLI showing multi-version schema + data migrations and rollbacks using embedded DoltLite.
#[derive(Parser)]
#[command(
    name = "app-migration-dolt",
    about = "DoltLite embedded schema & data migration demo (v1 -> v2 -> v3 -> v4)"
)]
struct Cli {
    /// Path to the DoltLite database file
    #[arg(long, default_value = "app.db")]
    db: PathBuf,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Initialize a fresh v1 database with sample users (v1 JSON config) and tag it `v1`
    Init,
    /// Show current branch, version, tags, and all tables (schemas + rows)
    Show,
    /// Upgrade sequentially up to a target version (v2, v3, or v4) using isolated Dolt branches
    Upgrade {
        /// Target schema version (2, 3, or 4; defaults to 4 / latest)
        #[arg(long, default_value_t = 4)]
        to: u32,

        /// Simulate a mid-migration failure on the final target step to prove zero-corruption rollback
        #[arg(long)]
        fail: bool,
    },
    /// Roll back `main` to any previous tag or commit (e.g. `v1`, `v2`, `v3`) with zero down.sql
    Downgrade {
        /// Target tag or commit hash to roll back to
        #[arg(default_value = "v1")]
        target: String,
    },
    /// Show row-level diff for a table between two tags/commits
    Diff {
        #[arg(default_value = "v1")]
        from: String,
        #[arg(default_value = "v2")]
        to: String,
        /// Table name to diff (e.g. users, roles, user_preferences)
        #[arg(long, default_value = "users")]
        table: String,
    },
    /// Show Dolt commit log, branches, and tags
    History,
}

// --- Versioned JSON config shapes ---

#[derive(Debug, Serialize, Deserialize)]
struct ConfigV1 {
    theme: String,
    #[serde(rename = "fontSize")]
    font_size: u32,
}

#[derive(Debug, Serialize, Deserialize)]
struct ConfigV2 {
    ui: UiConfigV2,
}

#[derive(Debug, Serialize, Deserialize)]
struct UiConfigV2 {
    theme: String,
    font: FontConfigV2,
}

#[derive(Debug, Serialize, Deserialize)]
struct FontConfigV2 {
    size: u32,
    unit: String,
}

impl ConfigV2 {
    fn from_v1(old: ConfigV1) -> Result<Self, String> {
        if old.font_size == 0 || old.font_size > 72 {
            return Err(format!("invalid fontSize: {}", old.font_size));
        }
        Ok(ConfigV2 {
            ui: UiConfigV2 {
                theme: old.theme,
                font: FontConfigV2 {
                    size: old.font_size,
                    unit: "px".to_string(),
                },
            },
        })
    }
}

fn main() -> AnyResult<()> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Init => cmd_init(&cli.db),
        Commands::Show => cmd_show(&cli.db),
        Commands::Upgrade { to, fail } => cmd_upgrade(&cli.db, to, fail),
        Commands::Downgrade { target } => cmd_downgrade(&cli.db, &target),
        Commands::Diff { from, to, table } => cmd_diff(&cli.db, &from, &to, &table),
        Commands::History => cmd_history(&cli.db),
    }
}

fn detect_version(db: &Connection) -> AnyResult<u32> {
    let tables: Vec<String> = db
        .query(
            "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' AND name NOT LIKE 'dolt_%'",
            &[],
        )?
        .into_iter()
        .filter_map(|r| r.get(0)?.as_str().map(|s| s.to_string()))
        .collect();

    if tables.iter().any(|t| t == "user_preferences") {
        return Ok(4);
    }
    if tables.iter().any(|t| t == "roles") {
        return Ok(3);
    }
    let has_role = db
        .query("PRAGMA table_info(users)", &[])?
        .iter()
        .any(|r| r.get_named("name").and_then(|v| v.as_str()) == Some("role"));
    if has_role {
        return Ok(2);
    }
    Ok(1)
}

fn cmd_init(path: &PathBuf) -> AnyResult<()> {
    if path.exists() {
        std::fs::remove_file(path)?;
    }

    let db = Connection::open(path)?;
    db.execute_batch(
        "CREATE TABLE users (
            id INTEGER PRIMARY KEY,
            name TEXT NOT NULL,
            config_json TEXT NOT NULL
        );",
    )?;

    let seed_users = [
        (1, "Alice", ConfigV1 { theme: "dark".into(), font_size: 14 }),
        (2, "Bob", ConfigV1 { theme: "light".into(), font_size: 16 }),
        (3, "Carol", ConfigV1 { theme: "solarized".into(), font_size: 13 }),
    ];

    for (id, name, cfg) in seed_users {
        let json = serde_json::to_string(&cfg)?;
        db.execute(
            "INSERT INTO users (id, name, config_json) VALUES (?, ?, ?)",
            &[Value::from(id), Value::from(name), Value::from(json)],
        )?;
    }

    db.query_row(
        "SELECT dolt_commit('-A', '-m', ?)",
        &[Value::from("v1: Initial schema and seed users")],
    )?;
    db.query_row("SELECT dolt_tag('v1')", &[])?;

    println!("Initialized {:?} at tag `v1` with 3 users.", path);
    Ok(())
}

fn cmd_show(path: &PathBuf) -> AnyResult<()> {
    let db = Connection::open(path)?;

    let version = detect_version(&db)?;
    let branch = scalar_text(&db, "SELECT active_branch()")?;
    let head = scalar_text(
        &db,
        "SELECT commit_hash || ' - ' || message FROM dolt_log LIMIT 1",
    )?;

    let tags: Vec<String> = db
        .query("SELECT tag_name, tag_hash FROM dolt_tags ORDER BY tag_name", &[])?
        .into_iter()
        .filter_map(|r| {
            let name = r.get(0)?.as_str()?.to_string();
            let hash = r.get(1)?.as_str()?.to_string();
            Some(format!("{name} ({})", &hash[..hash.len().min(7)]))
        })
        .collect();

    println!("=== Database State ({:?}) ===", path);
    println!("Version: v{version}");
    println!("Branch : {branch}");
    println!("HEAD   : {head}");
    println!(
        "Tags   : {}",
        if tags.is_empty() { "(none)".into() } else { tags.join(", ") }
    );

    let tables: Vec<String> = db
        .query(
            "SELECT name FROM sqlite_master
             WHERE type='table' AND name NOT LIKE 'sqlite_%' AND name NOT LIKE 'dolt_%'
             ORDER BY name",
            &[],
        )?
        .into_iter()
        .filter_map(|r| r.get(0)?.as_str().map(|s| s.to_string()))
        .collect();

    for table in tables {
        println!("\n--- Table: {table} ---");
        let cols: Vec<String> = db
            .query(&format!("PRAGMA table_info({table})"), &[])?
            .into_iter()
            .map(|r| {
                let name = val_to_string(r.get_named("name"));
                let ty = val_to_string(r.get_named("type"));
                format!("{name}:{ty}")
            })
            .collect();
        println!("  Schema: {}", cols.join(", "));

        let rows = db.query(&format!("SELECT * FROM {table}"), &[])?;
        if rows.is_empty() {
            println!("  (0 rows)");
        } else {
            for row in rows {
                let fields: Vec<String> = row
                    .columns()
                    .iter()
                    .zip(row.values().iter())
                    .map(|(c, v)| format!("{c}={}", val_to_string(Some(v))))
                    .collect();
                println!("  {}", fields.join(" | "));
            }
        }
    }
    Ok(())
}

fn cmd_upgrade(path: &PathBuf, target: u32, simulate_fail: bool) -> AnyResult<()> {
    if !(2..=4).contains(&target) {
        return Err(format!("Unsupported target version v{target} (valid: 2, 3, 4)").into());
    }

    let db = Connection::open(path)?;
    let mut current = detect_version(&db)?;

    if current >= target {
        println!("Database is already at v{current} (target v{target}).");
        return Ok(());
    }

    while current < target {
        let next = current + 1;
        let fail_this_step = simulate_fail && next == target;

        match next {
            2 => run_step_on_branch(
                &db,
                "v2",
                "v2: Add role column and nest config_json",
                |db| migrate_v1_to_v2(db, fail_this_step),
            )?,
            3 => run_step_on_branch(
                &db,
                "v3",
                "v3: Normalize roles table, add email + FK via table rebuild",
                |db| migrate_v2_to_v3(db, fail_this_step),
            )?,
            4 => run_step_on_branch(
                &db,
                "v4",
                "v4: Decompose config_json into user_preferences + audit + drop legacy column",
                |db| migrate_v3_to_v4(db, fail_this_step),
            )?,
            _ => unreachable!(),
        }
        current = next;
    }

    println!("\nAll requested migrations complete! Database is now at `v{current}`.");
    Ok(())
}

/// Generic Dolt branch-sandbox runner: handles branching, commit, merge, tagging, and lossless rollback.
fn run_step_on_branch<F>(db: &Connection, tag: &str, commit_msg: &str, f: F) -> AnyResult<()>
where
    F: FnOnce(&Connection) -> AnyResult<()>,
{
    let mig_branch = format!("migrate-{tag}");
    println!("\n==> Starting migration to `{tag}` on branch `{mig_branch}`...");

    let _ = db.query_row("SELECT dolt_branch('-D', ?)", &[Value::from(mig_branch.as_str())]);
    db.query_row("SELECT dolt_checkout('-b', ?)", &[Value::from(mig_branch.as_str())])?;

    match f(db) {
        Ok(()) => {
            println!("  [ok] Verification passed. Committing on `{mig_branch}`...");
            db.query_row(
                "SELECT dolt_commit('-A', '-m', ?)",
                &[Value::from(commit_msg)],
            )?;
            println!("  [ok] Merging `{mig_branch}` into `main` and tagging `{tag}`...");
            db.query_row("SELECT dolt_checkout('main')", &[])?;
            db.query_row("SELECT dolt_merge(?)", &[Value::from(mig_branch.as_str())])?;
            let _ = db.query_row("SELECT dolt_tag('-d', ?)", &[Value::from(tag)]);
            db.query_row("SELECT dolt_tag(?)", &[Value::from(tag)])?;
            db.query_row("SELECT dolt_branch('-D', ?)", &[Value::from(mig_branch.as_str())])?;
            Ok(())
        }
        Err(err) => {
            eprintln!("  [FAIL] {err}");
            eprintln!("  [ROLLBACK] Discarding `{mig_branch}` and returning to `main`...");
            db.query_row("SELECT dolt_reset('--hard')", &[])?;
            db.query_row("SELECT dolt_checkout('main')", &[])?;
            db.query_row("SELECT dolt_branch('-D', ?)", &[Value::from(mig_branch.as_str())])?;
            eprintln!("  [SAFE] `main` is 100% untouched (no down.sql needed).");
            Err(err)
        }
    }
}

/// v1 -> v2: Simple DDL (ADD COLUMN) + JSON shape rewrite.
fn migrate_v1_to_v2(db: &Connection, simulate_fail: bool) -> AnyResult<()> {
    println!("  - Adding `role` column and nesting `config_json`...");
    db.execute_batch("ALTER TABLE users ADD COLUMN role TEXT NOT NULL DEFAULT 'member';")?;
    db.execute("UPDATE users SET role = 'admin' WHERE name = 'Alice'", &[])?;

    let rows = db.query("SELECT id, name, config_json FROM users ORDER BY id", &[])?;
    for row in rows {
        let id = row.get(0).and_then(|v| v.as_i64()).ok_or("missing id")?;
        let name = row.get(1).and_then(|v| v.as_str()).unwrap_or("?");
        let raw = row.get(2).and_then(|v| v.as_str()).ok_or("missing config_json")?;

        if simulate_fail && id == 2 {
            return Err(format!("Simulated v2 validation error on user id={id} ({name})").into());
        }

        let v1: ConfigV1 = serde_json::from_str(raw)?;
        let v2 = ConfigV2::from_v1(v1)?;
        db.execute(
            "UPDATE users SET config_json = ? WHERE id = ?",
            &[Value::from(serde_json::to_string(&v2)?), Value::from(id)],
        )?;
    }

    for row in db.query("SELECT config_json FROM users", &[])? {
        let raw = row.get(0).and_then(|v| v.as_str()).ok_or("missing config_json")?;
        let _: ConfigV2 = serde_json::from_str(raw)?;
    }
    Ok(())
}

/// v2 -> v3: Schema normalization!
/// Extracts string `role` into a `roles` lookup table, rebuilds `users` with a
/// foreign key (`role_id`), adds a unique `email` column, and adds an index.
fn migrate_v2_to_v3(db: &Connection, simulate_fail: bool) -> AnyResult<()> {
    println!("  - Creating normalized `roles` table with seeded permissions...");
    db.execute_batch(
        "PRAGMA foreign_keys = ON;
         CREATE TABLE roles (
             id INTEGER PRIMARY KEY,
             name TEXT UNIQUE NOT NULL,
             permissions_json TEXT NOT NULL
         );
         INSERT INTO roles (id, name, permissions_json) VALUES
             (1, 'admin',  '[\"read\",\"write\",\"delete\",\"manage_users\"]'),
             (2, 'member', '[\"read\",\"write\"]'),
             (3, 'viewer', '[\"read\"]');",
    )?;

    let before_count = scalar_i64(db, "SELECT count(*) FROM users")?;

    println!("  - Rebuilding `users` table with `email` (UNIQUE) and `role_id` (FK -> roles.id)...");
    db.execute_batch(
        "CREATE TABLE users_v3 (
             id INTEGER PRIMARY KEY,
             name TEXT NOT NULL,
             email TEXT UNIQUE NOT NULL,
             role_id INTEGER NOT NULL REFERENCES roles(id),
             config_json TEXT NOT NULL
         );
         INSERT INTO users_v3 (id, name, email, role_id, config_json)
         SELECT
             u.id,
             u.name,
             lower(u.name) || '@example.com',
             r.id,
             u.config_json
         FROM users u
         JOIN roles r ON r.name = u.role;",
    )?;

    if simulate_fail {
        return Err("Simulated v3 error AFTER creating `roles` and `users_v3`!".into());
    }

    db.execute_batch(
        "DROP TABLE users;
         ALTER TABLE users_v3 RENAME TO users;
         CREATE INDEX idx_users_role_id ON users(role_id);",
    )?;

    // Invariant checks: zero lost rows + foreign keys valid
    let after_count = scalar_i64(db, "SELECT count(*) FROM users")?;
    if before_count != after_count {
        return Err(format!("Row count mismatch: before={before_count}, after={after_count}").into());
    }
    let fk_errors = db.query("PRAGMA foreign_key_check", &[])?;
    if !fk_errors.is_empty() {
        return Err(format!("Foreign key check failed with {} violations", fk_errors.len()).into());
    }
    Ok(())
}

/// v3 -> v4: Complicated multi-table migration!
/// Decomposes monolithic `users.config_json` into a normalized `user_preferences` table,
/// validates domain rules, drops `config_json` from `users` via table rebuild,
/// and records a summary row in `migration_audit`.
fn migrate_v3_to_v4(db: &Connection, simulate_fail: bool) -> AnyResult<()> {
    println!("  - Creating `user_preferences` and `migration_audit` tables...");
    db.execute_batch(
        "PRAGMA foreign_keys = ON;
         CREATE TABLE user_preferences (
             user_id INTEGER PRIMARY KEY REFERENCES users(id),
             theme TEXT NOT NULL,
             font_size INTEGER NOT NULL,
             font_unit TEXT NOT NULL
         );
         CREATE TABLE migration_audit (
             id INTEGER PRIMARY KEY,
             version TEXT NOT NULL,
             summary TEXT NOT NULL,
             migrated_rows INTEGER NOT NULL
         );",
    )?;

    println!("  - Parsing and normalizing `users.config_json` -> `user_preferences`...");
    let allowed_themes = ["dark", "light", "solarized"];
    let rows = db.query("SELECT id, name, config_json FROM users ORDER BY id", &[])?;
    let total_users = rows.len() as i64;

    for row in rows {
        let user_id = row.get(0).and_then(|v| v.as_i64()).ok_or("missing id")?;
        let name = row.get(1).and_then(|v| v.as_str()).unwrap_or("?");
        let raw = row.get(2).and_then(|v| v.as_str()).ok_or("missing config_json")?;

        let cfg: ConfigV2 = serde_json::from_str(raw)?;
        if !allowed_themes.contains(&cfg.ui.theme.as_str()) {
            return Err(format!("Unknown theme '{}' for user {name}", cfg.ui.theme).into());
        }

        if simulate_fail && user_id == 2 {
            return Err(format!(
                "Simulated v4 error on user id={user_id} ({name}) AFTER creating 2 new tables and migrating user 1!"
            )
            .into());
        }

        db.execute(
            "INSERT INTO user_preferences (user_id, theme, font_size, font_unit) VALUES (?, ?, ?, ?)",
            &[
                Value::from(user_id),
                Value::from(cfg.ui.theme),
                Value::from(cfg.ui.font.size as i64),
                Value::from(cfg.ui.font.unit),
            ],
        )?;
    }

    println!("  - Dropping obsolete `config_json` column from `users` (table rebuild)...");
    db.execute_batch(
        "PRAGMA foreign_keys = OFF;
         CREATE TABLE users_v4 (
             id INTEGER PRIMARY KEY,
             name TEXT NOT NULL,
             email TEXT UNIQUE NOT NULL,
             role_id INTEGER NOT NULL REFERENCES roles(id)
         );
         INSERT INTO users_v4 (id, name, email, role_id)
         SELECT id, name, email, role_id FROM users;
         DROP TABLE users;
         ALTER TABLE users_v4 RENAME TO users;
         CREATE INDEX idx_users_role_id ON users(role_id);
         PRAGMA foreign_keys = ON;",
    )?;

    db.execute(
        "INSERT INTO migration_audit (id, version, summary, migrated_rows) VALUES (1, 'v4', ?, ?)",
        &[
            Value::from("Extracted config_json into user_preferences and dropped legacy column"),
            Value::from(total_users),
        ],
    )?;

    // Invariant checks: 1:1 row parity, FK integrity, and legacy column removed
    let prefs_count = scalar_i64(db, "SELECT count(*) FROM user_preferences")?;
    if prefs_count != total_users {
        return Err(format!("Parity check failed: users={total_users}, prefs={prefs_count}").into());
    }
    let fk_errors = db.query("PRAGMA foreign_key_check", &[])?;
    if !fk_errors.is_empty() {
        return Err(format!("Foreign key check failed with {} violations", fk_errors.len()).into());
    }
    let still_has_json = db
        .query("PRAGMA table_info(users)", &[])?
        .iter()
        .any(|r| r.get_named("name").and_then(|v| v.as_str()) == Some("config_json"));
    if still_has_json {
        return Err("Expected `config_json` column to be dropped".into());
    }
    Ok(())
}

fn cmd_downgrade(path: &PathBuf, target: &str) -> AnyResult<()> {
    let db = Connection::open(path)?;

    let backup_branch = "pre-rollback-backup";
    let _ = db.query_row("SELECT dolt_branch('-D', ?)", &[Value::from(backup_branch)]);
    db.query_row("SELECT dolt_branch(?)", &[Value::from(backup_branch)])?;

    db.query_row("SELECT dolt_checkout('main')", &[])?;
    db.query_row("SELECT dolt_reset('--hard', ?)", &[Value::from(target)])?;

    println!("Rolled back `main` to `{target}`.");
    println!("(Previous state saved on branch `{backup_branch}` in case you change your mind.)");
    Ok(())
}

fn cmd_diff(path: &PathBuf, from: &str, to: &str, table: &str) -> AnyResult<()> {
    if !table.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(format!("Invalid table name: {table}").into());
    }

    let db = Connection::open(path)?;
    println!("=== Row Diff: {from} -> {to} (table: {table}) ===");
    let sql = format!("SELECT * FROM dolt_diff_{table}(?, ?)");
    let rows = db.query(&sql, &[Value::from(from), Value::from(to)])?;

    if rows.is_empty() {
        println!("(no row differences)");
        return Ok(());
    }

    for row in rows {
        let diff_type = val_to_string(row.get_named("diff_type"));
        println!("\n[{diff_type}]");

        for col in row.columns() {
            let Some(field) = col.strip_prefix("from_") else {
                continue;
            };
            if field == "commit" || field == "commit_date" {
                continue;
            }
            let to_col = format!("to_{field}");
            let from_val = val_to_string(row.get_named(col));
            let to_val = val_to_string(row.get_named(&to_col));
            if from_val != to_val {
                println!("  {field}:");
                println!("    - {from_val}");
                println!("    + {to_val}");
            }
        }
    }
    Ok(())
}

fn cmd_history(path: &PathBuf) -> AnyResult<()> {
    let db = Connection::open(path)?;

    println!("=== Commits (dolt_log) ===");
    for row in db.query("SELECT commit_hash, date, message FROM dolt_log", &[])? {
        let hash = val_to_string(row.get(0));
        let short = &hash[..hash.len().min(7)];
        let date = val_to_string(row.get(1));
        let msg = val_to_string(row.get(2));
        println!("  {short}  {date}  {msg}");
    }

    println!("\n=== Branches (dolt_branches) ===");
    for row in db.query("SELECT name, hash FROM dolt_branches", &[])? {
        let name = val_to_string(row.get(0));
        let hash = val_to_string(row.get(1));
        let short = &hash[..hash.len().min(7)];
        println!("  {name} -> {short}");
    }

    println!("\n=== Tags (dolt_tags) ===");
    for row in db.query("SELECT tag_name, tag_hash FROM dolt_tags ORDER BY tag_name", &[])? {
        let name = val_to_string(row.get(0));
        let hash = val_to_string(row.get(1));
        let short = &hash[..hash.len().min(7)];
        println!("  {name} -> {short}");
    }
    Ok(())
}

fn scalar_text(db: &Connection, sql: &str) -> AnyResult<String> {
    let row = db.query_row(sql, &[])?.ok_or("query returned no rows")?;
    Ok(val_to_string(row.get(0)))
}

fn scalar_i64(db: &Connection, sql: &str) -> AnyResult<i64> {
    let row = db.query_row(sql, &[])?.ok_or("query returned no rows")?;
    row.get(0)
        .and_then(|v| v.as_i64())
        .ok_or_else(|| "expected integer result".into())
}

fn val_to_string(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => "NULL".to_string(),
        Some(Value::Integer(i)) => i.to_string(),
        Some(Value::Real(f)) => f.to_string(),
        Some(Value::Text(s)) => s.clone(),
        Some(Value::Blob(b)) => format!("<{} bytes>", b.len()),
    }
}
