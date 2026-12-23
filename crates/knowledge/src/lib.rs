pub mod rag;
mod retrieval;
pub use retrieval::*;
// Profile-local document storage. Imported files are never modified.
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, params};
use std::{io::Read, path::Path};

pub struct Library {
    db: Connection,
}
#[derive(Clone, Debug)]
pub struct Collection {
    pub id: i64,
    pub name: String,
    pub space: String,
    pub docs: Vec<Document>,
}
#[derive(Clone, Debug)]
pub struct Document {
    pub id: i64,
    pub path: String,
    pub chunks: usize,
    pub indexed: usize,
}
struct Chunk {
    page: usize,
    number: usize,
    text: String,
}

fn split(text: &str, page: usize, out: &mut Vec<Chunk>) -> Result<()> {
    let mut rest = text.trim();
    let mut number = 0;
    while !rest.is_empty() {
        ensure!(out.len() < 20000, "Document exceeds 20,000 passages");
        let limit = rest.char_indices().nth(1100).map_or(rest.len(), |(i, _)| i);
        let mut end = limit;
        if limit < rest.len()
            && let Some(i) = rest[..limit].rfind(char::is_whitespace)
            && i > limit / 2
        {
            end = i
        }
        number += 1;
        out.push(Chunk {
            page,
            number,
            text: rest[..end].trim().to_owned(),
        });
        if end == rest.len() {
            break;
        }
        let start = rest[..end]
            .char_indices()
            .rev()
            .nth(119)
            .map_or(end, |(i, _)| i);
        rest = rest[start..].trim_start();
    }
    Ok(())
}
fn extract(path: &Path) -> Result<Vec<Chunk>> {
    const MAX: u64 = 64 * 1024 * 1024;
    let file = std::fs::File::open(path)?;
    ensure!(file.metadata()?.is_file(), "Select a regular file");
    let mut raw = Vec::new();
    file.take(MAX + 1).read_to_end(&mut raw)?;
    ensure!(raw.len() as u64 <= MAX, "File exceeds 64 MiB");
    let mut chunks = vec![];
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "pdf" => {
            let pdf = lopdf::Document::load_mem(&raw).context("Unable to parse PDF")?;
            ensure!(!pdf.is_encrypted(), "Unlock the PDF before importing");
            let pages = pdf.get_pages();
            ensure!(pages.len() <= 3000, "PDF exceeds 3,000 pages");
            for page in pages.keys() {
                let text = pdf
                    .extract_text_with_limit(&[*page], 16 * 1024 * 1024)
                    .with_context(|| format!("Extraction failed on page {page}"))?;
                split(&text, *page as usize, &mut chunks)?;
            }
        }
        "txt" | "md" | "markdown" | "csv" | "log" => {
            let text = std::str::from_utf8(&raw)
                .context("Convert the text file to UTF-8 before importing")?;
            ensure!(
                !text.contains('\0'),
                "Binary or UTF-16 input is unsupported"
            );
            split(text.trim_start_matches('\u{feff}'), 0, &mut chunks)?;
        }
        _ => bail!("Choose a PDF, TXT, Markdown, CSV or LOG file"),
    }
    ensure!(
        !chunks.is_empty(),
        "No extractable text. Scanned pages require OCR before import."
    );
    Ok(chunks)
}
impl Library {
    pub fn passages(
        &self,
        collection: i64,
        document: i64,
        offset: usize,
    ) -> Result<Vec<workbench_core::Source>> {
        let mut q=self.db.prepare("SELECT d.path,p.page,p.num,p.body FROM passages p JOIN documents d ON d.id=p.document WHERE d.collection=? AND d.id=? ORDER BY p.id LIMIT 20 OFFSET ?")?;
        Ok(q.query_map(params![collection, document, offset], |r| {
            Ok(workbench_core::Source {
                path: r.get(0)?,
                page: r.get(1)?,
                chunk: r.get(2)?,
                text: r.get(3)?,
                score: 0.,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
    }
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA busy_timeout=5000;")?;
        let version: u32 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        ensure!(
            version <= 1,
            "Knowledge database requires a newer application"
        );
        if version == 0 {
            db.execute_batch("BEGIN IMMEDIATE;
CREATE TABLE collections(id INTEGER PRIMARY KEY AUTOINCREMENT,name TEXT NOT NULL UNIQUE COLLATE NOCASE,space TEXT NOT NULL DEFAULT '');
CREATE TABLE documents(id INTEGER PRIMARY KEY AUTOINCREMENT,collection INTEGER NOT NULL REFERENCES collections(id) ON DELETE CASCADE,path TEXT NOT NULL,UNIQUE(collection,path));
CREATE TABLE passages(id INTEGER PRIMARY KEY AUTOINCREMENT,document INTEGER NOT NULL REFERENCES documents(id) ON DELETE CASCADE,page INTEGER NOT NULL,num INTEGER NOT NULL,body TEXT NOT NULL,vector BLOB);
CREATE INDEX by_doc ON passages(document);
INSERT INTO collections(name) VALUES('Library');
PRAGMA user_version=1; COMMIT;")?;
        }
        Ok(Self { db })
    }
    pub fn collections(&self) -> Result<Vec<Collection>> {
        let mut q = self
            .db
            .prepare("SELECT id,name,space FROM collections ORDER BY id")?;
        let mut rows = q
            .query_map([], |r| {
                Ok(Collection {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    space: r.get(2)?,
                    docs: vec![],
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut docs=self.db.prepare("SELECT d.id,d.path,count(p.id),count(p.vector) FROM documents d LEFT JOIN passages p ON d.id=p.document WHERE d.collection=? GROUP BY d.id ORDER BY d.id")?;
        for c in &mut rows {
            c.docs = docs
                .query_map([c.id], |r| {
                    Ok(Document {
                        id: r.get(0)?,
                        path: r.get(1)?,
                        chunks: r.get(2)?,
                        indexed: r.get(3)?,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?;
        }
        Ok(rows)
    }
    pub fn create(&self, name: &str) -> Result<i64> {
        let name = name.trim();
        ensure!(
            !name.is_empty() && name.len() <= 120,
            "Name must be 1–120 bytes"
        );
        self.db
            .execute("INSERT INTO collections(name) VALUES(?)", [name])
            .context("Could not create collection. Choose a unique name.")?;
        Ok(self.db.last_insert_rowid())
    }
    pub fn remove_collection(&self, id: i64) -> Result<()> {
        ensure!(
            self.db.execute(
                "DELETE FROM collections WHERE id=? AND (SELECT count(*) FROM collections)>1",
                [id]
            )? == 1,
            "Keep at least one collection"
        );
        Ok(())
    }
    pub fn remove_document(&mut self, collection: i64, id: i64) -> Result<()> {
        let tx = self.db.transaction()?;
        ensure!(
            tx.execute(
                "DELETE FROM documents WHERE collection=? AND id=?",
                [collection, id]
            )? == 1,
            "Document not found"
        );
        tx.execute(
            "UPDATE collections SET space='' WHERE id=? AND NOT EXISTS (SELECT 1 FROM documents WHERE collection=?)",
            [collection, collection],
        )?;
        tx.commit()?;
        Ok(())
    }
    pub fn import(&mut self, collection: i64, path: &Path) -> Result<usize> {
        ensure!(path.is_absolute(), "Enter an absolute file path");
        let chunks = extract(path)?;
        let name = path.to_str().context("Unsupported path encoding")?;
        let tx = self.db.transaction()?;
        tx.execute(
            "DELETE FROM documents WHERE collection=? AND path=?",
            params![collection, name],
        )?;
        tx.execute(
            "INSERT INTO documents(collection,path) VALUES(?,?)",
            params![collection, name],
        )?;
        let doc = tx.last_insert_rowid();
        {
            let mut insert =
                tx.prepare("INSERT INTO passages(document,page,num,body) VALUES(?,?,?,?)")?;
            for chunk in &chunks {
                insert.execute(params![doc, chunk.page, chunk.number, chunk.text])?;
            }
        }
        tx.commit()?;
        Ok(chunks.len())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pdf_pages() -> Result<()> {
        let rows = extract(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/field-notes.pdf"))?;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].page, 2);
        assert!(rows[1].text.contains("Vienna"));
        assert!(rows[0].text.contains("rainwater"));
        Ok(())
    }
    #[test]
    fn unicode_overlap() -> Result<()> {
        let mut rows = vec![];
        split(&"漢".repeat(2150), 0, &mut rows)?;
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[2].text.chars().count(), 190);
        Ok(())
    }
    #[test]
    fn persistence_and_rollback() -> Result<()> {
        let folder = tempfile::tempdir()?;
        let db = folder.path().join("test.sqlite");
        let file = folder.path().join("notes.md");
        let mut lib = Library::open(&db)?;
        let other = lib.create("Work")?;
        assert!(lib.create("work").is_err());
        std::fs::write(&file, "Café")?;
        lib.import(other, &file)?;
        lib.import(other, &file)?;
        std::fs::write(&file, [0xff, 0xff])?;
        assert!(lib.import(other, &file).is_err());
        drop(lib);
        let lib = Library::open(&db)?;
        let rows = lib.collections()?;
        assert!(rows[0].docs.is_empty());
        assert_eq!(rows[1].docs.len(), 1);
        lib.remove_collection(other)?;
        assert_eq!(
            lib.db.query_row("SELECT count(*) FROM passages", [], |r| r
                .get::<_, usize>(0))?,
            0
        );
        assert!(file.exists());
        Ok(())
    }
}
