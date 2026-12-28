use anyhow::Result;
use rusqlite::Connection;
use std::sync::{Arc, Mutex};

/// One SQLite connection behind a mutex. Never hold it across an await.
#[derive(Clone)]
pub struct Db(Arc<Mutex<Connection>>);

impl Db {
    pub fn open(path: &str) -> Result<Db> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.execute_batch(include_str!("schema.sql"))?;
        // CREATE TABLE IF NOT EXISTS leaves the table of an older database as it is.
        for column in ["viewed_at", "gap_from", "gap_to"] {
            if !conn.prepare("SELECT 1 FROM pragma_table_info('tokens') WHERE name = ?1")?.exists([column])? {
                conn.execute_batch(&format!("ALTER TABLE tokens ADD COLUMN {column} INTEGER"))?;
            }
        }
        Ok(Db(Arc::new(Mutex::new(conn))))
    }
    /// For tests.
    pub fn memory() -> Db { Db::open(":memory:").expect("in-memory db") }
    pub fn with<T>(&self, f: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
        f(&mut self.0.lock().expect("db mutex poisoned"))
    }
}
