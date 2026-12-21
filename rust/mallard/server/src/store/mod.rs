mod activity;
mod history;

mod journeys;

pub use history::{History, QueryRecord};

pub use journeys::{JourneyError, Journeys, owner_filter};

use anyhow::{Context, bail};
use sqlx::{PgPool, postgres::PgPoolOptions};

static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

pub async fn connect(url: &str) -> anyhow::Result<PgPool> {
    connect_pool(url, 8).await
}

pub async fn connect_pool(url: &str, connections: u32) -> anyhow::Result<PgPool> {
    PgPoolOptions::new()
        .max_connections(connections)
        .connect(url)
        .await
        .context("Cannot connect to PostgreSQL. Check MALLARD_DATABASE_URL, the database credentials and \
            connectivity")
}

pub async fn migrate(db: &PgPool) -> anyhow::Result<()> {
    let mut conn = db.acquire().await?;
    sqlx::query("SET ROLE analytics_owner")
        .execute(&mut *conn)
        .await?;
    let outcome = MIGRATOR.run(&mut *conn).await.context(
        "Loader could not apply the PostgreSQL migrations. Check the migration error and database \
        permissions",
    );
    sqlx::query("RESET ROLE").execute(&mut *conn).await?;
    outcome
}

pub async fn check_migrations(db: &PgPool) -> anyhow::Result<()> {
    let applied: Vec<i64> =
        sqlx::query_scalar("SELECT version FROM _sqlx_migrations WHERE success ORDER BY version")
            .fetch_all(db)
            .await
            .context(
                "Cannot read the applied PostgreSQL migrations. Start the loader to apply them and \
                check the query role’s read access",
            )?;
    let expected: Vec<i64> = MIGRATOR.iter().map(|m| m.version).collect();
    if applied != expected {
        bail!(
            "PostgreSQL migrations differ from this build. Applied {applied:?}, expected \
                {expected:?}. Verify the database and run the matching loader before starting the \
                query process."
        );
    }
    Ok(())
}
