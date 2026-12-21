use super::{Schedule, Severity, paired, test_loader};
use mallard_protocol::transforms::{CreateTransform, Trigger};
use mallard_server::{
    load::{Loader, execute, scheduler, trigger},
    transforms::{Definition, catalog, queue},
};
use std::{fs, os::unix::fs::symlink, path::PathBuf, time::Duration};

async fn poll(app: &Loader) -> (String, Option<i64>, i64) {
    let mut pg = app.db.acquire().await.unwrap();
    let run = queue::enqueue(&mut pg, "test/sample", Trigger::Manual, "test", &[])
        .await
        .unwrap();
    let claim = trigger::claim(app).await.unwrap().unwrap();
    assert_eq!(claim.id, run);
    let result = execute::execute(app, run, &claim.definition).await;
    scheduler::finish(app, claim, result).await.unwrap();
    sqlx::query_as(
        "SELECT coalesce(r.error, r.state), r.files_loaded, t.failures
         FROM transform_runs r JOIN transforms t ON t.id=r.transform WHERE r.id=$1",
    )
    .bind(run)
    .fetch_one(&mut *pg)
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn empty_scan_recovers_only_listing_failures() {
    let Some(app) = test_loader().await else {
        return;
    };
    let def = paired();
    let mut pg = app.db.acquire().await.unwrap();
    catalog::save(&mut pg, &def, None, "test").await.unwrap();
    let files = PathBuf::from(std::env::var_os("MALLARD_LOCAL_SAMPLE_PATH").unwrap()).join("files");
    let cycle = files.join("cycle");
    let two = files.join("two");
    fs::remove_file(&two).unwrap();
    assert_eq!(poll(&app).await, ("succeeded".into(), Some(1), 0));
    symlink(".", &cycle).unwrap();
    for failures in 1..=2 {
        let (error, _, count) = poll(&app).await;
        assert!(error.starts_with("list prefix "), "{error}");
        assert_eq!(count, failures);
        assert!(
            trigger::blocked(&app)
                .await
                .unwrap()
                .contains("test/sample")
        );
    }
    fs::remove_file(&cycle).unwrap();
    assert_eq!(poll(&app).await, ("succeeded".into(), Some(0), 0));
    assert!(trigger::blocked(&app).await.unwrap().is_empty());
    let recovered = sqlx::query_scalar::<_, bool>(
        "SELECT last_success_at > last_failure_at AND snapshot_id IS NOT NULL
         FROM transforms WHERE id='test/sample'",
    );
    assert!(recovered.fetch_one(&mut *pg).await.unwrap());

    fs::copy(files.join("one"), &two).unwrap();
    let (error, _, _) = poll(&app).await;
    assert!(error.contains("Check ids returned rows"), "{error}");
    fs::remove_file(&two).unwrap();
    symlink(".", &cycle).unwrap();
    assert_eq!(poll(&app).await.2, 2);
    fs::remove_file(&cycle).unwrap();
    assert_eq!(poll(&app).await, ("succeeded".into(), Some(0), 1));
    assert_eq!(poll(&app).await, ("succeeded".into(), Some(0), 1));
    assert!(
        trigger::blocked(&app)
            .await
            .unwrap()
            .contains("test/sample")
    );
    fs::write(two, r#"{"id":"two","model":"m"}"#).unwrap();
    assert_eq!(poll(&app).await, ("succeeded".into(), Some(1), 0));
    assert!(trigger::blocked(&app).await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn alternating_schedules_do_not_starve_older_work() {
    let Some(app) = test_loader().await else {
        return;
    };
    let conn = app.lake.connection().unwrap();
    let mut pg = app.db.acquire().await.unwrap();
    let every = Schedule::Every { seconds: 600 };
    for (name, select, schedule) in [
        ("first", "SELECT 1 AS n", every.clone()),
        ("second", "SELECT 1 AS n", every.clone()),
        ("third", "SELECT 1 AS n", every),
        (
            "joined",
            "SELECT * FROM first JOIN second USING(n)",
            Schedule::After,
        ),
    ] {
        let spec = CreateTransform {
            project: "test".into(),
            name: name.into(),
            lake_schema: "main".into(),
            sql: format!("CREATE OR REPLACE TABLE {name} AS {select}"),
            source: None,
            checks: vec![],
            schedule,
        };
        let def = Definition::build(&conn, spec).unwrap();
        catalog::save(&mut pg, &def, None, "test").await.unwrap();
    }
    for name in [
        "test/first",
        "test/second",
        "test/third",
        "test/first",
        "test/joined",
    ] {
        let claim = trigger::claim(&app).await.unwrap().unwrap();
        assert_eq!(claim.definition.id(), name);
        sqlx::query("UPDATE transforms SET next_run_at=next_run_at-interval '6 minutes'")
            .execute(&mut *pg)
            .await
            .unwrap();
        sqlx::query("UPDATE transform_runs SET queued_at=queued_at-interval '6 minutes' WHERE state='queued'")
            .execute(&mut *pg)
            .await
            .unwrap();
        let out = execute::execute(&app, claim.id, &claim.definition)
            .await
            .unwrap();
        scheduler::finish(&app, claim, Ok(out)).await.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn committed_final_batch_recovers_and_empty_poll_keeps_copies_unblocked() {
    let Some(app) = test_loader().await else {
        return;
    };
    let app = std::sync::Arc::new(app);
    let db = &app.db;
    super::seed(db).await;
    let mut claim = trigger::claim(&app).await.unwrap().unwrap();
    claim.definition.spec.checks[0].severity = Severity::Warn;
    let mut pg = db.acquire().await.unwrap();
    catalog::save(&mut pg, &claim.definition, Some(1), "test")
        .await
        .unwrap();
    scheduler::finish(&app, claim, Err(anyhow::anyhow!("previous failure")))
        .await
        .unwrap();
    queue::enqueue(&mut pg, "test/sample", Trigger::Manual, "test", &[])
        .await
        .unwrap();
    let claim = trigger::claim(&app).await.unwrap().unwrap();
    let out = execute::execute(&app, claim.id, &claim.definition)
        .await
        .unwrap();
    assert_eq!(out.files, Some(2));
    assert!(out.warning);
    let poll = queue::enqueue(&mut pg, "test/sample", Trigger::Edit, "test", &[])
        .await
        .unwrap();
    let done = async {
        while !sqlx::query_scalar::<_, bool>(
            "SELECT state='succeeded' AND files_loaded=0 FROM transform_runs WHERE id=$1",
        )
        .bind(poll)
        .fetch_one(&mut *pg)
        .await
        .unwrap()
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::select! {
        result = scheduler::run(app.clone()) => panic!("loader stopped: {result:?}"),
        result = tokio::time::timeout(Duration::from_secs(10), done) => result.unwrap(),
    }
    let current: bool = sqlx::query_scalar(
        "SELECT r.state='succeeded' AND t.failures=0 AND t.warning AND t.snapshot_id=$2
            AND t.successful=r.inputs AND t.listed_at IS NOT NULL AND c.attempted_at <= (SELECT started_at FROM transform_runs WHERE id=$3)
         FROM transform_runs r JOIN transforms t ON r.transform=t.id
         JOIN transform_copies c ON t.id=ANY(c.members) WHERE r.id=$1",
    )
    .bind(claim.id)
    .bind(out.snapshot)
    .bind(poll)
    .fetch_one(db)
    .await
    .unwrap();
    assert!(current);
}
