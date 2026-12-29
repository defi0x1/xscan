//! PostgreSQL access.
use anyhow::{Context, Result};
use sqlx::{PgPool, Postgres, Transaction, pool::PoolConnection, postgres::PgPoolOptions};
use std::time::Duration;

const MAX_CONNECTIONS: u32 = 16;
/// Any fixed number: the key of the advisory lock that `Db::write` takes.
const WRITE_LOCK: i64 = 0x0078_7363_616e;

pub type Tx = Transaction<'static, Postgres>;

#[derive(Clone)]
pub struct Db(PgPool);

impl Db {
    /// Connects and brings the schema up to date.
    pub async fn connect(url: &str) -> Result<Db> {
        let pool = PgPoolOptions::new()
            .max_connections(MAX_CONNECTIONS)
            .acquire_timeout(Duration::from_secs(30))
            .connect(url)
            .await
            .context("cannot connect to PostgreSQL")?;
        sqlx::migrate!().run(&pool).await.context("database migration failed")?;
        Ok(Db(pool))
    }

    /// For reads, and for writes of a single row.
    pub async fn conn(&self) -> Result<PoolConnection<Postgres>> {
        Ok(self.0.acquire().await?)
    }

    /// For every write of more than one row. Writers run one after the other, so what one of them reads stays true until it
    /// commits, and they cannot deadlock. Readers never wait for them.
    pub async fn write(&self) -> Result<Tx> {
        let mut tx = self.0.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)").bind(WRITE_LOCK).execute(&mut *tx).await?;
        Ok(tx)
    }

    /// Several reads of one state of the database.
    pub async fn snapshot(&self) -> Result<Tx> {
        Ok(self.0.begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY").await?)
    }
}

/// For tests: `#[sqlx::test]` makes a new database with the current schema for each of them.
#[cfg(test)]
impl From<PgPool> for Db {
    fn from(pool: PgPool) -> Db {
        Db(pool)
    }
}

#[cfg(test)]
pub(crate) mod testing {
    use super::Db;
    use sqlx::{AssertSqlSafe, Decode, Postgres, Type};

    /// Runs statements without parameters.
    pub async fn exec(db: &Db, sql: &str) {
        sqlx::raw_sql(AssertSqlSafe(sql.to_string())).execute(&mut *db.conn().await.unwrap()).await.unwrap();
    }

    /// The first column of the only row.
    pub async fn get<T>(db: &Db, sql: &str) -> T
    where
        T: Type<Postgres> + for<'r> Decode<'r, Postgres> + Send + Unpin,
    {
        sqlx::query_scalar(AssertSqlSafe(sql.to_string())).fetch_one(&mut *db.conn().await.unwrap()).await.unwrap()
    }

    /// Every row of the tables as text, in a fixed order.
    pub async fn dump(db: &Db, tables: &[&str]) -> Vec<String> {
        let mut out = vec![];
        for table in tables {
            let sql = format!("SELECT r::text FROM (SELECT * FROM {table} ORDER BY 1, 2) r");
            out.extend(
                sqlx::query_scalar::<_, String>(AssertSqlSafe(sql))
                    .fetch_all(&mut *db.conn().await.unwrap())
                    .await
                    .unwrap(),
            );
        }
        out
    }
}
