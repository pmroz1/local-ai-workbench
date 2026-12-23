use anyhow::{Result, ensure};
use rusqlite::Connection;
use std::path::Path;
pub struct Store(Connection);
impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        let v: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        ensure!(v <= 1, "Database requires a newer application");
        if v == 0 {
            db.execute_batch("BEGIN; CREATE TABLE workspace(id INTEGER PRIMARY KEY CHECK(id=1), snapshot TEXT NOT NULL); PRAGMA user_version=1; COMMIT;")?;
        }
        Ok(Self(db))
    }
    pub fn read(&self) -> Result<Option<String>> {
        use rusqlite::OptionalExtension;
        Ok(self
            .0
            .query_row("SELECT snapshot FROM workspace WHERE id=1", [], |r| {
                r.get(0)
            })
            .optional()?)
    }
    pub fn save(&self, json: &str) -> Result<()> {
        self.0
            .execute("INSERT OR REPLACE INTO workspace VALUES(1,?1)", [json])?;
        Ok(())
    }
}
#[test]
fn migrate_reopen() {
    let file = std::env::temp_dir().join(format!(
        "wb-{}-{}.sqlite",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    {
        let db = Store::open(&file).unwrap();
        assert!(db.read().unwrap().is_none());
        db.save("one").unwrap();
        db.save("two").unwrap();
    }
    assert_eq!(Store::open(&file).unwrap().read().unwrap().unwrap(), "two");
    std::fs::remove_file(file).unwrap();
}
