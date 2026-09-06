use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::audio::index::TranscriptIndex;
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize)]
pub struct MeetingAskResponse {
    pub answer: String,
    pub citations: Vec<Citation>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Citation {
    pub session_id: String,
    pub timestamp_ms: i64,
    pub source: String,
    pub text: String,
}

pub struct LLMClient {
    api_key: String,
    model: String,
    base_url: String,
}

impl LLMClient {
    pub fn new() -> Result<Self, String> {
        let api_key = std::env::var("OPENAI_API_KEY")
            .or_else(|_| std::env::var("LLM_API_KEY"))
            .unwrap_or_default();

        let model = std::env::var("LLM_MODEL")
            .unwrap_or_else(|_| "gpt-4o-mini".to_string());

        let base_url = std::env::var("LLM_BASE_URL")
            .unwrap_or_else(|_| "https://api.openai.com/v1".to_string());

        Ok(Self {
            api_key,
            model,
            base_url,
        })
    }

    pub fn ask(&self, context: &str, question: &str) -> Result<String, String> {
        if self.api_key.is_empty() {
            return Ok(format!(
                "I found relevant transcript segments but cannot access the LLM API. \
                Set OPENAI_API_KEY or LLM_API_KEY environment variable.\n\n\
                Relevant segments:\n{}",
                context
            ));
        }

        let prompt = format!(
            "Based on the following transcript segments from a meeting, answer the user's question. \
            Include specific timestamps and sources (microphone/system) in your answer.\n\n\
            Transcript segments:\n{}\n\n\
            Question: {}",
            context, question
        );

        let body = serde_json::json!({
            "model": self.model,
            "messages": [
                {"role": "system", "content": "You are a helpful assistant that analyzes meeting transcripts. Always cite specific timestamps and sources when referencing content."},
                {"role": "user", "content": prompt}
            ],
            "max_tokens": 1024,
            "temperature": 0.3,
        });

        let url = format!("{}/chat/completions", self.base_url);
        let body_str = serde_json::to_string(&body).map_err(|e| e.to_string())?;
        let mut response = ureq::post(&url)
            .header("Authorization", &format!("Bearer {}", self.api_key))
            .header("Content-Type", "application/json")
            .send(&body_str)
            .map_err(|e| format!("API request failed: {}", e))?;

        let body_bytes = response.body_mut().read_to_vec().map_err(|e| format!("Failed to read response: {}", e))?;
        let body_text = String::from_utf8(body_bytes).map_err(|e| format!("Invalid UTF8: {}", e))?;
        let json: serde_json::Value = serde_json::from_str(&body_text).map_err(|e| format!("Invalid JSON: {}", e))?;

        let answer = json["choices"][0]["message"]["content"]
            .as_str()
            .unwrap_or("No answer generated")
            .to_string();

        Ok(answer)
    }
}

pub fn answer_question(
    index: &Arc<Mutex<TranscriptIndex>>,
    session_id: Option<&str>,
    question: &str,
) -> Result<MeetingAskResponse, String> {
    let index = index.lock().map_err(|e| e.to_string())?;

    let search_results = if let Some(sid) = session_id {
        index.search(&format!("session_id:{} {}", sid, question), 10)?
    } else {
        index.search(question, 10)?
    };

    if search_results.is_empty() {
        return Ok(MeetingAskResponse {
            answer: "No relevant transcript segments found.".to_string(),
            citations: vec![],
        });
    }

    let context = search_results
        .iter()
        .map(|r| format!(
            "[{} @ {:.1}s, {}] {}",
            r.segment.session_id,
            r.segment.ts as f64 / 1000.0,
            r.segment.source,
            r.segment.text
        ))
        .collect::<Vec<_>>()
        .join("\n");

    let llm = LLMClient::new()?;
    let answer = llm.ask(&context, question)?;

    let citations = search_results
        .into_iter()
        .take(5)
        .map(|r| Citation {
            session_id: r.segment.session_id,
            timestamp_ms: r.segment.ts,
            source: r.segment.source,
            text: r.segment.text,
        })
        .collect();

    Ok(MeetingAskResponse { answer, citations })
}

pub fn index_all_sessions(
    index: &Arc<Mutex<TranscriptIndex>>,
) -> Result<usize, String> {
    let sessions_dir = dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("motion")
        .join("sessions");

    if !sessions_dir.exists() {
        return Ok(0);
    }

    let index = index.lock().map_err(|e| e.to_string())?;
    let mut total = 0;

    for entry in std::fs::read_dir(&sessions_dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if path.is_dir() {
            total += index.index_session(&path)?;
        }
    }

    Ok(total)
}
