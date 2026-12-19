//! PostgreSQL access: one pool, each statement prepared once per connection, and the files
//! in `migrations` applied at startup the way sqlx applied them, so either generation
//! starts against a database the other migrated.

use crate::error::{AppError, Result};
use deadpool_postgres::{
    Client, GenericClient, Manager, Pool, Runtime, StatementCache, Transaction,
};
use sha2::{Digest, Sha384};
use std::{
    collections::HashMap,
    fmt::{Display, Write as _},
    future::Future,
    path::Path,
    time::{Duration, Instant},
};
use tokio_postgres::{
    NoTls, Row,
    error::SqlState,
    types::{FromSqlOwned, ToSql},
};

/// Bounds opening a connection and waiting for a pooled one.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// sqlx sent TimeZone=UTC, so calendar arithmetic such as `NOW() - INTERVAL '7 days'` never
/// depended on the server's zone. Options in DATABASE_URL come after it and still win.
const SESSION_DEFAULTS: &str = "-c TimeZone=UTC";
/// Every statement a request or a worker runs is bounded at the database; a migration is not.
const STATEMENT_DEADLINE: &str = "-c statement_timeout=10s";
const MIGRATIONS: &str = "migrations";
/// One migration at a time, among instances that start together.
const MIGRATION_LOCK_SQL: &str = "SELECT pg_advisory_xact_lock(0)";
/// The table and its checksums as sqlx kept them.
const MIGRATION_TABLE_SQL: &str = r#"
    CREATE TABLE IF NOT EXISTS _sqlx_migrations (
        version BIGINT PRIMARY KEY,
        description TEXT NOT NULL,
        installed_on TIMESTAMPTZ NOT NULL DEFAULT now(),
        success BOOLEAN NOT NULL,
        checksum BYTEA NOT NULL,
        execution_time BIGINT NOT NULL
    )
"#;

