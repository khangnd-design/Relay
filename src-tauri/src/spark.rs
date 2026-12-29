use crate::{
    providers::ModelResult,
    util::{self, err, text, R},
};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
const INSTRUCTIONS:&str="You are a text-only adviser in Relay. You have no tools, web access or file access. Do not claim to have inspected or changed files, run commands or used tools. Answer in the language of the latest request.";
#[derive(Clone)]
pub struct Spark {
    base: PathBuf,
    key: Arc<String>,
}
fn month() -> String {
    chrono::Local::now().format("%Y-%m").to_string()
}
fn cost(inputs: i64, outputs: i64, cached: i64) -> i64 {
    ((inputs - cached) * 125 + cached * 15 + outputs * 425 + 99) / 100
}
impl Spark {
    pub fn new(base: PathBuf, key: String) -> R<Self> {
        let s = Self {
            base,
            key: Arc::new(key),
        };
        s.db()?.execute_batch("CREATE TABLE IF NOT EXISTS settings(id INTEGER PRIMARY KEY CHECK(id=1),enabled INTEGER NOT NULL CHECK(enabled IN(0,1)),cents INTEGER NOT NULL CHECK(cents>=0));INSERT OR IGNORE INTO settings VALUES(1,0,0);CREATE TABLE IF NOT EXISTS monthly(month TEXT PRIMARY KEY,used INTEGER NOT NULL CHECK(used>=0),held INTEGER NOT NULL CHECK(held>=0));").map_err(err)?;
        Ok(s)
    }
    fn db(&self) -> R<Connection> {
        let c = Connection::open(self.base.join("meta_spark.sqlite3")).map_err(err)?;
        c.busy_timeout(Duration::from_secs(2)).map_err(err)?;
        Ok(c)
    }
    fn state(&self, db: &Connection) -> R<Value> {
        db.query_row("SELECT enabled,cents,coalesce(used,0),coalesce(held,0) FROM settings LEFT JOIN monthly ON monthly.month=? WHERE settings.id=1",[month()],|r|Ok(json!({"enabled":r.get::<_,bool>(0)?,"limitCents":r.get::<_,i64>(1)?,"usedMicros":r.get::<_,i64>(2)?,"heldMicros":r.get::<_,i64>(3)?,"month":month(),"hasKey":!self.key.is_empty()}))).map_err(err)
    }
    pub fn status(&self) -> R<Value> {
        self.state(&self.db()?)
    }
    pub fn configure(&self, p: &Value) -> R<Value> {
        let enabled = p["enabled"]
            .as_bool()
            .ok_or("Trạng thái API không hợp lệ.")?;
        let cents = p["limitCents"]
            .as_i64()
            .filter(|n| *n >= 0 && *n <= 900719925474)
            .ok_or("Ngân sách phải là số xu USD nguyên không âm.")?;
        if enabled && (cents == 0 || self.key.is_empty()) {
            return Err("Hãy đặt ngân sách và META_MODEL_API_KEY rồi mở lại Relay.".into());
        }
        self.db()?
            .execute(
                "UPDATE settings SET enabled=?,cents=? WHERE id=1",
                params![enabled, cents],
            )
            .map_err(err)?;
        self.status()
    }
    fn reserve(&self, inputs: i64) -> R<(String, i64, i64)> {
        let mut db = self.db()?;
        let tx = db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(err)?;
        let s = self.state(&tx)?;
        if s["enabled"] != true || self.key.is_empty() {
            return Err("Muse Spark chưa được bật hoặc thiếu khóa API.".into());
        }
        let remaining = s["limitCents"].as_i64().unwrap() * 10000
            - s["usedMicros"].as_i64().unwrap()
            - s["heldMicros"].as_i64().unwrap();
        let output = 4096
            .min(1_048_576 - inputs)
            .min((100 * remaining - inputs * 125) / 425);
        if output < 16 {
            return Err("Ngân sách Muse Spark không đủ cho yêu cầu này.".into());
        }
        let amount = cost(inputs, output, 0);
        let month = month();
        tx.execute("INSERT INTO monthly VALUES(?,0,?) ON CONFLICT(month) DO UPDATE SET held=held+excluded.held",params![month,amount]).map_err(err)?;
        tx.commit().map_err(err)?;
        Ok((month, amount, output))
    }
    fn settle(&self, r: &(String, i64, i64), actual: i64) -> R<()> {
        if self
            .db()?
            .execute(
                "UPDATE monthly SET held=held-?,used=used+? WHERE month=? AND held>=?",
                params![r.1, actual, r.0, r.1],
            )
            .map_err(err)?
            != 1
        {
            return Err("Không tìm thấy khoản dự phòng API.".into());
        }
        Ok(())
    }
    pub fn run(&self, prompt: &str, cancel: Arc<AtomicBool>) -> ModelResult {
        let mut held = false;
        let result = (|| {
            if cancel.load(Ordering::SeqCst) {
                return Err("Đã dừng.".into());
            }
            let input = util::redact(&if self.key.is_empty() {
                prompt.to_string()
            } else {
                prompt.replace(self.key.as_str(), "[đã ẩn]")
            });
            let inputs = (INSTRUCTIONS.len() + input.len() + 256) as i64;
            if inputs > 1_048_560 {
                return Err("Vượt cửa sổ ngữ cảnh Muse Spark.".into());
            }
            let r = self.reserve(inputs)?;
            if cancel.load(Ordering::SeqCst) {
                self.settle(&r, 0)?;
                return Err("Đã dừng.".into());
            }
            held = true;
            let v = crate::muse::request(
                "https://api.meta.ai/v1/responses",
                Some(
                    json!({"model":crate::muse::MODEL,"instructions":INSTRUCTIONS,"tools":[],"store":false,"service_tier":"default","input":input,"max_output_tokens":r.2}),
                ),
                Some(self.key.as_ref().clone()),
                cancel.clone(),
                120,
                2_000_000,
            )?;
            let status = v["status"].as_u64().unwrap_or(0);
            if status != 200 {
                if [400, 401, 403, 404, 405, 413, 415, 422, 429].contains(&status) {
                    self.settle(&r, 0)?;
                    held = false;
                }
                return Err(format!("Meta Model API từ chối yêu cầu (HTTP {status})."));
            }
            let data = &v["data"];
            let usage = &data["usage"];
            let n = |k| {
                usage[k]
                    .as_i64()
                    .filter(|v| *v >= 0)
                    .ok_or("Số token không hợp lệ.")
            };
            let i = n("input_tokens")?;
            let o = n("output_tokens")?;
            let cached = usage["input_tokens_details"]["cached_tokens"]
                .as_i64()
                .unwrap_or(0);
            if i == 0
                || i > 1_048_576
                || o > r.2
                || cached < 0
                || cached > i
                || i + o > 1_048_576
                || usage["total_tokens"].as_i64().is_some_and(|t| t != i + o)
                || !["completed", "incomplete", "failed", "cancelled"]
                    .contains(&text(data, "status"))
            {
                return Err("Chưa xác nhận được chi phí Muse Spark.".into());
            }
            self.settle(&r, cost(i, o, cached))?;
            held = false;
            if !["completed", "incomplete"].contains(&text(data, "status"))
                || !data["error"].is_null()
            {
                return Err("Muse Spark chưa hoàn thành yêu cầu.".into());
            }
            let mut answer = vec![];
            if let Some(rows) = data["output"].as_array() {
                for item in rows {
                    if item["type"] == "message" && item["role"] == "assistant" {
                        if let Some(parts) = item["content"].as_array() {
                            for part in parts {
                                if part["type"] == "output_text" {
                                    if let Some(s) = part["text"].as_str() {
                                        answer.push(s);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if answer.is_empty() {
                return Err("Muse Spark không trả văn bản.".into());
            }
            let mut answer = answer.join("\n").replace(self.key.as_str(), "[đã ẩn]");
            if data["status"] == "incomplete" {
                answer.push_str("\n\n[Phản hồi chưa hoàn tất.]");
            }
            Ok(answer)
        })();
        if cancel.load(Ordering::SeqCst) {
            return ModelResult::new("cancelled", "");
        }
        match result {
            Ok(s) => ModelResult::new("ok", s),
            Err(e) => ModelResult::new(
                "error",
                if held {
                    "Chưa xác nhận được chi phí Muse Spark. Relay vẫn giữ khoản dự phòng.".into()
                } else {
                    e
                },
            ),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disabled_api_has_no_network_side_effects() {
        let t = tempfile::tempdir().unwrap();
        let s = Spark::new(t.path().into(), String::new()).unwrap();
        assert_eq!(s.status().unwrap()["enabled"], false);
        assert!(s.reserve(100).is_err());
    }
    #[test]
    fn reservations_survive_restart_and_prevent_overspending() {
        let t = tempfile::tempdir().unwrap();
        let s = Spark::new(t.path().into(), "test-only".into()).unwrap();
        s.configure(&json!({"enabled":true,"limitCents":1}))
            .unwrap();
        let r = s.reserve(100).unwrap();
        assert!(s.status().unwrap()["heldMicros"].as_i64().unwrap() > 0);
        let s2 = Spark::new(t.path().into(), "test-only".into()).unwrap();
        assert!(s2.reserve(100).is_err());
        s.settle(&r, 0).unwrap();
        assert_eq!(s2.status().unwrap()["heldMicros"], 0);
    }
}
