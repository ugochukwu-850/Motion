use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptSegment {
    pub id: i64,
    pub session_id: String,
    pub ts: i64,
    pub source: String,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchResult {
    pub segment: TranscriptSegment,
    pub rank: f32,
}

pub struct TranscriptIndex {
    db: Arc<Mutex<Connection>>,
}

impl TranscriptIndex {
    pub fn new() -> Result<Self, String> {
        let db_path = get_db_path();
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let conn = Connection::open(&db_path).map_err(|e| e.to_string())?;

        conn.execute_batch(
            "CREATE VIRTUAL TABLE IF NOT EXISTS transcripts USING fts5(
                session_id,
                source,
                text,
                ts UNINDEXED
            );
            CREATE TABLE IF NOT EXISTS segments(
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL,
                ts INTEGER NOT NULL,
                source TEXT NOT NULL,
                text TEXT NOT NULL
            );"
        ).map_err(|e| e.to_string())?;

        Ok(Self {
            db: Arc::new(Mutex::new(conn)),
        })
    }

    pub fn index_session(&self, session_dir: &PathBuf) -> Result<usize, String> {
        let session_id = session_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("unknown")
            .to_string();

        let transcript_path = session_dir.join("transcript.jsonl");
        if !transcript_path.exists() {
            return Ok(0);
        }

        let content = std::fs::read_to_string(&transcript_path).map_err(|e| e.to_string())?;
        let mut count = 0;

        let db = self.db.lock().map_err(|e| e.to_string())?;

        for line in content.lines() {
            if line.trim().is_empty() {
                continue;
            }
            let entry: serde_json::Value = serde_json::from_str(line).map_err(|e| e.to_string())?;

            let ts = entry["ts"].as_i64().unwrap_or(0);
            let source = entry["source"].as_str().unwrap_or("unknown");
            let text = entry["text"].as_str().unwrap_or("");

            if text.is_empty() {
                continue;
            }

            db.execute(
                "INSERT INTO segments (session_id, ts, source, text) VALUES (?1, ?2, ?3, ?4)",
                params![session_id, ts, source, text],
            ).map_err(|e| e.to_string())?;

            db.execute(
                "INSERT INTO transcripts (session_id, ts, source, text) VALUES (?1, ?2, ?3, ?4)",
                params![session_id, ts, source, text],
            ).map_err(|e| e.to_string())?;

            count += 1;
        }

        Ok(count)
    }

    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<SearchResult>, String> {
        let db = self.db.lock().map_err(|e| e.to_string())?;

        let mut stmt = db.prepare(
            "SELECT s.id, s.session_id, s.ts, s.source, s.text
             FROM segments s
             JOIN transcripts t ON s.session_id = t.session_id AND s.text = t.text
             WHERE transcripts MATCH ?1
             ORDER BY rank
             LIMIT ?2"
        ).map_err(|e| e.to_string())?;

        let results = stmt.query_map(params![query, limit as i64], |row| {
            Ok(TranscriptSegment {
                id: row.get(0)?,
                session_id: row.get(1)?,
                ts: row.get(2)?,
                source: row.get(3)?,
                text: row.get(4)?,
            })
        })
        .map_err(|e| e.to_string())?
        .filter_map(|r| r.ok())
        .enumerate()
        .map(|(i, segment)| SearchResult {
            segment,
            rank: 1.0 / (i as f32 + 1.0),
        })
        .collect();

        Ok(results)
    }

    #[allow(dead_code)]
    pub fn list_sessions(&self) -> Result<Vec<String>, String> {
        let db = self.db.lock().map_err(|e| e.to_string())?;

        let mut stmt = db.prepare(
            "SELECT DISTINCT session_id FROM segments ORDER BY session_id DESC"
        ).map_err(|e| e.to_string())?;

        let sessions = stmt.query_map([], |row| row.get(0))
            .map_err(|e| e.to_string())?
            .filter_map(|r| r.ok())
            .collect();

        Ok(sessions)
    }
}

fn get_db_path() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("motion")
        .join("transcripts.db")
}

pub fn create_index() -> Result<Arc<Mutex<TranscriptIndex>>, String> {
    let index = TranscriptIndex::new()?;
    Ok(Arc::new(Mutex::new(index)))
}
