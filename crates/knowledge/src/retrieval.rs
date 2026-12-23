use super::*;
use serde::{Deserialize, Serialize};
use workbench_core::{Backend, Source};
use workbench_providers::{EmbeddingProvider, Provider};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub kind: Backend,
    pub port: u16,
    pub model: String,
    pub limit: usize,
    pub min_score: f32,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            kind: Backend::LmStudio,
            port: 1234,
            model: "text-embedding-nomic-embed-text-v1.5".into(),
            limit: 4,
            min_score: 0.0,
        }
    }
}
impl Settings {
    pub fn key(&self) -> String {
        format!(
            "{} :{} / {}",
            self.kind.label(),
            self.port,
            self.model.trim()
        )
    }
    pub fn provider(&self) -> Result<Provider> {
        ensure!(
            self.port > 0 && !self.model.trim().is_empty(),
            "Set an embedding port and model"
        );
        Provider::connect(self.kind, self.port)
    }
    fn input(&self, text: &str, query: bool) -> String {
        if self.model.to_lowercase().contains("nomic-embed") {
            format!(
                "{}: {text}",
                if query {
                    "search_query"
                } else {
                    "search_document"
                }
            )
        } else {
            text.to_owned()
        }
    }
}
fn normalize(mut v: Vec<f32>) -> Result<Vec<f32>> {
    ensure!(
        !v.is_empty() && v.len() <= 32768,
        "Unsupported embedding dimension"
    );
    let len = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    ensure!(len.is_finite() && len > 0.0, "Invalid embedding norm");
    for x in &mut v {
        *x /= len
    }
    Ok(v)
}
impl Library {
    fn space(&self, id: i64) -> Result<String> {
        Ok(self
            .db
            .query_row("SELECT space FROM collections WHERE id=?", [id], |r| {
                r.get(0)
            })?)
    }
    pub fn clear_vectors(&mut self, id: i64) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute(
            "UPDATE passages SET vector=NULL WHERE document IN(SELECT id FROM documents WHERE collection=?)",
            [id],
        )?;
        tx.execute("UPDATE collections SET space='' WHERE id=?", [id])?;
        tx.commit()?;
        Ok(())
    }
    pub async fn index(
        &mut self,
        id: i64,
        settings: &Settings,
        provider: &impl EmbeddingProvider,
        progress: impl Fn(usize, usize),
    ) -> Result<usize> {
        let space = self.space(id)?;
        let key = settings.key();
        ensure!(
            space.is_empty() || space == key,
            "Clear this collection’s embeddings before changing models"
        );
        let total: usize = self.db.query_row(
            "SELECT count(*) FROM passages p JOIN documents d ON p.document=d.id WHERE d.collection=? AND p.vector IS NULL",
            [id],
            |r| r.get(0),
        )?;
        let mut done = 0;
        let mut after = 0i64;
        progress(done, total);
        while done < total {
            let rows = self
                .db
                .prepare(
                    "SELECT p.id,p.body FROM passages p JOIN documents d ON p.document=d.id WHERE d.collection=? AND p.vector IS NULL AND p.id>? ORDER BY p.id LIMIT 8",
                )?
                .query_map([id, after], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            ensure!(!rows.is_empty(), "Collection changed during indexing");
            let inputs = rows
                .iter()
                .map(|(_, text)| settings.input(text, false))
                .collect::<Vec<_>>();
            let vectors = provider.embed(settings.model.trim(), &inputs).await?;
            ensure!(vectors.len() == rows.len(), "Wrong number of embeddings");
            let tx = self.db.transaction()?;
            let mut dimension: Option<usize> = tx.query_row(
                "SELECT (SELECT length(p.vector)/4 FROM passages p JOIN documents d ON d.id=p.document WHERE d.collection=? AND p.vector IS NOT NULL LIMIT 1)",
                [id],
                |r| r.get(0),
            )?;
            for ((passage, _), v) in rows.iter().zip(vectors) {
                let v = normalize(v)?;
                ensure!(
                    *dimension.get_or_insert(v.len()) == v.len(),
                    "Embedding dimension changed. Clear the index and rebuild it"
                );
                let blob: Vec<u8> = v.iter().flat_map(|x| x.to_le_bytes()).collect();
                ensure!(
                    tx.execute(
                        "UPDATE passages SET vector=? WHERE id=? AND vector IS NULL",
                        params![blob, passage]
                    )? == 1,
                    "Passage changed"
                );
            }
            tx.execute(
                "UPDATE collections SET space=? WHERE id=?",
                params![key, id],
            )?;
            tx.commit()?;
            after = rows.last().unwrap().0;
            done += rows.len();
            progress(done, total)
        }
        Ok(done)
    }
    pub async fn search(
        &mut self,
        id: i64,
        settings: &Settings,
        provider: &impl EmbeddingProvider,
        query: &str,
    ) -> Result<Vec<Source>> {
        ensure!(!query.trim().is_empty(), "Enter a question");
        let space = self.space(id)?;
        ensure!(!space.is_empty(), "Index this collection first");
        ensure!(
            space == settings.key(),
            "This collection uses {space}. Restore those settings or rebuild the index."
        );
        let (count, indexed): (usize, usize) = self.db.query_row(
            "SELECT count(*),count(p.vector) FROM passages p JOIN documents d ON d.id=p.document WHERE d.collection=?",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        ensure!(
            count > 0 && count == indexed,
            "Index the remaining passages before searching"
        );
        let mut vectors = provider
            .embed(settings.model.trim(), &[settings.input(query.trim(), true)])
            .await?;
        ensure!(vectors.len() == 1, "Expected a single query embedding");
        let query = normalize(vectors.pop().unwrap())?;
        let limit = settings.limit.clamp(1, 12);
        let mut best: Vec<Source> = Vec::new();
        let mut statement = self
            .db
            .prepare("SELECT d.path,p.page,p.num,p.body,p.vector FROM passages p JOIN documents d ON p.document=d.id WHERE d.collection=? ORDER BY p.id")?;
        let mut rows = statement.query([id])?;
        while let Some(row) = rows.next()? {
            let data = row.get_ref(4)?.as_blob()?;
            ensure!(
                data.len() == query.len() * 4,
                "Query dimension mismatch. Rebuild the index"
            );
            let score = query
                .iter()
                .zip(data.chunks_exact(4))
                .map(|(x, b)| x * f32::from_le_bytes(b.try_into().unwrap()))
                .sum::<f32>()
                .clamp(-1., 1.);
            if !score.is_finite() || score < settings.min_score {
                continue;
            }
            let pos = best.partition_point(|hit| hit.score >= score);
            if pos < limit {
                best.insert(
                    pos,
                    Source {
                        score,
                        path: row.get(0)?,
                        page: row.get(1)?,
                        chunk: row.get(2)?,
                        text: row.get(3)?,
                    },
                );
                best.truncate(limit)
            }
        }
        Ok(best)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    struct Fixture;
    impl EmbeddingProvider for Fixture {
        async fn embed(&self, _: &str, inputs: &[String]) -> Result<Vec<Vec<f32>>> {
            Ok(inputs
                .iter()
                .map(|s| {
                    if s.contains("Vienna") || s.contains("rail") {
                        vec![0., 3.]
                    } else {
                        vec![2., 0.]
                    }
                })
                .collect())
        }
    }
    fn sample() -> Result<(tempfile::TempDir, Library)> {
        let dir = tempfile::tempdir()?;
        let mut lib = Library::open(&dir.path().join("knowledge.sqlite"))?;
        lib.import(
            1,
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/field-notes.pdf"),
        )?;
        Ok((dir, lib))
    }
    #[tokio::test]
    async fn ranking_isolation_and_reindex() -> Result<()> {
        let (dir, mut lib) = sample()?;
        let mut settings = Settings::default();
        assert_eq!(lib.index(1, &settings, &Fixture, |_, _| {}).await?, 2);
        assert_eq!(lib.index(1, &settings, &Fixture, |_, _| {}).await?, 0);
        drop(lib);
        let mut lib = Library::open(&dir.path().join("knowledge.sqlite"))?;
        settings.min_score = 0.5;
        let hits = lib.search(1, &settings, &Fixture, "rail").await?;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].page, 2);
        assert_eq!(hits[0].score, 1.);
        let other = lib.create("other")?;
        assert!(
            lib.search(other, &settings, &Fixture, "rail")
                .await
                .is_err()
        );
        settings.port += 1;
        assert!(lib.search(1, &settings, &Fixture, "rail").await.is_err());
        lib.clear_vectors(1)?;
        assert_eq!(lib.collections()?[0].docs[0].indexed, 0);
        Ok(())
    }
    #[test]
    fn bad_vectors() {
        assert!(normalize(vec![]).is_err());
        assert!(normalize(vec![0.]).is_err());
        assert!(normalize(vec![f32::NAN]).is_err());
    }
    #[tokio::test]
    #[ignore = "Requires LM Studio on port 1234 and local Nomic embed"]
    async fn live_knowledge() -> Result<()> {
        let (_dir, mut lib) = sample()?;
        let settings = Settings::default();
        let p = settings.provider()?;
        assert_eq!(lib.index(1, &settings, &p, |_, _| {}).await?, 2);
        for (q, page) in [
            ("What time does the railway service leave?", 2),
            ("How are the fruit trees watered?", 1),
        ] {
            let hits = lib.search(1, &settings, &p, q).await?;
            println!(
                "{q} {:?}",
                hits.iter().map(|h| (h.page, h.score)).collect::<Vec<_>>()
            );
            assert_eq!(hits[0].page, page);
        }
        Ok(())
    }

    #[tokio::test]
    async fn cancelled_batch_resumes() -> Result<()> {
        struct Stall(std::sync::atomic::AtomicBool);
        impl EmbeddingProvider for Stall {
            async fn embed(&self, model: &str, inputs: &[String]) -> Result<Vec<Vec<f32>>> {
                if self.0.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    return std::future::pending().await;
                }
                Fixture.embed(model, inputs).await
            }
        }
        let (dir, mut lib) = sample()?;
        let file = dir.path().join("long.txt");
        std::fs::write(&file, "words ".repeat(2000))?;
        lib.import(1, &file)?;
        let s = Settings::default();
        let stalled = Stall(false.into());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::select! {
        _ = async {while let Some(n)=rx.recv().await{if n==8{return}}}=>{},
        r = lib.index(1,&s,&stalled,|n,_|{let _=tx.send(n);})=>panic!("expected a paused batch {r:?}")
        }
        let docs = &lib.collections()?[0].docs;
        assert_eq!(docs.iter().map(|d| d.indexed).sum::<usize>(), 8);
        assert!(lib.search(1, &s, &Fixture, "rail").await.is_err());
        assert_eq!(
            lib.index(1, &s, &Fixture, |_, _| {}).await?,
            docs.iter().map(|d| d.chunks).sum::<usize>() - 8
        );
        assert_eq!(lib.passages(1, docs[0].id, 0)?[1].page, 2);
        for d in docs {
            lib.remove_document(1, d.id)?;
        }
        assert!(lib.space(1)?.is_empty());
        Ok(())
    }
}
