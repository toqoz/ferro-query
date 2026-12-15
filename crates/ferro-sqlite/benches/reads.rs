//! Compare the same cached indexed query and snapshot on one file.
use ferro_sqlite::{
    Config, Database, Result,
    rusqlite::{self, Connection, Row},
};
use std::{hint::black_box, time::Instant};

const SQL: &str = "SELECT id, title FROM docs WHERE id>=? ORDER BY id LIMIT 250";
fn row(r: &Row<'_>) -> rusqlite::Result<(i64, String)> {
    Ok((r.get(0)?, r.get(1)?))
}
fn main() -> Result<()> {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("benchmark.sqlite");
    let db = Database::open(
        &file,
        Config::default(),
        &["CREATE TABLE docs(id INTEGER PRIMARY KEY,title TEXT);
        WITH RECURSIVE n(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM n WHERE i<9999)
        INSERT INTO docs SELECT i,printf('Document %d',i) FROM n;"],
    )?;
    let mut raw = Connection::open(&file)?;
    raw.pragma_update(None, "query_only", true)?;
    let mut times = [Vec::new(), Vec::new()];
    for i in 0..1100 {
        let key = (i * 101 % 9750) as i64;
        let mut previous = None;
        for path in [i % 2, 1 - i % 2] {
            let start = Instant::now();
            let rows = if path == 0 {
                let tx = raw.transaction()?;
                let rows = tx
                    .prepare_cached(SQL)?
                    .query_map([key], row)?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                tx.commit()?;
                rows
            } else {
                db.read(|r| r.query(SQL, [key], row))?
            };
            let elapsed = start.elapsed();
            assert_eq!(rows.len(), 250);
            if let Some(ref other) = previous {
                assert_eq!(other, &rows);
            }
            if i >= 100 {
                times[path].push(elapsed.as_nanos());
            }
            previous = Some(black_box(rows));
        }
    }
    for (name, mut samples) in ["rusqlite", "ferro-sqlite"].into_iter().zip(times) {
        samples.sort_unstable();
        println!(
            "{name}: p50/p95/p99 ns = {}/{}/{}",
            samples[499], samples[949], samples[989]
        );
    }
    Ok(())
}
