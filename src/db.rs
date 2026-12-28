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
        Ok(Db(Arc::new(Mutex::new(conn))))
    }
    /// For tests.
    pub fn memory() -> Db { Db::open(":memory:").expect("in-memory db") }
    pub fn with<T>(&self, f: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
        f(&mut self.0.lock().expect("db mutex poisoned"))
    }
}
