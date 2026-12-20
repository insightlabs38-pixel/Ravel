//! Bounded advisory timing samples for successful, uncached isolated host DAGs.
use crate::{pipeline::PipelinePlan, repository::sql_error, run_store::RunStore};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::{
    cmp::Reverse,
    io,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const WINDOW: usize = 5;
const MAX_PROFILES: usize = 128;
const MAX_TASKS: usize = 256;
const MAX_TEXT: usize = 16 << 10;
const MIN_WORK_MS: u64 = 250;
const MAX_DURATION_MS: u64 = 3_600_000;
const MAX_AGE_SECONDS: u64 = 7 * 24 * 60 * 60;
// Keep established Unix samples and tooling intact. A Windows Job is a
// different execution provider; an imported Unix hint must not rank it.
#[cfg(unix)]
const TABLE: &str = "isolated_host_timings";
#[cfg(windows)]
const TABLE: &str = "isolated_windows_timings";

fn timestamp() -> io::Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_secs())
        .map_err(io::Error::other)
}

fn table_exists(db: &Connection) -> io::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name=?1 AND type='table')",
        [TABLE],
        |row| row.get(0),
    )
    .map_err(sql_error)
}

fn load(db: &Connection, plan: &PipelinePlan) -> io::Result<Option<Vec<Vec<u64>>>> {
    if !table_exists(db)? {
        return Ok(None);
    }
    let row: Option<(Option<String>, u64)> = db
        .query_row(
            &format!(
                "SELECT CASE WHEN length(samples)<=?3 THEN samples END, updated FROM {TABLE}
         WHERE pipeline=?1 AND config=?2"
            ),
            params![&plan.pipeline.0[..], &plan.config.0[..], MAX_TEXT],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(sql_error)?;
    let Some((Some(text), updated)) = row else {
        return Ok(None);
    };
    let now = timestamp()?;
    if updated > now || now - updated > MAX_AGE_SECONDS {
        return Ok(None);
    }
    let Ok(samples) = serde_json::from_str::<Vec<Vec<u64>>>(&text) else {
        return Ok(None);
    };
    if samples.is_empty()
        || samples.len() > WINDOW
        || samples
            .iter()
            .any(|sample| !eligible(sample, plan.order.len()))
    {
        return Ok(None);
    }
    Ok(Some(samples))
}

fn eligible(sample: &[u64], expected: usize) -> bool {
    (1..=MAX_TASKS).contains(&expected)
        && sample.len() == expected
        && sample.iter().all(|n| (1..=MAX_DURATION_MS).contains(n))
        && sample.iter().sum::<u64>() >= MIN_WORK_MS
}

pub(crate) fn remember(store: &RunStore, plan: &PipelinePlan, sample: Vec<u64>) -> io::Result<()> {
    if !eligible(&sample, plan.order.len()) {
        return Ok(());
    }
    let mut db = store.connection()?;
    // This is a hint. Never wait for the normal Run writer budget here.
    db.busy_timeout(Duration::from_millis(50))
        .map_err(sql_error)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sql_error)?;
    tx.execute_batch(&format!(
        "CREATE TABLE IF NOT EXISTS {TABLE}(
            pipeline BLOB NOT NULL CHECK(length(pipeline)=32),
            config BLOB NOT NULL CHECK(length(config)=32),
            samples TEXT NOT NULL CHECK(length(samples)<=16384),
            updated INTEGER NOT NULL,
            PRIMARY KEY(pipeline,config)
        ) WITHOUT ROWID, STRICT;"
    ))
    .map_err(sql_error)?;
    let mut history = load(&tx, plan)?.unwrap_or_default();
    if history.len() == WINDOW {
        history.remove(0);
    }
    history.push(sample);
    let text = serde_json::to_string(&history).map_err(io::Error::other)?;
    if text.len() > MAX_TEXT {
        return Ok(());
    }
    tx.execute(
        &format!("INSERT INTO {TABLE} VALUES(?1,?2,?3,?4)
         ON CONFLICT(pipeline,config) DO UPDATE SET samples=excluded.samples,updated=excluded.updated"),
        params![&plan.pipeline.0[..], &plan.config.0[..], text, timestamp()?],
    ).map_err(sql_error)?;
    tx.execute(
        &format!("DELETE FROM {TABLE} WHERE (pipeline,config) IN
         (SELECT pipeline,config FROM {TABLE} ORDER BY updated DESC,pipeline,config LIMIT -1 OFFSET ?1)"),
        [MAX_PROFILES],
    ).map_err(sql_error)?;
    tx.commit().map_err(sql_error)
}

pub(crate) fn order(
    db: &Connection,
    plan: &PipelinePlan,
    dependencies: &[Vec<usize>],
) -> io::Result<Option<Vec<usize>>> {
    Ok(load(db, plan)?.and_then(|sample| rank(&sample, dependencies)))
}

fn rank(samples: &[Vec<u64>], dependencies: &[Vec<usize>]) -> Option<Vec<usize>> {
    if samples.len() < 3 || dependencies.is_empty() || dependencies.iter().all(Vec::is_empty) {
        return None;
    }
    let mut cost = Vec::with_capacity(dependencies.len());
    for n in 0..dependencies.len() {
        let mut local = samples.iter().map(|row| row[n]).collect::<Vec<_>>();
        local.sort_unstable();
        let median = local[local.len() / 2];
        // With a full window, one preemption or unusually warm invocation
        // should not veto an otherwise stable majority. Persistent spread
        // still retains the incumbent scheduler.
        let edge = usize::from(local.len() == WINDOW);
        if local[local.len() - 1 - edge] - local[edge] > median.div_ceil(2).max(25) {
            return None;
        }
        cost.push(median);
    }
    let mut suffix = cost.clone();
    for node in (0..dependencies.len()).rev() {
        for &prerequisite in &dependencies[node] {
            // Frozen plan order is topological. Fall back instead of making
            // a different scheduling promise if that changes.
            if prerequisite >= node {
                return None;
            }
            suffix[prerequisite] = suffix[prerequisite].max(cost[prerequisite] + suffix[node]);
        }
    }
    let mut order: Vec<_> = (0..dependencies.len()).collect();
    order.sort_unstable_by_key(|&n| (Reverse(suffix[n]), n));
    Some(order)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_needs_repeated_exact_scoped_samples_and_ignores_invalid_rows() {
        use crate::{object::blob_id, pipeline::Pipeline};
        let root = tempfile::tempdir().unwrap();
        let store = RunStore::open(root.path(), true).unwrap();
        let definition = Pipeline::parse(
            r#"
            schema=1
            name="history"
            isolated_jobs=2
            [[tasks]]
            name="a"
            argv=["true"]
            [[tasks]]
            name="z"
            argv=["true"]
            [[tasks]]
            name="tail"
            argv=["true"]
            needs=["z"]
        "#,
        )
        .unwrap();
        let mut plan = PipelinePlan {
            order: definition.order().unwrap(),
            pipeline: definition.identity().unwrap(),
            definition,
            config: blob_id(b"exact machinery"),
            content: blob_id(b"snapshot tree"),
            history: blob_id(b"snapshot history"),
        };
        assert_eq!(plan.order, ["a", "z", "tail"]);
        let db = store.connection().unwrap();
        let graph = vec![vec![], vec![], vec![1]];
        remember(&store, &plan, vec![1, 1, 1]).unwrap();
        assert!(!table_exists(&db).unwrap());
        for n in 1..=3 {
            remember(&store, &plan, vec![180, 120, 125]).unwrap();
            assert_eq!(order(&db, &plan, &graph).unwrap().is_some(), n == 3);
        }
        assert_eq!(order(&db, &plan, &graph).unwrap(), Some(vec![1, 0, 2]));
        let config = plan.config;
        plan.config = blob_id(b"other machinery");
        assert!(order(&db, &plan, &graph).unwrap().is_none());
        plan.config = config;
        db.execute(&format!("UPDATE {TABLE} SET samples='[]'"), [])
            .unwrap();
        assert!(order(&db, &plan, &graph).unwrap().is_none());
    }

    #[test]
    fn timing_namespace_does_not_import_another_provider() {
        let db = Connection::open_in_memory().unwrap();
        let other = if cfg!(windows) {
            "isolated_host_timings"
        } else {
            "isolated_windows_timings"
        };
        db.execute(&format!("CREATE TABLE {other}(ignored INTEGER)"), [])
            .unwrap();
        assert!(!table_exists(&db).unwrap());
        db.execute(&format!("CREATE TABLE {TABLE}(ignored INTEGER)"), [])
            .unwrap();
        assert!(table_exists(&db).unwrap());
    }

    #[test]
    fn weights_prioritize_work_downstream_and_unstable_samples_fall_back() {
        let edges = vec![vec![], vec![], vec![], vec![2], vec![3]];
        let clean = vec![vec![110, 110, 95, 120, 105]; 5];
        assert_eq!(rank(&clean, &edges).unwrap(), [2, 3, 0, 1, 4]);
        assert!(rank(&clean[..2], &edges).is_none());
        let mut changing = clean;
        changing[4][3] = 400;
        assert!(rank(&changing, &edges).is_some());
        changing[3][3] = 340;
        assert!(rank(&changing, &edges).is_none());
    }
}