/// The values bound to one statement, in placeholder order.
pub type Params<'a> = &'a [&'a (dyn ToSql + Sync)];

/// Applies pending migrations, then opens the pool that serves everything else.
pub async fn connect(database_url: &str, max_connections: usize) -> Result<Pool> {
    let mut postgres = database_url
        .parse::<tokio_postgres::Config>()
        .map_err(|_| AppError::Config("DATABASE_URL 必须是有效的 PostgreSQL 连接地址".into()))?;
    let session = match postgres.get_options() {
        Some(configured) => format!("{SESSION_DEFAULTS} {configured}"),
        None => SESSION_DEFAULTS.to_owned(),
    };
    postgres.options(&session);
    migrate(&postgres, Path::new(MIGRATIONS)).await?;

    postgres.options(format!("{session} {STATEMENT_DEADLINE}"));
    Pool::builder(Manager::new(postgres, NoTls))
        .max_size(max_connections)
        .runtime(Runtime::Tokio1)
        .wait_timeout(Some(CONNECT_TIMEOUT))
        .create_timeout(Some(CONNECT_TIMEOUT))
        .build()
        .map_err(|error| AppError::Config(format!("数据库连接池：{error}").into()))
}

/// A row read as a value: a tuple by its columns' positions, a struct of [`row!`] by its
/// fields' names.
pub trait FromRow: Sized {
    fn from_row(row: &Row) -> std::result::Result<Self, tokio_postgres::Error>;
}

macro_rules! tuple_from_row {
    ($($column:tt $type:ident),+) => {
        impl<$($type: FromSqlOwned),+> FromRow for ($($type,)+) {
            fn from_row(row: &Row) -> std::result::Result<Self, tokio_postgres::Error> {
                Ok(($(row.try_get($column)?,)+))
            }
        }
    };
}

tuple_from_row!(0 A);
tuple_from_row!(0 A, 1 B);
tuple_from_row!(0 A, 1 B, 2 C);
tuple_from_row!(0 A, 1 B, 2 C, 3 D);
tuple_from_row!(0 A, 1 B, 2 C, 3 D, 4 E);
tuple_from_row!(0 A, 1 B, 2 C, 3 D, 4 E, 5 F);
tuple_from_row!(0 A, 1 B, 2 C, 3 D, 4 E, 5 F, 6 G);
tuple_from_row!(0 A, 1 B, 2 C, 3 D, 4 E, 5 F, 6 G, 7 H);

/// A struct read from a row: each field from the column of its name.
macro_rules! row {
    (
        $(#[$meta:meta])*
        $vis:vis struct $name:ident {
            $($(#[$field_meta:meta])* $field_vis:vis $field:ident : $type:ty),* $(,)?
        }
    ) => {
        $(#[$meta])*
        $vis struct $name {
            $($(#[$field_meta])* $field_vis $field: $type),*
        }

        impl $crate::db::FromRow for $name {
            fn from_row(
                row: &tokio_postgres::Row,
            ) -> ::std::result::Result<Self, tokio_postgres::Error> {
                Ok(Self { $($field: row.try_get(stringify!($field))?),* })
            }
        }
    };
}
pub(crate) use row;

/// The tests empty tables, so before anything connects, the database their URL names must
/// be one meant to be thrown away.
#[cfg(test)]
pub(crate) fn assert_disposable(url: &str, prefix: &str) {
    let config = url
        .parse::<tokio_postgres::Config>()
        .expect("a PostgreSQL URL");
    let name = config.get_dbname().unwrap_or_default();
    assert!(
        name.starts_with(prefix),
        "{name} is not a {prefix}… database"
    );
}

/// What statements run on: the pool (a connection for each), a pooled connection, or a
/// transaction.
pub trait Db: Sync {
    fn fetch_all(
        &self,
        sql: &str,
        params: Params<'_>,
    ) -> impl Future<Output = Result<Vec<Row>>> + Send;

    fn fetch_one(&self, sql: &str, params: Params<'_>) -> impl Future<Output = Result<Row>> + Send;

    fn fetch_optional(
        &self,
        sql: &str,
        params: Params<'_>,
    ) -> impl Future<Output = Result<Option<Row>>> + Send;

    /// The number of rows the statement affected.
    fn run(&self, sql: &str, params: Params<'_>) -> impl Future<Output = Result<u64>> + Send;

    fn all<T: FromRow>(
        &self,
        sql: &str,
        params: Params<'_>,
    ) -> impl Future<Output = Result<Vec<T>>> + Send {
        async move {
            let rows = self.fetch_all(sql, params).await?;
            Ok(rows
                .iter()
                .map(T::from_row)
                .collect::<std::result::Result<_, _>>()?)
        }
    }

    fn one<T: FromRow>(
        &self,
        sql: &str,
        params: Params<'_>,
    ) -> impl Future<Output = Result<T>> + Send {
        async move { Ok(T::from_row(&self.fetch_one(sql, params).await?)?) }
    }

    fn optional<T: FromRow>(
        &self,
        sql: &str,
        params: Params<'_>,
    ) -> impl Future<Output = Result<Option<T>>> + Send {
        async move {
            let row = self.fetch_optional(sql, params).await?;
            Ok(row.as_ref().map(T::from_row).transpose()?)
        }
    }

    /// The first column of the one row.
    fn value<T: FromSqlOwned>(
        &self,
        sql: &str,
        params: Params<'_>,
    ) -> impl Future<Output = Result<T>> + Send {
        async move { Ok(self.fetch_one(sql, params).await?.try_get(0)?) }
    }

    /// The first column of every row.
    fn values<T: FromSqlOwned>(
        &self,
        sql: &str,
        params: Params<'_>,
    ) -> impl Future<Output = Result<Vec<T>>> + Send {
        async move {
            let rows = self.fetch_all(sql, params).await?;
            Ok(rows
                .iter()
                .map(|row| row.try_get(0))
                .collect::<std::result::Result<_, _>>()?)
        }
    }

    /// The first column of the row, if there is one.
    fn optional_value<T: FromSqlOwned>(
        &self,
        sql: &str,
        params: Params<'_>,
    ) -> impl Future<Output = Result<Option<T>>> + Send {
        async move {
            let row = self.fetch_optional(sql, params).await?;
            Ok(row.map(|row| row.try_get(0)).transpose()?)
        }
    }
}

/// A connection, or a transaction on one, with the statements it has prepared.
trait Connection: GenericClient + Sync {
    fn statement_cache(&self) -> &StatementCache;

    /// A schema change can leave a connection holding plans the server now refuses ("cached
    /// plan must not change result type"). Forgetting them lets its next use prepare afresh.
    fn forget_stale_plans(&self, error: tokio_postgres::Error) -> AppError {
        if error.code() == Some(&SqlState::FEATURE_NOT_SUPPORTED) {
            self.statement_cache().clear();
        }
        error.into()
    }
}

impl Connection for Client {
    fn statement_cache(&self) -> &StatementCache {
        &self.statement_cache
    }
}

impl Connection for Transaction<'_> {
    fn statement_cache(&self) -> &StatementCache {
        &self.statement_cache
    }
}

impl<C: Connection> Db for C {
    async fn fetch_all(&self, sql: &str, params: Params<'_>) -> Result<Vec<Row>> {
        let statement = self.prepare_cached(sql).await?;
        let rows = self.query(&statement, params).await;
        rows.map_err(|error| self.forget_stale_plans(error))
    }

    async fn fetch_one(&self, sql: &str, params: Params<'_>) -> Result<Row> {
        let statement = self.prepare_cached(sql).await?;
        let row = self.query_one(&statement, params).await;
        row.map_err(|error| self.forget_stale_plans(error))
    }

    async fn fetch_optional(&self, sql: &str, params: Params<'_>) -> Result<Option<Row>> {
        let statement = self.prepare_cached(sql).await?;
        let row = self.query_opt(&statement, params).await;
        row.map_err(|error| self.forget_stale_plans(error))
    }

    async fn run(&self, sql: &str, params: Params<'_>) -> Result<u64> {
        let statement = self.prepare_cached(sql).await?;
        let affected = self.execute(&statement, params).await;
        affected.map_err(|error| self.forget_stale_plans(error))
    }
}

/// On the pool, each statement takes a connection for itself, as sqlx's did.
impl Db for Pool {
    async fn fetch_all(&self, sql: &str, params: Params<'_>) -> Result<Vec<Row>> {
        self.get().await?.fetch_all(sql, params).await
    }

    async fn fetch_one(&self, sql: &str, params: Params<'_>) -> Result<Row> {
        self.get().await?.fetch_one(sql, params).await
    }

    async fn fetch_optional(&self, sql: &str, params: Params<'_>) -> Result<Option<Row>> {
        self.get().await?.fetch_optional(sql, params).await
    }

    async fn run(&self, sql: &str, params: Params<'_>) -> Result<u64> {
        self.get().await?.run(sql, params).await
    }
}

/// SQL put together in pieces, each value bound as the next numbered parameter.
#[derive(Default)]
pub struct QueryBuilder<'a> {
    sql: String,
    params: Vec<Box<dyn ToSql + Sync + Send + 'a>>,
}

impl<'a> QueryBuilder<'a> {
    pub fn new(sql: impl Into<String>) -> Self {
        Self {
            sql: sql.into(),
            params: Vec::new(),
        }
    }

    pub fn push(&mut self, sql: impl Display) -> &mut Self {
        let _ = write!(self.sql, "{sql}");
        self
    }

    pub fn push_bind(&mut self, value: impl ToSql + Sync + Send + 'a) -> &mut Self {
        self.params.push(Box::new(value));
        let _ = write!(self.sql, "${}", self.params.len());
        self
    }

    pub fn sql(&self) -> &str {
        &self.sql
    }

    pub fn params(&self) -> Vec<&(dyn ToSql + Sync)> {
        self.params
            .iter()
            .map(|value| value.as_ref() as &(dyn ToSql + Sync))
            .collect()
    }
}

struct Migration {
    version: i64,
    description: String,
    sql: String,
    checksum: Vec<u8>,
}

/// Applies every `<version>_<description>.sql` file not yet recorded, in version order and
/// in one transaction, on a connection of its own without the statement deadline: a schema
/// change may take longer. A recorded file must be unchanged and must have succeeded.
async fn migrate(postgres: &tokio_postgres::Config, directory: &Path) -> Result<()> {
    let migrations = read_migrations(directory)?;
    let (mut client, connection) = tokio::time::timeout(CONNECT_TIMEOUT, postgres.connect(NoTls))
        .await
        .map_err(|_| AppError::Config("数据库没有及时响应".into()))??;
    let connection = tokio::spawn(connection);

    let transaction = client.transaction().await?;
    transaction.batch_execute(MIGRATION_LOCK_SQL).await?;
    transaction.batch_execute(MIGRATION_TABLE_SQL).await?;
    let recorded = transaction
        .query(
            "SELECT version, checksum, success FROM _sqlx_migrations",
            &[],
        )
        .await?;
    let mut applied = HashMap::<i64, Vec<u8>>::new();
    for row in &recorded {
        let version = row.try_get(0)?;
        if !row.try_get::<_, bool>(2)? {
            return Err(AppError::Config(
                format!("迁移 {version} 记录为失败").into(),
            ));
        }
        applied.insert(version, row.try_get(1)?);
    }
    // A newer release may have migrated further; its schema stays compatible for a release.
    for version in applied.keys() {
        if !migrations.iter().any(|known| known.version == *version) {
            tracing::warn!(version, "database has a migration this build does not ship");
        }
    }
    for migration in &migrations {
        match applied.get(&migration.version) {
            Some(checksum) if *checksum == migration.checksum => {}
            Some(_) => {
                return Err(AppError::Config(
                    format!("迁移 {} 在执行后被改动过", migration.version).into(),
                ));
            }
            None => {
                let started = Instant::now();
                transaction.batch_execute(&migration.sql).await?;
                transaction
                    .execute(
                        r#"
                        INSERT INTO _sqlx_migrations
                            (version, description, success, checksum, execution_time)
                        VALUES ($1, $2, TRUE, $3, $4)
                        "#,
                        &[
                            &migration.version,
                            &migration.description,
                            &migration.checksum,
                            &i64::try_from(started.elapsed().as_nanos()).unwrap_or(i64::MAX),
                        ],
                    )
                    .await?;
                tracing::info!(version = migration.version, "migration applied");
            }
        }
    }
    transaction.commit().await?;

    drop(client);
    connection
        .await
        .map_err(|error| AppError::Internal(format!("迁移连接：{error}").into()))??;
    Ok(())
}

/// Every `.sql` file in the directory must be a forward migration named
/// `<integer version>_<description>.sql`, with no version used twice. Anything else is
/// refused rather than skipped, so a misnamed file cannot go unapplied.
fn read_migrations(directory: &Path) -> Result<Vec<Migration>> {
    let unreadable = |error: std::io::Error| {
        AppError::Config(format!("{} 中的迁移无法读取：{error}", directory.display()).into())
    };
    let mut migrations = Vec::<Migration>::new();
    for entry in std::fs::read_dir(directory).map_err(unreadable)? {
        let path = entry.map_err(unreadable)?.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let Some(stem) = name.strip_suffix(".sql") else {
            continue;
        };
        let (version, description) = stem
            .split_once('_')
            .and_then(|(version, description)| Some((version.parse::<i64>().ok()?, description)))
            .filter(|(_, description)| !description.is_empty() && !description.contains('.'))
            .ok_or_else(|| {
                AppError::Config(format!("迁移文件 {name} 应命名为 <版本>_<说明>.sql").into())
            })?;
        if migrations.iter().any(|known| known.version == version) {
            return Err(AppError::Config(
                format!("迁移版本 {version} 被多个文件使用").into(),
            ));
        }
        let sql = std::fs::read_to_string(&path).map_err(unreadable)?;
        migrations.push(Migration {
            version,
            description: description.replace('_', " "),
            checksum: Sha384::digest(sql.as_bytes()).to_vec(),
            sql,
        });
    }
    migrations.sort_by_key(|migration| migration.version);
    Ok(migrations)
}

#[cfg(test)]
mod tests {
    use super::{QueryBuilder, read_migrations};
    use std::path::Path;

    #[test]
    fn reads_the_shipped_migrations_as_sqlx_recorded_them() {
        let migrations = read_migrations(Path::new("migrations")).unwrap();
        let identities = migrations
            .iter()
            .map(|migration| (migration.version, migration.description.as_str()))
            .collect::<Vec<_>>();
        assert_eq!(
            identities,
            [
                (1, "schema"),
                (2, "agent key"),
                (3, "update requests"),
                (4, "body chars"),
                (5, "bookmarks"),
                (6, "uncited"),
                (7, "jobs"),
                (8, "article updates"),
            ]
        );
        // SHA-384 of the file as stored: what `_sqlx_migrations.checksum` holds.
        assert!(
            migrations
                .iter()
                .all(|migration| migration.checksum.len() == 48)
        );
    }

    #[test]
    fn refuses_sql_files_it_would_otherwise_skip_or_misread() {
        for files in [
            &["0001_ok.sql", "draft.sql"][..],
            &["0001_ok.sql", "0002_.sql"],
            &["0001_ok.sql", "0002_extra.up.sql"],
            &["0001_ok.sql", "1_same_version.sql"],
        ] {
            let directory =
                std::env::temp_dir().join(format!("news-migrations-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&directory).unwrap();
            for name in files {
                std::fs::write(directory.join(name), "SELECT 1").unwrap();
            }
            let refused = read_migrations(&directory).is_err();
            std::fs::remove_dir_all(&directory).unwrap();
            assert!(refused, "accepted {files:?}");
        }
    }

    #[test]
    fn numbers_each_bound_value_in_turn() {
        let title = String::from("a");
        let mut query = QueryBuilder::new("SELECT id FROM items WHERE title = ");
        query
            .push_bind(&title)
            .push(" AND rank > ")
            .push_bind(3_i32);
        assert_eq!(
            query.sql(),
            "SELECT id FROM items WHERE title = $1 AND rank > $2"
        );
        assert_eq!(query.params().len(), 2);
    }
}
