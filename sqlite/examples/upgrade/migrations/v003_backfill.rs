use whit_sqlite::{Result, Session, rusqlite::params};

pub fn migrate(tx: &mut Session<'_>) -> Result<()> {
    let rows = tx.query("SELECT id, title FROM books", [], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
    })?;
    for (id, title) in rows {
        tx.execute(
            "UPDATE books SET sort_key = ? WHERE id = ?",
            params![title.trim().to_ascii_lowercase(), id],
        )?;
    }
    Ok(())
}
