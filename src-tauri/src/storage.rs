use crate::util::{err, redact, short, R};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};
use uuid::Uuid;

#[derive(Clone)]
pub struct Store {
    pub base: PathBuf,
}
pub fn key(path: &str) -> String {
    if path.is_empty() {
        return ":direct:".into();
    }
    let p = fs::canonicalize(path).unwrap_or_else(|_| PathBuf::from(path));
    let p = p.to_string_lossy().trim_start_matches(r"\\?\").to_string();
    if cfg!(windows) {
        p.replace('/', r"\").to_lowercase()
    } else {
        p
    }
}
impl Store {
    pub fn new(base: PathBuf) -> R<Self> {
        fs::create_dir_all(&base).map_err(err)?;
        let store = Self { base };
        for name in [
            "history.sqlite3",
            "direct_chat.sqlite3",
            "orchestrator.sqlite3",
            "project_state.sqlite3",
            "meta_spark.sqlite3",
        ] {
            let path = store.base.join(name);
            if path.is_file() {
                let backup = store.base.join(format!("{name}.before-rust.sqlite3"));
                if !backup.exists() {
                    let db = Connection::open(&path).map_err(err)?;
                    db.busy_timeout(Duration::from_secs(10)).map_err(err)?;
                    let temporary = tempfile::NamedTempFile::new_in(&store.base).map_err(err)?;
                    db.execute(
                        "VACUUM INTO ?",
                        [temporary.path().to_string_lossy().as_ref()],
                    )
                    .map_err(err)?;
                    temporary.as_file().sync_all().map_err(err)?;
                    temporary.persist_noclobber(backup).map_err(err)?;
                }
            }
        }
        for direct in [false, true] {
            let db = store.db(direct)?;
            db.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE IF NOT EXISTS projects(id TEXT PRIMARY KEY,path TEXT NOT NULL,opened INTEGER NOT NULL,notes TEXT NOT NULL DEFAULT '',default_updated INTEGER NOT NULL DEFAULT 0); CREATE TABLE IF NOT EXISTS conversations(id TEXT PRIMARY KEY,project TEXT NOT NULL REFERENCES projects(id),title TEXT NOT NULL DEFAULT '',created TEXT NOT NULL DEFAULT (datetime('now','localtime')),updated INTEGER NOT NULL); CREATE TABLE IF NOT EXISTS messages(id INTEGER PRIMARY KEY,project TEXT NOT NULL REFERENCES projects(id),role TEXT NOT NULL CHECK(role IN ('user','assistant','system')),text TEXT NOT NULL,provider TEXT NOT NULL DEFAULT '',created TEXT NOT NULL DEFAULT (datetime('now','localtime')),conversation TEXT NOT NULL DEFAULT '');").map_err(err)?;
            for (table, col, sql) in [
                (
                    "messages",
                    "conversation",
                    "ALTER TABLE messages ADD COLUMN conversation TEXT NOT NULL DEFAULT ''",
                ),
                (
                    "projects",
                    "default_updated",
                    "ALTER TABLE projects ADD COLUMN default_updated INTEGER NOT NULL DEFAULT 0",
                ),
            ] {
                let mut q = db
                    .prepare(&format!("PRAGMA table_info({table})"))
                    .map_err(err)?;
                let columns = q
                    .query_map([], |r| r.get::<_, String>(1))
                    .map_err(err)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(err)?;
                if !columns.iter().any(|s| s == col) {
                    db.execute(sql, []).map_err(err)?;
                }
            }
            db.execute_batch("CREATE INDEX IF NOT EXISTS by_conv ON messages(project,conversation,id); CREATE INDEX IF NOT EXISTS conv_by_project ON conversations(project,updated DESC);").map_err(err)?;
            if direct {
                db.execute(
                    "INSERT OR IGNORE INTO projects(id,path,opened) VALUES(':direct:','',0)",
                    [],
                )
                .map_err(err)?;
            }
        }
        store.named("orchestrator.sqlite3")?.execute_batch("CREATE TABLE IF NOT EXISTS boards(project TEXT PRIMARY KEY,data TEXT NOT NULL); CREATE TABLE IF NOT EXISTS recipes(id TEXT PRIMARY KEY,data TEXT NOT NULL);").map_err(err)?;
        store.named("project_state.sqlite3")?.execute_batch("CREATE TABLE IF NOT EXISTS checkpoints(project TEXT PRIMARY KEY,data TEXT NOT NULL);").map_err(err)?;
        Ok(store)
    }
    pub fn named(&self, name: &str) -> R<Connection> {
        let db = Connection::open(self.base.join(name)).map_err(err)?;
        db.busy_timeout(Duration::from_secs(10)).map_err(err)?;
        db.execute_batch("PRAGMA foreign_keys=ON;").map_err(err)?;
        Ok(db)
    }
    pub fn db(&self, direct: bool) -> R<Connection> {
        self.named(if direct {
            "direct_chat.sqlite3"
        } else {
            "history.sqlite3"
        })
    }
    pub fn open(&self, path: &str) -> R<()> {
        if !Path::new(path).is_dir() {
            return Err("Thư mục dự án không tồn tại.".into());
        }
        self.db(false)?.execute("INSERT INTO projects(id,path,opened) VALUES(?,?,(SELECT coalesce(max(opened),0)+1 FROM projects)) ON CONFLICT(id) DO UPDATE SET opened=excluded.opened,path=excluded.path",params![key(path),path]).map_err(err)?;
        Ok(())
    }
    pub fn projects(&self) -> R<Value> {
        let db = self.db(false)?;
        let mut q = db
            .prepare("SELECT path FROM projects WHERE path<>'' ORDER BY opened DESC")
            .map_err(err)?;
        let rows = q
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(err)?;
        Ok(json!(rows))
    }
    pub fn history(&self, path: &str, conv: &str) -> R<Value> {
        let db = self.db(path.is_empty())?;
        let mut q=db.prepare("SELECT role,text,provider,substr(created,12,5) FROM messages WHERE project=? AND conversation=? ORDER BY id").map_err(err)?;
        let rows=q.query_map(params![key(path),conv],|r|Ok(json!({"role":r.get::<_,String>(0)?,"text":r.get::<_,String>(1)?,"provider":r.get::<_,String>(2)?,"time":r.get::<_,String>(3)?}))).map_err(err)?.collect::<Result<Vec<_>,_>>().map_err(err)?;
        Ok(json!(rows))
    }
    fn touch(db: &Connection, path: &str, conv: &str, title: &str) -> R<()> {
        let k = key(path);
        let next:i64=db.query_row("SELECT max(default_updated,coalesce((SELECT max(updated) FROM conversations WHERE project=?),0))+1 FROM projects WHERE id=?",params![k,k],|r|r.get(0)).map_err(err)?;
        let count=if conv.is_empty(){db.execute("UPDATE projects SET default_updated=? WHERE id=?",params![next,k])}else{db.execute("UPDATE conversations SET updated=?,title=CASE WHEN title='' THEN ? ELSE title END WHERE project=? AND id=?",params![next,short(&redact(title).split_whitespace().collect::<Vec<_>>().join(" "),72),k,conv])}.map_err(err)?;
        if count == 0 {
            return Err("Không tìm thấy hội thoại đã chọn.".into());
        }
        Ok(())
    }
    pub fn append(&self, path: &str, conv: &str, role: &str, text: &str, provider: &str) -> R<i64> {
        let mut db = self.db(path.is_empty())?;
        let tx = db.transaction().map_err(err)?;
        tx.execute(
            "INSERT INTO messages(project,role,text,provider,conversation) VALUES(?,?,?,?,?)",
            params![key(path), role, text, provider, conv],
        )
        .map_err(err)?;
        let id = tx.last_insert_rowid();
        Self::touch(&tx, path, conv, if role == "user" { text } else { "" })?;
        tx.commit().map_err(err)?;
        Ok(id)
    }
    pub fn exchange(&self, path: &str, conv: &str, question: &str, answer: &str) -> R<()> {
        let mut db = self.db(path.is_empty())?;
        let tx = db.transaction().map_err(err)?;
        for (role, text, provider) in [("user", question, ""), ("assistant", answer, "Muse")] {
            tx.execute(
                "INSERT INTO messages(project,role,text,provider,conversation) VALUES(?,?,?,?,?)",
                params![key(path), role, text, provider, conv],
            )
            .map_err(err)?;
        }
        Self::touch(&tx, path, conv, question)?;
        tx.commit().map_err(err)
    }
    pub fn update_message(&self, direct: bool, id: i64, text: &str) -> R<()> {
        if self
            .db(direct)?
            .execute("UPDATE messages SET text=? WHERE id=?", params![text, id])
            .map_err(err)?
            == 0
        {
            return Err("Không tìm thấy tin nhắn.".into());
        }
        Ok(())
    }
    pub fn conversations(&self, path: &str) -> R<Value> {
        let db = self.db(path.is_empty())?;
        let mut q=db.prepare("WITH threads AS (SELECT id,project,title,created,updated FROM conversations WHERE project=? UNION ALL SELECT '',p.id,(SELECT text FROM messages WHERE project=p.id AND conversation='' AND role='user' ORDER BY id LIMIT 1),'',p.default_updated FROM projects p WHERE p.id=?) SELECT c.id,c.title,substr(coalesce((SELECT m.created FROM messages m WHERE m.project=c.project AND m.conversation=c.id ORDER BY m.id DESC LIMIT 1),c.created),12,5),(SELECT count(*) FROM messages m WHERE m.project=c.project AND m.conversation=c.id) FROM threads c ORDER BY c.updated DESC").map_err(err)?;
        let mut rows = q.query(params![key(path), key(path)]).map_err(err)?;
        let mut out = vec![];
        while let Some(r) = rows.next().map_err(err)? {
            let id: String = r.get(0).map_err(err)?;
            let count: i64 = r.get(3).map_err(err)?;
            if id.is_empty() && count == 0 {
                continue;
            }
            let title: String = r
                .get::<_, Option<String>>(1)
                .map_err(err)?
                .unwrap_or_default();
            out.push(json!({"id":id,"title":if title.is_empty(){"Hội thoại mới".into()}else{short(&redact(&title).split_whitespace().collect::<Vec<_>>().join(" "),72)},"time":r.get::<_,String>(2).map_err(err)?,"count":count}));
        }
        Ok(json!(out))
    }
    pub fn latest(&self, path: &str) -> R<String> {
        Ok(self
            .conversations(path)?
            .as_array()
            .and_then(|r| r.first())
            .and_then(|r| r["id"].as_str())
            .unwrap_or("")
            .into())
    }
    pub fn select(&self, path: &str, id: &str) -> R<()> {
        Self::touch(&self.db(path.is_empty())?, path, id, "")
    }
    pub fn new_conversation(&self, path: &str) -> R<String> {
        let id = Uuid::new_v4().simple().to_string()[..12].to_string();
        let mut db = self.db(path.is_empty())?;
        let tx = db.transaction().map_err(err)?;
        tx.execute(
            "INSERT INTO conversations(id,project,title,updated) VALUES(?,?,'',0)",
            params![id, key(path)],
        )
        .map_err(err)?;
        Self::touch(&tx, path, &id, "")?;
        tx.commit().map_err(err)?;
        Ok(id)
    }
    pub fn delete_conversation(&self, path: &str, id: &str) -> R<()> {
        let mut db = self.db(path.is_empty())?;
        let tx = db.transaction().map_err(err)?;
        tx.execute(
            "DELETE FROM messages WHERE project=? AND conversation=?",
            params![key(path), id],
        )
        .map_err(err)?;
        if !id.is_empty() {
            tx.execute(
                "DELETE FROM conversations WHERE project=? AND id=?",
                params![key(path), id],
            )
            .map_err(err)?;
        } else {
            tx.execute(
                "UPDATE projects SET default_updated=0 WHERE id=?",
                [key(path)],
            )
            .map_err(err)?;
        }
        tx.commit().map_err(err)
    }
    pub fn notes(&self, path: &str) -> R<String> {
        Ok(self
            .db(path.is_empty())?
            .query_row("SELECT notes FROM projects WHERE id=?", [key(path)], |r| {
                r.get(0)
            })
            .optional()
            .map_err(err)?
            .unwrap_or_default())
    }
    pub fn save_notes(&self, path: &str, text: &str) -> R<()> {
        if text.chars().count() > 12000 {
            return Err("Ghi chú tối đa 12.000 ký tự.".into());
        }
        self.db(false)?
            .execute(
                "UPDATE projects SET notes=? WHERE id=?",
                params![text, key(path)],
            )
            .map_err(err)?;
        Ok(())
    }
    pub fn board(&self, path: &str) -> R<Value> {
        if path.is_empty() {
            return Ok(Value::Null);
        }
        self.load_json("orchestrator.sqlite3", "boards", path)
    }
    pub fn load_json(&self, db_name: &str, table: &str, path: &str) -> R<Value> {
        assert!(matches!(table, "boards" | "checkpoints"));
        let raw: Option<String> = self
            .named(db_name)?
            .query_row(
                &format!("SELECT data FROM {table} WHERE project=?"),
                [key(path)],
                |r| r.get(0),
            )
            .optional()
            .map_err(err)?;
        raw.map(|s| serde_json::from_str(&s).map_err(err))
            .unwrap_or(Ok(Value::Null))
    }
    pub fn save_json(&self, db_name: &str, table: &str, path: &str, data: &Value) -> R<()> {
        assert!(matches!(table, "boards" | "checkpoints"));
        self.named(db_name)?.execute(&format!("INSERT INTO {table}(project,data) VALUES(?,?) ON CONFLICT(project) DO UPDATE SET data=excluded.data"),params![key(path),data.to_string()]).map_err(err)?;
        Ok(())
    }
    pub fn save_board(&self, path: &str, data: &Value) -> R<()> {
        self.save_json("orchestrator.sqlite3", "boards", path, data)
    }
    pub fn update_board(
        &self,
        path: &str,
        id: &str,
        index: usize,
        op: &str,
        fields: &Value,
    ) -> R<Value> {
        let mut db = self.named("orchestrator.sqlite3")?;
        let tx = db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(err)?;
        let raw: String = tx
            .query_row(
                "SELECT data FROM boards WHERE project=?",
                [key(path)],
                |r| r.get(0),
            )
            .map_err(err)?;
        let mut b: Value = serde_json::from_str(&raw).map_err(err)?;
        if b["id"] != id {
            return Err("Kế hoạch đã thay đổi. Hãy mở lại kế hoạch.".into());
        }
        crate::workflow::update_board(&mut b, index, op, fields)?;
        tx.execute(
            "UPDATE boards SET data=? WHERE project=?",
            params![b.to_string(), key(path)],
        )
        .map_err(err)?;
        tx.commit().map_err(err)?;
        Ok(b)
    }
    pub fn handoff(&self, path: &str) -> R<Value> {
        let mut out = json!({"goal":"","decisions":"","unfinished":"","criteria":"","lastProgress":"","lastError":"","changedFiles":"","diffStat":"","provider":"","updated":""});
        if let Some(obj) = self
            .load_json("project_state.sqlite3", "checkpoints", path)?
            .as_object()
        {
            for (k, v) in obj {
                out[k] = v.clone();
            }
        }
        Ok(out)
    }
    pub fn save_handoff(&self, path: &str, fields: &Value, manual: bool) -> R<Value> {
        let mut out = self.handoff(path)?;
        for (k, v) in fields
            .as_object()
            .ok_or("Thông tin bàn giao không hợp lệ.")?
        {
            if manual && !matches!(k.as_str(), "goal" | "decisions" | "unfinished" | "criteria") {
                return Err("Mục bàn giao không hợp lệ.".into());
            }
            let s = v.as_str().ok_or("Nội dung phải là văn bản.")?;
            if s.chars().count() > 4000 {
                return Err("Mỗi mục tối đa 4.000 ký tự.".into());
            }
            out[k] = json!(crate::util::clean(path, s, 4000));
        }
        out["updated"] = json!(chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string());
        self.save_json("project_state.sqlite3", "checkpoints", path, &out)?;
        Ok(out)
    }
    pub fn checkpoint(
        &self,
        path: &str,
        conv: &str,
        provider: &str,
        reason: &str,
        workdir: &str,
    ) -> R<()> {
        if path.is_empty() {
            return Ok(());
        }
        let rows = self.history(path, conv)?;
        let rows = rows.as_array().ok_or("Lịch sử không hợp lệ.")?;
        let first = rows
            .iter()
            .find(|r| r["role"] == "user")
            .and_then(|r| r["text"].as_str())
            .unwrap_or("");
        let last = rows
            .iter()
            .rev()
            .find(|r| r["role"] == "assistant")
            .and_then(|r| r["text"].as_str())
            .unwrap_or("");
        let snap = crate::git::snapshot(workdir);
        let mut fields = json!({"provider":provider,"lastError":if reason=="ok"{""}else{reason},"lastProgress":short(last,3000),"changedFiles":snap["files"],"diffStat":snap["stat"]});
        if self.handoff(path)?["goal"]
            .as_str()
            .unwrap_or("")
            .is_empty()
        {
            fields["goal"] = json!(short(first, 2000));
        }
        self.save_handoff(path, &fields, false)?;
        Ok(())
    }
    pub fn context(&self, path: &str) -> R<String> {
        let data = self.handoff(path)?;
        Ok(short(
            &format!(
                "Bản bàn giao dự án đã lưu. Đối chiếu hiện trạng và ưu tiên yêu cầu mới nhất.\n{}",
                crate::util::clean(path, &data.to_string(), 5600)
            ),
            6000,
        ))
    }
    pub fn workflow_checkpoint(
        &self,
        path: &str,
        goal: &str,
        progress: &str,
        reason: &str,
        workdir: &str,
    ) -> R<()> {
        let snapshot = crate::git::snapshot(workdir);
        self.save_handoff(path,&json!({"goal":short(goal,2000),"lastProgress":short(progress,3000),"lastError":short(reason,1200),"provider":"Muse + Codex","changedFiles":snapshot["files"],"diffStat":snapshot["stat"]}),false)?;
        Ok(())
    }
    pub fn recipes(&self) -> R<Value> {
        let mut out = crate::workflow::recipes();
        let db = self.named("orchestrator.sqlite3")?;
        let mut q = db
            .prepare("SELECT data FROM recipes ORDER BY id")
            .map_err(err)?;
        for row in q.query_map([], |r| r.get::<_, String>(0)).map_err(err)? {
            out.push(serde_json::from_str(&row.map_err(err)?).map_err(err)?);
        }
        Ok(json!(out))
    }
    pub fn save_recipe(&self, p: &Value) -> R<Value> {
        crate::util::required(p, "name", 80)?;
        crate::util::required(p, "goal", 10000)?;
        crate::workflow::validate_options(p)?;
        let db = self.named("orchestrator.sqlite3")?;
        let count: i64 = db
            .query_row("SELECT count(*) FROM recipes", [], |r| r.get(0))
            .map_err(err)?;
        if count >= 30 {
            return Err("Tối đa 30 mẫu quy trình tùy chỉnh.".into());
        }
        let mut v = p.clone();
        v["id"] = json!(format!(
            "custom:{}",
            &Uuid::new_v4().simple().to_string()[..12]
        ));
        v["builtin"] = json!(false);
        db.execute(
            "INSERT INTO recipes(id,data) VALUES(?,?)",
            params![v["id"].as_str(), v.to_string()],
        )
        .map_err(err)?;
        self.recipes()
    }
    pub fn delete_recipe(&self, id: &str) -> R<Value> {
        if !id.starts_with("custom:") {
            return Err("Không thể xóa mẫu mặc định.".into());
        }
        self.named("orchestrator.sqlite3")?
            .execute("DELETE FROM recipes WHERE id=?", [id])
            .map_err(err)?;
        self.recipes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn project_and_direct_history_are_separate() {
        let tmp = tempfile::tempdir().unwrap();
        let s = Store::new(tmp.path().join("store")).unwrap();
        let p = tmp.path().to_str().unwrap();
        s.open(p).unwrap();
        s.append("", "", "user", "direct", "").unwrap();
        s.append(p, "", "user", "project", "").unwrap();
        assert_eq!(s.history("", "").unwrap()[0]["text"], "direct");
        assert_eq!(s.history(p, "").unwrap()[0]["text"], "project");
    }
    #[test]
    fn stale_conversation_rolls_back_message() {
        let t = tempfile::tempdir().unwrap();
        let s = Store::new(t.path().into()).unwrap();
        assert!(s.append("", "deleted", "user", "lost", "").is_err());
        assert_eq!(s.history("", "deleted").unwrap(), json!([]));
    }
    #[test]
    fn legacy_schema_and_backup_preserve_unicode() {
        let t = tempfile::tempdir().unwrap();
        let db = Connection::open(t.path().join("history.sqlite3")).unwrap();
        db.execute_batch("CREATE TABLE projects(id TEXT PRIMARY KEY,path TEXT NOT NULL,opened INTEGER NOT NULL,notes TEXT NOT NULL DEFAULT '');CREATE TABLE messages(id INTEGER PRIMARY KEY,project TEXT NOT NULL,role TEXT NOT NULL,text TEXT NOT NULL,provider TEXT NOT NULL DEFAULT '',created TEXT NOT NULL DEFAULT '2026-12-28 08:00:00');INSERT INTO projects VALUES('legacy','legacy',1,'ghi chú');INSERT INTO messages(project,role,text) VALUES('legacy','user','tiếng Việt');").unwrap();
        drop(db);
        let s = Store::new(t.path().into()).unwrap();
        assert!(t
            .path()
            .join("history.sqlite3.before-rust.sqlite3")
            .is_file());
        let v: String = s
            .db(false)
            .unwrap()
            .query_row("SELECT text FROM messages", [], |r| r.get(0))
            .unwrap();
        assert_eq!(v, "tiếng Việt");
    }
}
