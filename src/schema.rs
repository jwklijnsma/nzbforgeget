//! The SQLite tables.

use laravel::db;

const TABLES: &[&str] = &[
    // key_hash: SHA-256 of the API key, so the database never holds a usable key.
    "CREATE TABLE IF NOT EXISTS users (id INTEGER PRIMARY KEY, username VARCHAR(64) NOT NULL UNIQUE, \
     key_hash VARCHAR(64) NOT NULL UNIQUE, is_admin BOOLEAN NOT NULL)",
    // AUTOINCREMENT: an id is never used twice, Sonarr and Radarr remember them.
    "CREATE TABLE IF NOT EXISTS jobs (id INTEGER PRIMARY KEY AUTOINCREMENT, user_id INTEGER NOT NULL, \
     name VARCHAR(512) NOT NULL, category VARCHAR(64) NOT NULL, priority INTEGER NOT NULL, \
     status VARCHAR(16) NOT NULL, source VARCHAR(8) NOT NULL, token VARCHAR(64) NOT NULL UNIQUE, \
     params JSON NOT NULL, total_bytes BIGINT NOT NULL, done_bytes BIGINT NOT NULL, \
     failed_bytes BIGINT NOT NULL, files INTEGER NOT NULL, damaged BOOLEAN NOT NULL, \
     par_status VARCHAR(16) NOT NULL, unpack_status VARCHAR(16) NOT NULL, move_status VARCHAR(16) NOT NULL, \
     delete_status VARCHAR(16) NOT NULL, dest_dir VARCHAR(1024), message VARCHAR(512), \
     hidden BOOLEAN NOT NULL, added_at BIGINT NOT NULL, finished_at BIGINT)",
    // The users single sign-on made. A login never becomes a user that was made with an API key.
    "CREATE TABLE IF NOT EXISTS sso_users (user_id INTEGER PRIMARY KEY)",
    "CREATE INDEX IF NOT EXISTS ix_jobs_status ON jobs (status)",
    "CREATE INDEX IF NOT EXISTS ix_jobs_user ON jobs (user_id)",
];

pub async fn statement(sql: &'static str) -> laravel::Result<()> {
    db::default_connection()?.query(sql).statement().await?;
    Ok(())
}

pub async fn create() -> laravel::Result<()> {
    // Readers keep going while the downloader writes.
    statement("PRAGMA journal_mode=WAL").await?;
    for sql in TABLES {
        statement(sql).await?;
    }
    Ok(())
}
