use std::collections::HashMap;

use mallard_protocol::activity::{Activity, Call, CallerActivity, HOURS, LabelCount, MINUTES};
use sqlx::Row;
use time::OffsetDateTime;

use super::History;

const RECENT: usize = 20;
const CALLER_RECENT: usize = 10;
const LABELS: usize = 5;

impl History {
    pub async fn activity(&self, up_since: OffsetDateTime) -> anyhow::Result<Activity> {
        let now: OffsetDateTime = sqlx::query_scalar("SELECT now()")
            .fetch_one(&self.db)
            .await?;

        let mut per_minute = vec![0; MINUTES];
        let minutes = sqlx::query(
            "SELECT floor(extract(epoch FROM $1 - at) / 60)::int AS ago, count(*)::int AS calls
             FROM query_log WHERE at > $1 - interval '1 hour' AND at <= $1 GROUP BY 1",
        )
        .bind(now)
        .fetch_all(&self.db)
        .await?;
        for row in minutes {
            let ago: i32 = row.try_get("ago")?;
            if let Some(slot) = MINUTES.checked_sub(ago as usize + 1) {
                per_minute[slot] = row.try_get::<i32, _>("calls")? as u32;
            }
        }

        let p95_ms: Option<f64> = sqlx::query_scalar(
            "SELECT percentile_cont(0.95) WITHIN GROUP (ORDER BY ms)
             FROM query_log WHERE at > $1 - interval '1 hour' AND at <= $1",
        )
        .bind(now)
        .fetch_one(&self.db)
        .await?;

        let mut callers: HashMap<String, CallerActivity> = HashMap::new();
        let hours = sqlx::query(
            "SELECT caller, floor(extract(epoch FROM $1 - at) / 3600)::int AS ago, count(*)::int AS calls
             FROM query_log WHERE at > $1 - interval '24 hours' AND at <= $1 GROUP BY 1, 2",
        )
        .bind(now)
        .fetch_all(&self.db)
        .await?;
        for row in hours {
            let caller: String = row.try_get("caller")?;
            let ago: i32 = row.try_get("ago")?;
            let calls = row.try_get::<i32, _>("calls")? as u32;
            let entry = callers
                .entry(caller.clone())
                .or_insert_with(|| CallerActivity {
                    caller,
                    calls: 0,
                    per_hour: vec![0; HOURS],
                    labels: vec![],
                    recent: vec![],
                });
            entry.calls += calls;
            if let Some(slot) = HOURS.checked_sub(ago as usize + 1) {
                entry.per_hour[slot] += calls;
            }
        }

        let labels = sqlx::query(
            "SELECT caller, label, count(*)::int AS calls FROM query_log
             WHERE at > $1 - interval '24 hours' AND at <= $1 AND label IS NOT NULL
             GROUP BY 1, 2 ORDER BY 3 DESC, 2",
        )
        .bind(now)
        .fetch_all(&self.db)
        .await?;
        for row in labels {
            let caller: String = row.try_get("caller")?;
            if let Some(entry) = callers.get_mut(&caller)
                && entry.labels.len() < LABELS
            {
                entry.labels.push(LabelCount {
                    label: row.try_get("label")?,
                    calls: row.try_get::<i32, _>("calls")? as u32,
                });
            }
        }

        let calls = sqlx::query(
            "SELECT at, caller, label, sql, rows, ms, cached FROM (
                 SELECT q.at, q.caller, q.label, left(s.sql, 200) AS sql, q.rows, q.ms, q.cached,
                        row_number() OVER (PARTITION BY q.caller ORDER BY q.at DESC) AS n
                 FROM query_log q
                 LEFT JOIN journey_steps s ON s.journey_id = q.journey_id AND s.step = q.step
                 WHERE q.at > $1 - interval '24 hours' AND q.at <= $1
             ) newest WHERE n <= $2 ORDER BY at DESC",
        )
        .bind(now)
        .bind(RECENT as i64)
        .fetch_all(&self.db)
        .await?;
        let mut recent = Vec::with_capacity(RECENT);
        for row in calls {
            let call = Call {
                at: row.try_get("at")?,
                caller: row.try_get("caller")?,
                label: row.try_get("label")?,
                sql: row.try_get("sql")?,
                rows: row.try_get("rows")?,
                ms: row.try_get("ms")?,
                cached: row.try_get("cached")?,
            };
            if let Some(entry) = callers.get_mut(&call.caller)
                && entry.recent.len() < CALLER_RECENT
            {
                entry.recent.push(call.clone());
            }
            if recent.len() < RECENT {
                recent.push(call);
            }
        }

        let mut callers: Vec<_> = callers.into_values().collect();
        callers.sort_by(|a, b| b.calls.cmp(&a.calls).then_with(|| a.caller.cmp(&b.caller)));
        Ok(Activity {
            up_since,
            now,
            per_minute,
            p95_ms: p95_ms.map(|ms| ms.round() as i64),
            callers,
            recent,
        })
    }
}
