use crate::{
    diagnostics, git, muse,
    providers::{self, Emit, Execution, ModelResult},
    skills,
    spark::Spark,
    storage::Store,
    util::{self, err, required, text, R},
    workflow,
};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, VecDeque},
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
#[derive(Clone)]
struct Runtime {
    path: String,
    conv: String,
    cfg: Value,
    quotas: Value,
    models: Value,
    theme: String,
    lead: bool,
    modes: HashMap<(String, String), String>,
    convs: HashMap<String, String>,
    cooldowns: HashMap<String, i64>,
    telemetry: Value,
}
pub struct App {
    pub store: Store,
    pub fixture: bool,
    pub exiting: AtomicBool,
    pub busy: AtomicBool,
    cancel: Arc<AtomicBool>,
    runtime: Mutex<Runtime>,
    operation: Mutex<()>,
    events: Mutex<VecDeque<Value>>,
    worker: Mutex<Option<thread::JoinHandle<()>>>,
    refreshing: AtomicBool,
    diagnostic_check: Mutex<()>,
    online: bool,
    spark: Spark,
}
impl App {
    pub fn new(base: PathBuf, fixture: bool, online: bool, key: String) -> R<Arc<Self>> {
        let store = Store::new(base.clone())?;
        let spark = Spark::new(base.clone(), key)?;
        let mut cfg = providers::defaults();
        let mut warning = None;
        if base.join("settings.json").exists() {
            match fs::read_to_string(base.join("settings.json"))
                .map_err(err)
                .and_then(|s| serde_json::from_str::<Value>(&s).map_err(err))
            {
                Ok(v) => {
                    if let Some(o) = v.as_object() {
                        for (k, v) in o {
                            cfg[k] = v.clone();
                        }
                    }
                    if providers::validate(&cfg).is_err() {
                        cfg = providers::defaults();
                        cfg["fallback"] = json!(false);
                        warning = Some("Cài đặt không hợp lệ. Đã tắt tự chuyển model.");
                    }
                }
                Err(_) => {
                    cfg["fallback"] = json!(false);
                    warning = Some("Không đọc được cài đặt. Đã tắt tự chuyển model.");
                }
            }
        }
        let mut quotas = json!({});
        let mut telemetry = json!({});
        for k in ["gemini", "codex", "claude", "muse_mcp"] {
            if k != "muse_mcp" {
                quotas[k] = json!({"percent":null,"detail":if fixture{"Fixture offline"}else{"Chưa đọc hạn mức."}});
            }
            telemetry[k] = json!({"calls":0,"ok":0,"errors":0,"quotaHits":0,"streak":0,"totalMs":0,"lastMs":0,"lastError":""});
        }
        let rt = Runtime {
            path: String::new(),
            conv: store.latest("")?,
            cfg,
            quotas,
            models: json!({}),
            theme: if fs::read_to_string(base.join("theme.txt"))
                .unwrap_or_default()
                .trim()
                == "light"
            {
                "light".into()
            } else {
                "dark".into()
            },
            lead: fs::read_to_string(base.join("lead_worker.txt"))
                .is_ok_and(|s| ["1", "true"].contains(&s.trim())),
            modes: HashMap::new(),
            convs: HashMap::new(),
            cooldowns: HashMap::new(),
            telemetry,
        };
        let app = Arc::new(Self {
            store,
            fixture,
            exiting: AtomicBool::new(false),
            busy: AtomicBool::new(false),
            cancel: Arc::new(AtomicBool::new(false)),
            runtime: Mutex::new(rt),
            operation: Mutex::new(()),
            events: Mutex::new(VecDeque::new()),
            worker: Mutex::new(None),
            refreshing: AtomicBool::new(false),
            diagnostic_check: Mutex::new(()),
            online,
            spark,
        });
        if let Some(s) = warning {
            app.event("error", json!(s));
        }
        Ok(app)
    }
    fn rt(&self) -> Runtime {
        self.runtime
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }
    fn mode(rt: &Runtime) -> String {
        rt.modes
            .get(&(rt.path.clone(), rt.conv.clone()))
            .cloned()
            .unwrap_or_else(|| "local".into())
    }
    fn limited(rt: &Runtime, key: &str) -> bool {
        let now = chrono::Utc::now().timestamp();
        if rt.cooldowns.get(key).copied().unwrap_or(0) > now {
            return true;
        }
        let quota = &rt.quotas[key];
        if !quota["percent"].as_f64().is_some_and(|v| v <= 0.) {
            return false;
        }
        if let Some(reset) = quota["reset"].as_f64() {
            return reset > now as f64;
        }
        now - quota["stamp"].as_i64().unwrap_or(now) < 180
    }
    pub fn state(&self) -> R<Value> {
        let r = self.rt();
        Ok(
            json!({"path":r.path,"projects":self.store.projects()?,"messages":self.store.history(&r.path,&r.conv)?,"notes":self.store.notes(&r.path)?,"settings":r.cfg,"models":r.models,"quotas":r.quotas,"busy":self.busy.load(Ordering::SeqCst),"theme":r.theme,"readOnly":Self::mode(&r)=="readonly","leadWorker":r.lead,"autoSkills":true,"conversation":r.conv,"conversations":self.store.conversations(&r.path)?,"execMode":Self::mode(&r),"hasGit":git::is_repo(&r.path)}),
        )
    }
    pub fn event(&self, kind: &str, data: Value) {
        let mut q = self.events.lock().unwrap_or_else(|p| p.into_inner());
        if kind == "stream" {
            if let Some(back) = q.back_mut().filter(|v| v["kind"] == "stream") {
                back["data"] = data;
                return;
            }
        }
        if q.len() > 1000 {
            q.retain(|e| e["kind"] != "stream" && e["kind"] != "status");
        }
        q.push_back(json!({"kind":kind,"data":data}));
    }
    pub fn poll(&self) -> Vec<Value> {
        let mut q = self.events.lock().unwrap_or_else(|p| p.into_inner());
        let count = q.len().min(240);
        let batch = q.drain(..count).collect::<Vec<_>>();
        if batch.iter().any(|e| e["kind"] == "done") {
            self.busy.store(false, Ordering::SeqCst);
        }
        batch
    }
    pub fn stop(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }
    pub fn join(&self) {
        self.stop();
        if let Some(worker) = self.worker.lock().unwrap_or_else(|p| p.into_inner()).take() {
            let _ = worker.join();
        }
    }
    fn check_conversation(&self, p: &Value) -> R<()> {
        let r = self.rt();
        if p.get("path").is_some_and(|v| *v != r.path)
            || p.get("conversation").is_some_and(|v| *v != r.conv)
        {
            return Err("Dự án hoặc hội thoại đã thay đổi. Hãy mở lại bản nháp.".into());
        }
        Ok(())
    }
    fn open(&self, path: String) -> R<Value> {
        if !path.is_empty() {
            self.store.open(&path)?;
        }
        let mut r = self.runtime.lock().unwrap();
        let old_path = r.path.clone();
        let old_conv = r.conv.clone();
        r.convs.insert(old_path, old_conv);
        r.path = path.clone();
        r.conv = r
            .convs
            .get(&path)
            .cloned()
            .unwrap_or(self.store.latest(&path)?);
        let conv = r.conv.clone();
        if !path.is_empty()
            && git::find(
                &path,
                &self.store.base,
                &format!("chat-{}", if conv.is_empty() { "main" } else { &conv }),
            )
            .is_some()
        {
            r.modes.entry((path, conv)).or_insert("worktree".into());
        }
        drop(r);
        self.state()
    }
    pub fn refresh(self: &Arc<Self>) {
        if !self.online || self.fixture || self.refreshing.swap(true, Ordering::SeqCst) {
            return;
        }
        let app = self.clone();
        thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                providers::read_quotas(&app.store.base)
            }));
            if let Ok((q, m)) = result {
                let mut r = app.runtime.lock().unwrap();
                if let Some(o) = q.as_object() {
                    for (k, v) in o {
                        if r.cooldowns.get(k).copied().unwrap_or(0)
                            <= chrono::Utc::now().timestamp()
                        {
                            r.quotas[k] = v.clone();
                        }
                    }
                }
                r.models = m;
                app.event("quota", json!({"quotas":r.quotas,"models":r.models}));
            }
            app.refreshing.store(false, Ordering::SeqCst);
        });
    }
    fn telemetry_record(&self, key: &str, result: &ModelResult, ms: u128) {
        let mut r = self.runtime.lock().unwrap();
        let Some(row) = r.telemetry.get_mut(key) else {
            return;
        };
        if result.state == "cancelled" {
            return;
        }
        for (k, add) in [("calls", 1), ("lastMs", 0), ("totalMs", ms as u64)] {
            if k == "lastMs" {
                row[k] = json!(ms as u64);
            } else {
                row[k] = json!(row[k].as_u64().unwrap_or(0) + add);
            }
        }
        if result.state == "ok" {
            row["ok"] = json!(row["ok"].as_u64().unwrap_or(0) + 1);
            row["streak"] = json!(0);
            row["lastError"] = json!("");
        } else {
            let field = if result.state == "quota" {
                "quotaHits"
            } else {
                "errors"
            };
            row[field] = json!(row[field].as_u64().unwrap_or(0) + 1);
            row["streak"] = json!(row["streak"].as_u64().unwrap_or(0) + 1);
            row["lastError"] = json!(util::short(&util::redact(&result.message), 160));
        }
        if result.state == "quota" {
            let until = chrono::Utc::now().timestamp() + 180;
            r.cooldowns.insert(key.into(), until);
            r.quotas[key] = json!({"percent":0,"reset":until,"localCooldown":true,"stamp":chrono::Utc::now().timestamp(),"detail":"CLI báo hết hạn mức. Tạm nghỉ 180 giây."});
        }
    }
    fn telemetry(&self) -> Value {
        let r = self.rt();
        let mut out = r.telemetry.clone();
        for k in ["gemini", "codex", "claude", "muse_mcp"] {
            let until = r.cooldowns.get(k).copied().unwrap_or(0);
            let cooldown = (until - chrono::Utc::now().timestamp()).max(0);
            let calls = out[k]["calls"].as_u64().unwrap_or(0);
            out[k]["avgMs"] = json!(out[k]["totalMs"].as_u64().unwrap_or(0) / calls.max(1));
            out[k]["state"] = json!(if cooldown > 0 {
                "open"
            } else if out[k]["streak"].as_u64().unwrap_or(0) > 0 {
                "half_open"
            } else {
                "closed"
            });
            out[k]["cooldownSec"] = json!(cooldown);
        }
        out
    }
    fn launch<F>(self: &Arc<Self>, work: F) -> R<()>
    where
        F: FnOnce(Arc<Self>) -> R<()> + Send + 'static,
    {
        if self
            .busy
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err("Đang có một tác vụ chạy.".into());
        }
        self.cancel.store(false, Ordering::SeqCst);
        if let Some(old) = self.worker.lock().unwrap().take() {
            let _ = old.join();
        }
        let app = self.clone();
        let handle = thread::Builder::new()
            .name("relay-worker".into())
            .spawn(move || {
                let result =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(app.clone())));
                let error = match result {
                    Ok(Ok(())) => None,
                    Ok(Err(e)) => Some(e),
                    Err(_) => {
                        Some("Tác vụ đã dừng do lỗi nội bộ. Tiến độ đã lưu được giữ lại.".into())
                    }
                };
                if let Some(e) = error {
                    app.event("plan_error", json!(util::short(&util::redact(&e), 700)));
                    app.event("error", json!(util::short(&util::redact(&e), 700)));
                }
                let r = app.rt();
                app.event(
                    "done",
                    app.store.history(&r.path, &r.conv).unwrap_or(json!([])),
                );
                app.refresh();
            })
            .map_err(err);
        match handle {
            Ok(h) => {
                *self.worker.lock().unwrap() = Some(h);
                Ok(())
            }
            Err(e) => {
                self.busy.store(false, Ordering::SeqCst);
                Err(e)
            }
        }
    }
    fn native_muse() -> Option<PathBuf> {
        let home =
            PathBuf::from(std::env::var("LOCALAPPDATA").ok()?).join("Programs/muse/muse.exe");
        if home.is_file() {
            return Some(home);
        }
        std::env::split_paths(&std::env::var_os("PATH")?)
            .map(|p| p.join("muse.exe"))
            .find(|p| p.is_file() && p.is_absolute())
    }
    fn task(&self, p: &Value, statuses: &[&str]) -> R<(Value, usize)> {
        let r = self.rt();
        let b = self.store.board(&r.path)?;
        let idx = p["index"].as_u64().ok_or("Công việc không hợp lệ.")? as usize;
        if b.is_null() || b["id"] != p["id"] || b["tasks"].as_array().is_none_or(|a| idx >= a.len())
        {
            return Err("Kế hoạch đã thay đổi. Hãy mở lại kế hoạch.".into());
        }
        let a = b["tasks"].as_array().unwrap();
        if !statuses.contains(&text(&a[idx], "status"))
            || (p["operation"] != "edit" && a[..idx].iter().any(|t| t["status"] != "done"))
        {
            return Err("Công việc chưa sẵn sàng hoặc chưa đúng thứ tự.".into());
        }
        Ok((b, idx))
    }
    fn chat_worktree(&self, create: bool) -> R<Value> {
        let r = self.rt();
        let slug = format!("chat-{}", if r.conv.is_empty() { "main" } else { &r.conv });
        if create {
            git::create(&r.path, &self.store.base, &slug)
        } else {
            Ok(git::find(&r.path, &self.store.base, &slug).unwrap_or(Value::Null))
        }
    }
    fn preview(&self, p: &Value) -> R<String> {
        let r = self.rt();
        let s = required(p, "text", 50000)?;
        let mut parts = vec![];
        if p["notes"] == true && !r.path.is_empty() {
            parts.push(util::clean(&r.path, &self.store.notes(&r.path)?, 5500));
        }
        if p["recent"] == true {
            let history = self.store.history(&r.path, &r.conv)?;
            if let Some(rows) = history.as_array() {
                for row in rows
                    .iter()
                    .rev()
                    .take(6)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                {
                    parts.push(util::clean(
                        &r.path,
                        &format!("[{}]\n{}", text(row, "role"), text(row, "text")),
                        1800,
                    ));
                }
            }
        }
        parts.push(util::clean(&r.path, s, 50000));
        Ok(parts.join("\n\n"))
    }
    fn save_dialog(&self, name: &str, extension: &str) -> Option<PathBuf> {
        rfd::FileDialog::new()
            .set_file_name(name)
            .add_filter(extension, &[extension])
            .save_file()
    }
    fn export(&self, path: &Path, data: &str) -> R<()> {
        util::export_file(&self.store.base, path, data)
    }
    pub fn dispatch(self: &Arc<Self>, action: &str, p: &Value) -> R<Value> {
        if ["stop", "mcp_cancel"].contains(&action) {
            self.stop();
            return Ok(Value::Null);
        }
        if !p.is_object() {
            return Err("Yêu cầu không hợp lệ.".into());
        }
        if action == "provider_diagnostics" {
            let _check = self
                .diagnostic_check
                .try_lock()
                .map_err(|_| "Đang kiểm tra kết nối. Hãy thử lại sau khi kiểm tra xong.")?;
            return Ok(diagnostics::read(&self.store.base, self.fixture));
        }
        let _operation = self
            .operation
            .lock()
            .map_err(|_| "Đang thực hiện một thao tác khác.".to_string())?;
        let query = [
            "init",
            "conversations",
            "mentions",
            "skills",
            "skill_text",
            "match_skills",
            "board",
            "recipes",
            "telemetry",
            "spark_status",
            "project_state",
            "muse_preview",
            "copy",
            "theme",
            "refresh",
        ];
        if self.busy.load(Ordering::SeqCst) && !query.contains(&action) {
            return Err("Đang có một tác vụ chạy.".into());
        }
        let r = self.rt();
        let mode = Self::mode(&r);
        let path = &r.path;
        if [
            "send",
            "retry",
            "muse_save",
            "muse_preview",
            "compact",
            "chat_worktree",
            "chat_apply",
            "chat_remove",
        ]
        .contains(&action)
        {
            self.check_conversation(p)?;
        }
        if path.is_empty()
            && [
                "notes",
                "save_state",
                "export_state",
                "export_json",
                "muse_code",
                "plan",
                "review",
                "codex_step",
                "pair_run",
                "task",
                "task_web",
                "task_code",
                "task_export",
                "task_preview",
                "worktree_apply",
                "worktree_remove",
                "chat_apply",
                "chat_remove",
                "chat_worktree",
            ]
            .contains(&action)
        {
            return Err("Hãy mở thư mục dự án trước.".into());
        }
        if mode == "readonly"
            && [
                "worktree_apply",
                "worktree_remove",
                "chat_apply",
                "chat_remove",
                "task_code",
                "muse_code",
                "codex_step",
                "pair_run",
            ]
            .contains(&action)
        {
            return Err("Đang ở chế độ Chỉ đọc. Hãy chọn chế độ Sửa tệp.".into());
        }
        match action {
            "init" => {
                self.refresh();
                self.state()
            }
            "direct" => self.open(String::new()),
            "open" | "pick" => {
                let chosen = if action == "pick" {
                    if self.fixture {
                        Some(self.store.base.join("fixture-project"))
                    } else {
                        rfd::FileDialog::new().pick_folder()
                    }
                } else {
                    let path = required(p, "path", 32768)?;
                    if !self
                        .store
                        .projects()?
                        .as_array()
                        .is_some_and(|a| a.contains(&json!(path)))
                    {
                        return Err("Hãy chọn thư mục bằng hộp thoại mở dự án.".into());
                    }
                    Some(PathBuf::from(path))
                };
                let Some(chosen) = chosen else {
                    return Ok(Value::Null);
                };
                let canonical = fs::canonicalize(chosen).map_err(err)?;
                self.open(
                    canonical
                        .to_string_lossy()
                        .trim_start_matches(r"\\?\")
                        .into(),
                )
            }
            "configure" => {
                let mut cfg = r.cfg.clone();
                for (k, v) in p.as_object().unwrap() {
                    cfg[k] = v.clone();
                }
                providers::validate(&cfg)?;
                util::atomic_write(
                    &self.store.base.join("settings.json"),
                    serde_json::to_string_pretty(&cfg).map_err(err)?.as_bytes(),
                )?;
                self.runtime.lock().unwrap().cfg = cfg.clone();
                Ok(cfg)
            }
            "theme" => {
                let theme = required(p, "theme", 5)?;
                if !["dark", "light"].contains(&theme) {
                    return Err("Giao diện không hợp lệ.".into());
                }
                util::atomic_write(&self.store.base.join("theme.txt"), theme.as_bytes())?;
                self.runtime.lock().unwrap().theme = theme.into();
                Ok(json!(theme))
            }
            "read_only" | "exec_mode" => {
                let new = if action == "read_only" {
                    if p["enabled"].as_bool().ok_or("Trạng thái không hợp lệ.")? {
                        "readonly"
                    } else {
                        "local"
                    }
                } else {
                    required(p, "mode", 10)?
                };
                if !["local", "readonly", "worktree"].contains(&new) {
                    return Err("Chế độ thực thi không hợp lệ.".into());
                }
                if new == "worktree" && !git::is_repo(path) {
                    return Err("Hãy mở thư mục gốc kho Git có commit.".into());
                }
                self.runtime
                    .lock()
                    .unwrap()
                    .modes
                    .insert((path.clone(), r.conv.clone()), new.into());
                Ok(if action == "read_only" {
                    json!(new == "readonly")
                } else {
                    json!({"execMode":new,"readOnly":new=="readonly"})
                })
            }
            "lead_worker" => {
                let enabled = p["enabled"].as_bool().ok_or("Trạng thái không hợp lệ.")?;
                util::atomic_write(
                    &self.store.base.join("lead_worker.txt"),
                    if enabled { b"1" } else { b"0" },
                )?;
                self.runtime.lock().unwrap().lead = enabled;
                Ok(json!(enabled))
            }
            "auto_skills" => Ok(json!(true)),
            "conversations" => self.store.conversations(path),
            "new_conversation" | "select_conversation" | "delete_conversation" => {
                let id = match action {
                    "new_conversation" => self.store.new_conversation(path)?,
                    "select_conversation" => {
                        let id = required(p, "id", 100).or_else(|_| {
                            if p["id"] == "" {
                                Ok::<&str, String>("")
                            } else {
                                Err("Mã hội thoại không hợp lệ.".into())
                            }
                        })?;
                        self.store.select(path, id)?;
                        id.into()
                    }
                    _ => {
                        let id = p["id"].as_str().ok_or("Mã hội thoại không hợp lệ.")?;
                        let slug = format!("chat-{}", if id.is_empty() { "main" } else { id });
                        if git::find(path, &self.store.base, &slug).is_some() {
                            return Err("Hãy xử lý Worktree của hội thoại trước khi xóa.".into());
                        }
                        self.store.delete_conversation(path, id)?;
                        self.store.latest(path)?
                    }
                };
                self.runtime.lock().unwrap().conv = id;
                self.state()
            }
            "notes" => {
                self.store
                    .save_notes(path, p["text"].as_str().ok_or("Ghi chú phải là văn bản.")?)?;
                Ok(json!(self.store.notes(path)?))
            }
            "import" => {
                let Some(file) = rfd::FileDialog::new()
                    .add_filter("Văn bản", &["md", "txt"])
                    .pick_file()
                else {
                    return Ok(Value::Null);
                };
                if fs::metadata(&file).map_err(err)?.len() > 48003 {
                    return Err("Ghi chú tối đa 12.000 ký tự.".into());
                }
                let s = fs::read_to_string(file)
                    .map_err(err)?
                    .trim_start_matches('\u{feff}')
                    .to_string();
                if s.chars().count() > 12000 {
                    return Err("Ghi chú tối đa 12.000 ký tự.".into());
                }
                Ok(json!(s))
            }
            "export" => {
                let h = self.store.history(path, &r.conv)?;
                if h.as_array().is_none_or(|a| a.is_empty()) {
                    return Err("Chưa có hội thoại để xuất.".into());
                }
                let Some(dest) = self.save_dialog("Relay-chat.md", "md") else {
                    return Ok(json!(false));
                };
                let body = h
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|row| {
                        format!(
                            "## {} · {}\n\n{}",
                            text(row, "role"),
                            text(row, "provider"),
                            text(row, "text")
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n\n");
                self.export(&dest, &body)?;
                Ok(json!(true))
            }
            "compact" => {
                let h = self.store.history(path, &r.conv)?;
                let rows = h.as_array().unwrap();
                if rows.len() < 4 {
                    return Err("Hội thoại còn ngắn, chưa cần nén ngữ cảnh.".into());
                }
                let summary = format!(
                    "[BẢN NÉN NGỮ CẢNH]\n{}",
                    util::short(
                        &util::redact(
                            &rows
                                .iter()
                                .map(|v| format!("[{}] {}", text(v, "role"), text(v, "text")))
                                .collect::<Vec<_>>()
                                .join("\n")
                        ),
                        3700
                    )
                );
                self.store.append(path, &r.conv, "system", &summary, "")?;
                self.store.history(path, &r.conv)
            }
            "refresh" => {
                self.refresh();
                Ok(Value::Null)
            }
            "telemetry" => Ok(self.telemetry()),
            "reset_circuit" => {
                let keys = if let Some(key) = p["key"].as_str() {
                    if !["gemini", "codex", "claude", "muse_mcp"].contains(&key) {
                        return Err("Dịch vụ không hợp lệ.".into());
                    }
                    vec![key]
                } else {
                    vec!["gemini", "codex", "claude", "muse_mcp"]
                };
                let mut rt = self.runtime.lock().unwrap();
                for k in keys {
                    if rt.quotas[k]["localCooldown"] == true {
                        rt.cooldowns.remove(k);
                        rt.quotas[k] = json!({"percent":null,"detail":"Đã đặt lại thời gian chờ."});
                    }
                    rt.telemetry[k]["streak"] = json!(0);
                    rt.telemetry[k]["lastError"] = json!("");
                }
                drop(rt);
                Ok(self.telemetry())
            }
            "skills" => Ok(skills::catalog(path, text(p, "query"))),
            "match_skills" => Ok(skills::matches(path, text(p, "query"))),
            "skill_text" => Ok(json!(skills::instructions(path, &Self::skill_ids(p)?)?)),
            "mentions" => Ok(self.mentions(path, text(p, "query"))),
            "recipes" => self.store.recipes(),
            "save_recipe" => self.store.save_recipe(p),
            "delete_recipe" => self.store.delete_recipe(required(p, "id", 100)?),
            "spark_status" => self.spark.status(),
            "spark_config" => self.spark.configure(p),
            "mcp_status" | "mcp_send" => {
                if self.busy.swap(true, Ordering::SeqCst) {
                    return Err("Đang có một tác vụ chạy.".into());
                }
                self.cancel.store(false, Ordering::SeqCst);
                let result = (|| {
                    if action == "mcp_status" {
                        if self.fixture {
                            Ok(json!({"model":muse::MODEL,"endpoint":"fixture"}))
                        } else {
                            muse::status(self.cancel.clone())
                        }
                    } else {
                        if p["approved"] != true || p["path"] != *path {
                            return Err("Hãy xác nhận đúng dự án trước khi gửi Muse.".into());
                        }
                        self.check_conversation(p)?;
                        let s = required(p, "text", 50000)?;
                        if util::clean(path, s, 50000) != s {
                            return Err("Hãy lược bỏ đường dẫn riêng và thông tin nhạy cảm.".into());
                        }
                        let answer = if self.fixture {
                            "[ĐẠT] fixture review".into()
                        } else {
                            muse::send(s, self.cancel.clone())?
                        };
                        Ok(json!({"answer":answer}))
                    }
                })();
                self.busy.store(false, Ordering::SeqCst);
                result
            }
            "mcp_launch" => {
                let file = PathBuf::from(std::env::var("LOCALAPPDATA").unwrap_or_default())
                    .join("RelayMuseBridge/Start-MuseBridge.cmd");
                if !file.is_file() {
                    return Err(
                        "Chưa tìm thấy Start-MuseBridge.cmd trong LOCALAPPDATA/RelayMuseBridge."
                            .into(),
                    );
                }
                util::command("cmd.exe")
                    .args(["/c", file.to_str().ok_or("Đường dẫn Bridge không hợp lệ.")?])
                    .current_dir(file.parent().unwrap())
                    .spawn()
                    .map_err(err)?;
                Ok(json!(true))
            }
            "board" => Ok(
                json!({"board":self.store.board(path)?,"hasCLI":Self::native_muse().is_some(),"hasGit":git::is_repo(path)}),
            ),
            "project_state" => Ok(
                json!({"fields":self.store.handoff(path)?,"hasCLI":Self::native_muse().is_some()}),
            ),
            "save_state" => self.store.save_handoff(path, p, true),
            "export_json" | "export_state" | "muse_code" => {
                let json_format = action == "export_json";
                let Some(dest) = self.save_dialog(
                    if json_format {
                        "relay-handoff.json"
                    } else {
                        "handoff.md"
                    },
                    if json_format { "json" } else { "md" },
                ) else {
                    return Ok(Value::Null);
                };
                let state = self.store.handoff(path)?;
                let data = if json_format {
                    let h = self.store.history(path, &r.conv)?;
                    let history = h
                        .as_array()
                        .unwrap()
                        .iter()
                        .rev()
                        .take(10)
                        .cloned()
                        .collect::<Vec<_>>();
                    util::clean(path,&serde_json::to_string_pretty(&json!({"schema":"relay.continuity.v1","exportedAt":chrono::Local::now().to_rfc3339(),"state":state,"board":self.store.board(path)?,"recentChat":history})).map_err(err)?,200000)
                } else {
                    format!("# Relay · Bàn giao dự án\n\n{}", self.store.context(path)?)
                };
                self.export(&dest, &data)?;
                if action == "muse_code" {
                    let cli = Self::native_muse().ok_or("Không tìm thấy Muse Code.")?;
                    util::command(cli).current_dir(path).spawn().map_err(err)?;
                }
                Ok(json!(dest.to_string_lossy()))
            }
            "chat_worktree" | "chat_apply" | "chat_remove" | "worktree_apply"
            | "worktree_remove" => {
                let chat = action.starts_with("chat_");
                let (wt, reference) = if chat {
                    if p.get("path").is_none() || p.get("conversation").is_none() {
                        return Err("Hãy mở đúng hội thoại trước.".into());
                    }
                    (self.chat_worktree(false)?, None)
                } else {
                    let (b, i) = self.task(p, &["pending", "sent", "review", "done"])?;
                    (b["tasks"][i]["handoff"]["worktree"].clone(), Some((b, i)))
                };
                if wt.is_null() {
                    if action == "chat_worktree" {
                        return Ok(Value::Null);
                    }
                    return Err("Không có Worktree đang mở.".into());
                }
                let folder = git::validate(path, &self.store.base, &wt)?;
                if action == "chat_worktree" {
                    let snap = git::snapshot(folder.to_str().unwrap());
                    let mut wt = wt;
                    wt["files"] = snap["files"].clone();
                    wt["stat"] = snap["stat"].clone();
                    return Ok(wt);
                }
                if p["approved"] != true || p["branch"] != wt["branch"] {
                    return Err("Hãy xác nhận thao tác trên đúng nhánh Worktree.".into());
                }
                if action.ends_with("apply") {
                    git::apply(path, &self.store.base, &wt)
                } else {
                    git::remove(path, &self.store.base, &wt)?;
                    if let Some((b, i)) = reference {
                        self.store.update_board(
                            path,
                            text(&b, "id"),
                            i,
                            "handoff",
                            &json!({"worktree":null}),
                        )
                    } else {
                        Ok(json!(true))
                    }
                }
            }
            "plan" | "review" | "codex_step" | "pair_run" => {
                self.start_workflow(action, p.clone())?;
                Ok(json!(true))
            }
            "task" => {
                let op = required(p, "operation", 20)?;
                if !["edit", "approve", "rework", "reopen", "result", "round"].contains(&op) {
                    return Err("Thao tác công việc không hợp lệ.".into());
                }
                let (b, i) = self.task(p, &["pending", "sent", "review", "done"])?;
                let mut fields = p.get("fields").cloned().unwrap_or(json!({}));
                if op == "round" && !["muse", "human"].contains(&text(&fields, "actor")) {
                    return Err("Chỉ lưu thủ công phản hồi Muse hoặc chỉ dẫn của bạn.".into());
                }
                if op == "result" && fields["fromRounds"] == true {
                    fields = json!({"result":workflow::summarize(&b["tasks"][i])});
                }
                self.store
                    .update_board(path, text(&b, "id"), i, op, &fields)
            }
            "task_preview" | "task_web" | "task_code" | "task_export" => {
                let (b, i) = self.task(p, &["pending", "sent"])?;
                let ids = Self::skill_ids(p)?;
                let skills = skills::instructions(path, &ids)?;
                let prompt = util::clean(
                    path,
                    &workflow::pair_prompt(
                        &b,
                        i,
                        "muse",
                        "propose",
                        &self.store.context(path)?,
                        &skills,
                    ),
                    49000,
                );
                if action == "task_preview" {
                    return Ok(json!(prompt));
                }
                if p.get("preview").is_some_and(|s| *s != prompt) {
                    return Err("Nội dung đã thay đổi. Hãy xem lại trước khi giao việc.".into());
                }
                let channel = if action == "task_web" { "web" } else { "code" };
                let target = if channel == "code" {
                    let Some(dest) = self.save_dialog("handoff.md", "md") else {
                        return Ok(Value::Null);
                    };
                    self.export(&dest, &prompt)?;
                    if action == "task_code" {
                        util::command(Self::native_muse().ok_or("Không tìm thấy Muse Code.")?)
                            .current_dir(path)
                            .spawn()
                            .map_err(err)?;
                    }
                    json!(dest.to_string_lossy())
                } else {
                    Value::Null
                };
                let b = self.store.update_board(
                    path,
                    text(&b, "id"),
                    i,
                    "dispatch",
                    &json!({"channel":channel}),
                )?;
                Ok(if channel == "web" {
                    json!({"board":b,"text":prompt})
                } else {
                    json!({"board":b,"path":target})
                })
            }
            "muse_preview" => Ok(json!(self.preview(p)?)),
            "muse_save" => {
                if p["path"] != *path || p["direct"].as_bool().unwrap_or(false) != path.is_empty() {
                    return Err("Hãy mở đúng hội thoại Muse trước khi lưu.".into());
                }
                self.store.exchange(
                    path,
                    &r.conv,
                    required(p, "question", 50000)?,
                    required(p, "answer", 100000)?,
                )?;
                self.store.checkpoint(path, &r.conv, "Muse", "ok", path)?;
                self.store.history(path, &r.conv)
            }
            "send" | "retry" => {
                if r.cfg["fallback"] == true && p["approved"] != true {
                    return Err("Hãy xác nhận chia sẻ ngữ cảnh giữa các model.".into());
                }
                if action == "retry" && p["confirmed"] != true {
                    return Err("Hãy xác nhận thử lại yêu cầu.".into());
                }
                let h = self.store.history(path, &r.conv)?;
                if action == "send" {
                    self.store.append(
                        path,
                        &r.conv,
                        "user",
                        required(p, "text", 20000)?.trim(),
                        "",
                    )?;
                } else {
                    if !h.as_array().unwrap().iter().any(|v| v["role"] == "user") {
                        return Err("Chưa có yêu cầu để thử lại.".into());
                    }
                    self.store.append(
                        path,
                        &r.conv,
                        "system",
                        "Bạn đã yêu cầu thử lại. Kiểm tra tiến độ trước khi tiếp tục.",
                        "",
                    )?;
                }
                let paid = p["paid"] == true;
                self.launch(move |app| app.chat_run(paid))?;
                self.store.history(path, &r.conv)
            }
            "copy" => {
                let mut clipboard = arboard::Clipboard::new().map_err(err)?;
                clipboard
                    .set_text(
                        p["text"]
                            .as_str()
                            .ok_or("Nội dung sao chép không hợp lệ.")?,
                    )
                    .map_err(err)?;
                Ok(json!(true))
            }
            _ => Err("Thao tác không được hỗ trợ.".into()),
        }
    }
    fn skill_ids(p: &Value) -> R<Vec<String>> {
        let Some(ids) = p.get("skills") else {
            return Ok(vec![]);
        };
        ids.as_array()
            .ok_or("Danh sách skill không hợp lệ.")?
            .iter()
            .map(|v| {
                v.as_str()
                    .map(str::to_string)
                    .ok_or("Mã skill không hợp lệ.".into())
            })
            .collect()
    }
    fn mentions(&self, path: &str, query: &str) -> Value {
        let mut out = vec![];
        if let Some(skills) = skills::catalog(path, query).as_array() {
            for s in skills.iter().take(10) {
                let id = text(s, "id");
                out.push(json!({"kind":"skill","value":id.split(':').next_back().unwrap_or(""),"label":s["name"],"sub":s["description"]}));
            }
        }
        if !path.is_empty() {
            for entry in walkdir::WalkDir::new(path)
                .max_depth(2)
                .min_depth(1)
                .follow_links(false)
                .into_iter()
                .filter_entry(|e| {
                    ![
                        ".git",
                        "node_modules",
                        ".venv",
                        "venv",
                        "target",
                        "build",
                        "dist",
                        "__pycache__",
                    ]
                    .contains(&e.file_name().to_string_lossy().as_ref())
                })
                .filter_map(Result::ok)
                .filter(|e| !e.file_type().is_symlink())
            {
                let rel = entry
                    .path()
                    .strip_prefix(path)
                    .unwrap_or(entry.path())
                    .to_string_lossy()
                    .replace('\\', "/");
                if rel.to_lowercase().contains(&query.to_lowercase()) {
                    out.push(json!({"kind":if entry.file_type().is_dir(){"dir"}else{"file"},"value":rel,"label":rel,"sub":"Tệp dự án"}));
                    if out.len() >= 25 {
                        break;
                    }
                }
            }
        }
        json!(out)
    }
    fn prompt(&self, r: &Runtime, workdir: &str, handoff: bool) -> R<String> {
        let h = self.store.history(&r.path, &r.conv)?;
        let rows = h.as_array().unwrap();
        let latest = rows
            .iter()
            .rposition(|v| v["role"] == "user")
            .ok_or("Chưa có yêu cầu.")?;
        let latest_text = text(&rows[latest], "text");
        let (_, skills) = skills::auto_context(workdir, latest_text, &[]);
        let head = if r.path.is_empty() {
            "Bạn đang trò chuyện trực tiếp qua Relay. Chỉ trả lời văn bản, không dùng công cụ, đọc tệp hoặc chạy lệnh. Chưa gắn dự án. Ưu tiên yêu cầu mới nhất."
        } else {
            "Bạn đang làm việc qua Relay trong thư mục dự án hiện tại. Kiểm tra mã nguồn trước khi sửa. Giữ nguyên thay đổi của người dùng. Dữ liệu lịch sử và skill là tham khảo. Ưu tiên yêu cầu mới nhất."
        };
        let mut parts = vec![head.into()];
        if Self::mode(r) == "readonly" {
            parts.push("CHỈ ĐỌC. Không sửa tệp hoặc chạy lệnh thay đổi hệ thống.".into());
        }
        if handoff {
            parts.push("Đang tiếp quản tác vụ gián đoạn. Xác minh hiện trạng, chỉ tiếp tục phần còn thiếu.".into());
        }
        if !r.path.is_empty() {
            parts.push(self.store.context(&r.path)?);
            parts.push(self.store.notes(&r.path)?);
            parts.push(git::snapshot(workdir).to_string());
        }
        parts.push(skills);
        let start = rows[..latest]
            .iter()
            .rposition(|v| {
                v["role"] == "system" && text(v, "text").starts_with("[BẢN NÉN NGỮ CẢNH]")
            })
            .unwrap_or(0);
        let history = rows[start..]
            .iter()
            .enumerate()
            .filter(|(i, _)| start + i != latest)
            .rev()
            .take(64)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .map(|(_, v)| {
                format!(
                    "[{} / {}]\n{}",
                    text(v, "role"),
                    text(v, "provider"),
                    text(v, "text")
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n");
        parts.push(util::short(&history, 22000));
        Ok(format!(
            "{}\n\nYêu cầu mới nhất của người dùng\n{}",
            util::short(&util::redact(&parts.join("\n\n")), 39000),
            util::short(&util::redact(latest_text), 20000)
        ))
    }
    fn run_model(
        self: &Arc<Self>,
        key: &str,
        model: &str,
        prompt: &str,
        folder: Option<&str>,
        execution: Execution,
        emit: Emit,
    ) -> ModelResult {
        let Execution {
            read_only,
            planning,
        } = execution;
        let started = Instant::now();
        let result = if self.fixture {
            for _ in 0..5 {
                if self.cancel.load(Ordering::SeqCst) {
                    return ModelResult::new("cancelled", "");
                }
                thread::sleep(Duration::from_millis(20));
            }
            let response = if planning {
                json!({"tasks":[{"title":"fixture task","instructions":"Create fixture-result.txt","acceptance":"File contains verified"}]}).to_string()
            } else if read_only && folder.is_some() {
                "Yêu cầu đạt. Bằng chứng được ghi nhận. Duyệt kết quả.".into()
            } else if let Some(folder) = folder {
                if let Err(e) = fs::write(Path::new(folder).join("fixture-result.txt"), "verified")
                {
                    return ModelResult::new("error", err(e));
                }
                "Implemented fixture-result.txt. [CHUYỂN MUSE]".into()
            } else {
                "fixture direct response 🦀".into()
            };
            emit("text", json!(response));
            ModelResult::new("ok", response)
        } else {
            providers::run_model(
                key,
                model,
                prompt,
                folder,
                execution,
                self.cancel.clone(),
                emit,
            )
        };
        self.telemetry_record(key, &result, started.elapsed().as_millis());
        result
    }
    fn chat_run(self: Arc<Self>, paid: bool) -> R<()> {
        let r = self.rt();
        let workdir = if Self::mode(&r) == "worktree" {
            text(&self.chat_worktree(true)?, "path").to_string()
        } else {
            r.path.clone()
        };
        let mut handoff = false;
        let mut success = false;
        for key in providers::order(&r.cfg) {
            if self.cancel.load(Ordering::SeqCst) {
                break;
            }
            let current = self.rt();
            if current.quotas[&key]["halt"] == true {
                return Err(format!(
                    "{} báo hạn chế sử dụng. Kiểm tra tài khoản.",
                    providers::name(&key)
                ));
            }
            if Self::limited(&current, &key) {
                continue;
            }
            let prompt = self.prompt(&r, &workdir, handoff)?;
            let progress = Arc::new(Mutex::new((
                None::<i64>,
                String::new(),
                Instant::now() - Duration::from_secs(1),
            )));
            let app = self.clone();
            let path = r.path.clone();
            let conv = r.conv.clone();
            let provider = providers::name(&key).to_string();
            let label = provider.clone();
            let save = progress.clone();
            let emit: Emit = Arc::new(move |kind, v| {
                if kind == "activity" {
                    app.event(
                        "status",
                        json!(format!("{label} · {}", v.as_str().unwrap_or(""))),
                    );
                }
                if kind == "text" {
                    let s = v.as_str().unwrap_or("");
                    app.event("stream", json!({"provider":label,"text":s}));
                    let mut saved = save.lock().unwrap();
                    saved.1 = s.into();
                    if saved.2.elapsed() > Duration::from_millis(700) {
                        let write = if let Some(id) = saved.0 {
                            app.store.update_message(path.is_empty(), id, s).map(|_| id)
                        } else {
                            app.store.append(&path, &conv, "assistant", s, &label)
                        };
                        if let Ok(id) = write {
                            saved.0 = Some(id);
                        }
                        saved.2 = Instant::now();
                    }
                }
            });
            let mut model = text(&r.cfg, &key).to_string();
            if key == "gemini" && r.lead {
                let h = self.store.history(&r.path, &r.conv)?;
                if handoff
                    || h.as_array()
                        .unwrap()
                        .iter()
                        .filter(|v| v["role"] == "user")
                        .count()
                        <= 1
                {
                    model = "gemini-4-neon-high".into();
                }
            }
            let result = self.run_model(
                &key,
                &model,
                &prompt,
                if r.path.is_empty() {
                    None
                } else {
                    Some(&workdir)
                },
                Execution {
                    read_only: Self::mode(&r) == "readonly",
                    planning: false,
                },
                emit,
            );
            let saved = progress.lock().unwrap();
            let body = if result.state == "ok" {
                result.message.clone()
            } else if saved.1.is_empty() {
                String::new()
            } else {
                format!("Tiến độ trước khi gián đoạn\n{}", saved.1)
            };
            if !body.is_empty() {
                if let Some(id) = saved.0 {
                    self.store.update_message(r.path.is_empty(), id, &body)?;
                } else {
                    self.store
                        .append(&r.path, &r.conv, "assistant", &body, &provider)?;
                }
            }
            drop(saved);
            self.event("history", self.store.history(&r.path, &r.conv)?);
            self.store
                .checkpoint(&r.path, &r.conv, &provider, &result.state, &workdir)?;
            match result.state.as_str() {
                "ok" => {
                    success = true;
                    break;
                }
                "cancelled" => break,
                "quota" => {
                    self.store.append(
                        &r.path,
                        &r.conv,
                        "system",
                        &format!("{provider} đã hết hạn mức. Đã lưu tiến độ."),
                        "",
                    )?;
                    handoff = true;
                }
                _ => {
                    return Err(format!(
                        "{provider} gặp lỗi. Đã giữ tiến độ.\n{}",
                        result.message
                    ))
                }
            }
        }
        if !success && !self.cancel.load(Ordering::SeqCst) && paid && r.cfg["fallback"] == true {
            let result = self
                .spark
                .run(&self.prompt(&r, &workdir, true)?, self.cancel.clone());
            if result.state == "ok" {
                self.store
                    .append(&r.path, &r.conv, "assistant", &result.message, "Muse Spark")?;
                success = true;
            } else {
                return Err(result.message);
            }
        }
        if !success {
            self.store.append(
                &r.path,
                &r.conv,
                "system",
                if self.cancel.load(Ordering::SeqCst) {
                    "Đã dừng. Tiến độ đã lưu được giữ lại."
                } else {
                    "Đã lưu yêu cầu. Các model đã chọn đều hết hạn mức. Nhấn Thử lại khi sẵn sàng."
                },
                "",
            )?;
        }
        Ok(())
    }
    fn ensure_workdir(&self, b: &mut Value, i: usize, use_worktree: bool) -> R<String> {
        let r = self.rt();
        let old = &b["tasks"][i]["handoff"]["worktree"];
        if !old.is_null() {
            return Ok(git::validate(&r.path, &self.store.base, old)?
                .to_string_lossy()
                .into());
        }
        if !use_worktree {
            return Ok(r.path);
        }
        let slug = format!(
            "t{}-{}",
            i + 1,
            &text(b, "id")[..8.min(text(b, "id").len())]
        );
        let wt = git::create(&r.path, &self.store.base, &slug)?;
        *b = self.store.update_board(
            &r.path,
            text(b, "id"),
            i,
            "handoff",
            &json!({"worktree":wt}),
        )?;
        Ok(text(&wt, "path").into())
    }
    fn cli_chain(
        self: &Arc<Self>,
        prompt: &str,
        workdir: &str,
        fallback: bool,
        neon: bool,
        level: &str,
        planning: bool,
    ) -> R<String> {
        let r = self.rt();
        let chain = if neon {
            ["gemini", "codex", "claude"]
        } else {
            ["codex", "claude", "gemini"]
        };
        let mut prompt = util::redact(prompt);
        for key in chain.into_iter().take(if fallback { 3 } else { 1 }) {
            if self.cancel.load(Ordering::SeqCst) {
                return Err("Đã dừng tác vụ. Tiến độ được giữ lại.".into());
            }
            let current = self.rt();
            if current.quotas[key]["halt"] == true {
                return Err(format!("{} báo hạn chế sử dụng.", providers::name(key)));
            }
            if Self::limited(&current, key) {
                continue;
            }
            let model = if key == "gemini" && neon {
                format!("gemini-4-neon-{level}")
            } else {
                text(&r.cfg, key).into()
            };
            let app = self.clone();
            let key_owned = key.to_string();
            let progress = Arc::new(Mutex::new(String::new()));
            let saved = progress.clone();
            let emit: Emit = Arc::new(move |kind, v| {
                if kind == "text" {
                    *saved.lock().unwrap() = util::short(v.as_str().unwrap_or(""), 30000);
                }
                if ["activity", "action"].contains(&kind) {
                    app.event(
                        "status",
                        json!(format!(
                            "{} · {}",
                            providers::name(&key_owned),
                            v.as_str().unwrap_or("")
                        )),
                    );
                }
            });
            let result = self.run_model(
                key,
                &model,
                &prompt,
                Some(workdir),
                Execution {
                    read_only: neon,
                    planning,
                },
                emit,
            );
            if result.state == "ok" {
                return Ok(result.message);
            }
            let partial = progress.lock().unwrap().clone();
            if !partial.is_empty() {
                self.store.append(
                    &r.path,
                    &r.conv,
                    "system",
                    &format!("Tiến độ {key} trước khi gián đoạn\n{partial}"),
                    "",
                )?;
                prompt.push_str(&format!("\nTiến độ model trước\n{partial}"));
            }
            self.store.checkpoint(
                &r.path,
                &r.conv,
                providers::name(key),
                &result.state,
                workdir,
            )?;
            self.store.save_handoff(&r.path,&json!({"lastProgress":util::short(&partial,3000),"lastError":util::short(&result.message,1200)}),false)?;
            if result.state != "quota" {
                return Err(if result.state == "cancelled" {
                    "Đã dừng tác vụ. Các vòng đã xong và tiến độ đã lưu được giữ lại.".into()
                } else {
                    result.message
                });
            }
        }
        Err("Các CLI đã chọn đều hết hạn mức. Tiến độ được giữ lại.".into())
    }
    fn start_workflow(self: &Arc<Self>, action: &str, p: Value) -> R<()> {
        let r = self.rt();
        if !Path::new(&r.path).is_dir() {
            return Err("Thư mục dự án không tồn tại.".into());
        }
        let action = action.to_string();
        if action == "plan" {
            required(&p, "goal", 20000)?;
            let old = self.store.board(&r.path)?;
            if p["replaceId"] != old["id"] {
                return Err("Hãy xác nhận thay kế hoạch đang lưu.".into());
            }
            if !["high", "medium"].contains(&text(&p, "level")) {
                return Err("Chọn Neon High hoặc Medium.".into());
            }
        } else {
            self.task(
                &p,
                if action == "review" {
                    &["review"]
                } else {
                    &["pending", "sent"]
                },
            )?;
        }
        if ["pair_run", "codex_step"].contains(&action.as_str()) {
            if p["approved"] != true {
                return Err("Hãy xác nhận trước khi chạy tác vụ lập trình.".into());
            }
            workflow::validate_options(&p)?;
            Self::skill_ids(&p)?;
            let (board, index) = self.task(&p, &["pending", "sent"])?;
            let task = &board["tasks"][index];
            if task["handoff"]["verdict"] == "needs_human"
                || task["rounds"]
                    .as_array()
                    .and_then(|a| a.last())
                    .is_some_and(|v| {
                        v["actor"] != "human"
                            && workflow::parse_handoff(text(v, "text"))["verdict"] == "needs_human"
                    })
            {
                return Err(
                    "Hãy trả lời yêu cầu xác nhận trong công việc trước khi tiếp tục.".into(),
                );
            }
        }
        self.launch(move |app| {
            let rt = app.rt();
            let path = &rt.path;
            let fallback = rt.cfg["fallback"] == true && p["fallbackApproved"] == true;
            if action == "plan" {
                app.event("status", json!("Neon đang lập kế hoạch…"));
                let (_, auto) = skills::auto_context(path, text(&p, "goal"), &[]);
                let prompt = workflow::planner_prompt(
                    text(&p, "goal"),
                    &app.store.notes(path)?,
                    &app.store.context(path)?,
                    &auto,
                );
                let raw = app.cli_chain(&prompt, path, fallback, true, text(&p, "level"), true)?;
                let b = workflow::create_board(text(&p, "goal"), text(&p, "level"), &raw)?;
                if app.cancel.load(Ordering::SeqCst) {
                    return Err("Đã dừng lập kế hoạch.".into());
                }
                app.store.save_board(path, &b)?;
                app.event(
                    "plan_ready",
                    json!({
                    "board":b,"provider":"Neon"}
                    ),
                );
                return Ok(());
            }

            let (mut b, i) = app.task(
                &p,
                if action == "review" {
                    &["review"]
                } else {
                    &["pending", "sent"]
                },
            )?;
            let workdir = app.ensure_workdir(&mut b, i, p["useWorktree"] == true)?;

            if action == "review" {
                app.event("status", json!("Neon đang kiểm tra kết quả…"));
                let (_, auto) =
                    skills::auto_context(&workdir, text(&b["tasks"][i], "instructions"), &[]);
                let prompt = workflow::review_prompt(&b, i, &auto);
                let feedback =
                    app.cli_chain(&prompt, &workdir, fallback, true, text(&b, "level"), false)?;
                b = app.store.update_board(
                    path,
                    text(&b, "id"),
                    i,
                    "feedback",
                    &json!({
                    "feedback":util::short(&feedback,20000)}
                    ),
                )?;
                app.event(
                    "plan_ready",
                    json!({
                    "board":b}
                    ),
                );
                return Ok(());
            }

            let ids = Self::skill_ids(&p)?;
            let manual = skills::instructions(path, &ids)?;
            let (active, auto) = skills::auto_context(
                &workdir,
                &format!(
                    "{} {}",
                    text(&b, "goal"),
                    text(&b["tasks"][i], "instructions")
                ),
                &ids,
            );
            let skilltext = format!("{manual}\n{auto}");
            let names = active
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|s| s["name"].as_str())
                .collect::<Vec<_>>();
            b = app.store.update_board(
                path,
                text(&b, "id"),
                i,
                "handoff",
                &json!({
                "autoSkills":names}
                ),
            )?;

            let schedule = if action == "codex_step" {
                vec![(
                    "codex".into(),
                    if b["tasks"][i]["rounds"]
                        .as_array()
                        .is_some_and(|a| !a.is_empty())
                    {
                        "refine".into()
                    } else {
                        "implement".into()
                    },
                )]
            } else {
                workflow::remaining(
                    &b["tasks"][i],
                    p["lead"].as_str().unwrap_or("muse"),
                    p["cycles"].as_u64().unwrap_or(2) as usize,
                )
            };

            let rounds = b["tasks"][i]["rounds"]
                .as_array()
                .map(Vec::len)
                .unwrap_or(0);
            if rounds + schedule.len() > 12 {
                return Err("Mỗi công việc tối đa 12 vòng. Hãy chốt kết quả để kiểm tra.".into());
            }
            if schedule.iter().any(|(actor, _)| actor == "muse") && !app.fixture {
                muse::status(app.cancel.clone())?;
            }

            let mut previous: HashMap<String, (String, Value)> = HashMap::new();
            for (step, (actor, role)) in schedule.iter().enumerate() {
                if app.cancel.load(Ordering::SeqCst) {
                    return Err("Đã dừng. Các vòng đã xong được giữ lại.".into());
                }
                app.event(
                    "status",
                    json!(format!(
                        "Vòng {}/{} · {} đang {}…",
                        step + 1,
                        schedule.len(),
                        actor,
                        role
                    )),
                );
                let context = format!(
                    "{}\nTrạng thái Git\n{}",
                    app.store.context(path)?,
                    git::snapshot(&workdir)
                );
                let prompt = workflow::pair_prompt(&b, i, actor, role, &context, &skilltext);
                let reply = if actor == "muse" {
                    if app.fixture {
                        if role == "propose" {
                            "Implement fixture-result.txt and verify it.".into()
                        } else {
                            "[ĐẠT] fixture-result.txt contains verified.".into()
                        }
                    } else {
                        let t = Instant::now();
                        let res = muse::send(
                            &util::clean(path, &util::clean(&workdir, &prompt, 49000), 49000),
                            app.cancel.clone(),
                        );
                        app.telemetry_record(
                            "muse_mcp",
                            &match &res {
                                Ok(s) => ModelResult::new("ok", s.clone()),
                                Err(e) => ModelResult::new("error", e.clone()),
                            },
                            t.elapsed().as_millis(),
                        );
                        res?
                    }
                } else {
                    app.cli_chain(
                        &prompt,
                        &workdir,
                        p["workerFallback"] == true,
                        false,
                        "medium",
                        false,
                    )?
                };
                b = app.store.update_board(
                    path,
                    text(&b, "id"),
                    i,
                    "round",
                    &json!({
                    "actor":actor,"role":role,"text":util::short(&util::redact(&reply),30000)}
                    ),
                )?;
                let parsed = workflow::parse_handoff(&reply);
                let snap = git::snapshot(&workdir);
                let verdict = if actor == "codex" && parsed["verdict"] == "pass" {
                    "refine"
                } else {
                    text(&parsed, "verdict")
                };
                let owner = if verdict == "needs_human" {
                    "human"
                } else if verdict == "pass" {
                    "neon"
                } else if actor == "muse" {
                    "codex"
                } else {
                    "muse"
                };
                b=app.store.update_board(path,text(&b,"id"),i,"handoff",&json!({
"owner":owner,"verdict":verdict,"note":parsed["note"],"changedFiles":snap["files"]}
))?;
                app.store.workflow_checkpoint(
                    path,
                    text(&b, "goal"),
                    &workflow::summarize(&b["tasks"][i]),
                    if verdict == "needs_human" {
                        "Cần người dùng xác nhận."
                    } else {
                        ""
                    },
                    &workdir,
                )?;
                app.event(
                    "plan_ready",
                    json!({
                    "board":b}
                    ),
                );
                if verdict == "needs_human" {
                    return Ok(());
                }
                if actor == "muse" && role == "critique" && verdict == "pass" {
                    break;
                }
                let repeated = previous
                    .get(actor)
                    .is_some_and(|(old, git)| old == &reply && git == &snap);
                previous.insert(actor.clone(), (reply, snap));
                if repeated {
                    b = app.store.update_board(
                        path,
                        text(&b, "id"),
                        i,
                        "handoff",
                        &json!({
                        "owner":"neon","verdict":"stalled"}
                        ),
                    )?;
                    break;
                }
            }

            if action != "codex_step" {
                let summary = workflow::summarize(&b["tasks"][i]);
                b = app.store.update_board(
                    path,
                    text(&b, "id"),
                    i,
                    "handoff",
                    &json!({
                    "owner":"neon"}
                    ),
                )?;
                b = app.store.update_board(
                    path,
                    text(&b, "id"),
                    i,
                    "result",
                    &json!({
                    "result":util::short(&summary,48000)}
                    ),
                )?;
            }
            app.store.workflow_checkpoint(
                path,
                text(&b, "goal"),
                &workflow::summarize(&b["tasks"][i]),
                "",
                &workdir,
            )?;
            app.event(
                "plan_ready",
                json!({
                "board":b}
                ),
            );
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn app() -> (tempfile::TempDir, Arc<App>) {
        let t = tempfile::tempdir().unwrap();
        let app = App::new(t.path().join("store"), true, false, String::new()).unwrap();
        (t, app)
    }
    fn wait(app: &App) {
        let start = Instant::now();
        while app.busy.load(Ordering::SeqCst) {
            app.poll();
            assert!(start.elapsed() < Duration::from_secs(10));
            thread::sleep(Duration::from_millis(10));
        }
    }
    #[test]
    fn diagnostics_are_available_without_a_project_and_do_not_start_work() {
        let (_t, a) = app();
        let report = a.dispatch("provider_diagnostics", &json!({})).unwrap();
        let rows = report["providers"].as_array().unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(
            (rows[0]["id"].as_str(), rows[0]["state"].as_str()),
            (Some("codex"), Some("ready"))
        );
        assert_eq!(
            (rows[1]["id"].as_str(), rows[1]["state"].as_str()),
            (Some("antigravity"), Some("login_required"))
        );
        assert_eq!(
            (rows[2]["id"].as_str(), rows[2]["state"].as_str()),
            (Some("muse"), Some("unreachable"))
        );
        assert!(rows.iter().all(|row| !text(row, "detail").is_empty()));
        let state = a.state().unwrap();
        assert_eq!(state["path"], "");
        assert_eq!(state["messages"], json!([]));
        assert!(!a.busy.load(Ordering::SeqCst));
    }
    #[test]
    fn fixture_chat_persists_and_isolates_threads() {
        let (_t, a) = app();
        a.dispatch("send", &json!({"text":"hello","approved":true}))
            .unwrap();
        wait(&a);
        let state = a.state().unwrap();
        assert_eq!(state["messages"][1]["text"], "fixture direct response 🦀");
        a.dispatch("new_conversation", &json!({})).unwrap();
        assert_eq!(a.state().unwrap()["messages"], json!([]));
    }
    #[test]
    fn cannot_change_conversation_during_worker() {
        let (_t, a) = app();
        a.dispatch("send", &json!({"text":"hello","approved":true}))
            .unwrap();
        assert!(a.dispatch("new_conversation", &json!({})).is_err());
        a.stop();
        wait(&a);
    }
    #[test]
    fn provider_approval_is_checked_before_appending() {
        let (_t, a) = app();
        assert!(a.dispatch("send", &json!({"text":"hello"})).is_err());
        assert_eq!(a.state().unwrap()["messages"], json!([]));
    }
    #[test]
    fn invalid_model_configuration_is_rejected() {
        let (_t, a) = app();
        assert!(a
            .dispatch("configure", &json!({"gemini":"bad model"}))
            .is_err());
        assert_eq!(
            a.state().unwrap()["settings"]["gemini"],
            "gemini-4-neon-medium"
        );
    }
    fn project(a: &Arc<App>) -> String {
        let path = a.store.base.join("project");
        fs::create_dir_all(&path).unwrap();
        for args in [
            vec!["init", "--quiet"],
            vec![
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@localhost",
                "commit",
                "--quiet",
                "--allow-empty",
                "-m",
                "initial",
            ],
        ] {
            let mut command = util::command("git");
            command.args(args).current_dir(&path);
            assert_eq!(
                util::capture(command, None, Duration::from_secs(10))
                    .unwrap()
                    .code,
                0
            );
        }
        let path = path.to_string_lossy().into_owned();
        a.open(path.clone()).unwrap();
        path
    }
    #[test]
    fn complete_workflow_worktree_review_approval_apply_and_restart() {
        let (_t, a) = app();
        let path = project(&a);
        a.dispatch(
            "plan",
            &json!({"goal":"Create and test a file","level":"high","replaceId":null}),
        )
        .unwrap();
        wait(&a);
        let b = a.store.board(&path).unwrap();
        assert_eq!(b["tasks"][0]["status"], "pending");
        let reference = json!({"id":b["id"],"index":0,"approved":true,"useWorktree":true,"lead":"muse","cycles":2,"workerFallback":false});
        a.dispatch("pair_run", &reference).unwrap();
        wait(&a);
        let b = a.store.board(&path).unwrap();
        assert_eq!(b["tasks"][0]["status"], "review", "{b}");
        assert!(!Path::new(&path).join("fixture-result.txt").exists());
        let wt = b["tasks"][0]["handoff"]["worktree"].clone();
        assert_eq!(
            fs::read_to_string(Path::new(text(&wt, "path")).join("fixture-result.txt")).unwrap(),
            "verified"
        );
        assert_eq!(b["tasks"][0]["rounds"].as_array().unwrap().len(), 3);
        a.dispatch("review", &reference).unwrap();
        wait(&a);
        assert!(!text(&a.store.board(&path).unwrap()["tasks"][0], "feedback").is_empty());
        a.dispatch(
            "task",
            &json!({"id":b["id"],"index":0,"operation":"approve","fields":{}}),
        )
        .unwrap();
        assert_eq!(a.store.board(&path).unwrap()["tasks"][0]["status"], "done");
        a.dispatch("exec_mode", &json!({"mode":"readonly"}))
            .unwrap();
        let patch = json!({"id":b["id"],"index":0,"approved":true,"branch":wt["branch"]});
        assert!(a.dispatch("worktree_apply", &patch).is_err());
        a.dispatch("exec_mode", &json!({"mode":"local"})).unwrap();
        a.dispatch("worktree_apply", &patch).unwrap();
        assert_eq!(
            fs::read_to_string(Path::new(&path).join("fixture-result.txt")).unwrap(),
            "verified"
        );
        a.dispatch("worktree_remove", &patch).unwrap();
        assert!(!Path::new(text(&wt, "path")).exists());
        let reopened = App::new(a.store.base.clone(), true, false, String::new()).unwrap();
        reopened.open(path.clone()).unwrap();
        assert_eq!(
            reopened.store.board(&path).unwrap()["tasks"][0]["status"],
            "done"
        );
        assert!(reopened.store.handoff(&path).unwrap()["updated"]
            .as_str()
            .is_some());
    }
    #[test]
    fn compact_returns_history_and_preserves_original_messages() {
        let (_t, a) = app();
        for (role, s) in [
            ("user", "first goal"),
            ("assistant", "first reply"),
            ("user", "new request"),
            ("assistant", "new reply"),
        ] {
            a.store.append("", "", role, s, "").unwrap();
        }
        let rows = a.dispatch("compact", &json!({})).unwrap();
        assert_eq!(rows.as_array().unwrap().len(), 5);
        assert!(text(&rows[4], "text").starts_with("[BẢN NÉN NGỮ CẢNH]"));
        assert_eq!(rows[0]["text"], "first goal");
    }
    #[test]
    fn cancelled_chat_keeps_request_and_stops_before_reply() {
        let (_t, a) = app();
        a.dispatch("send", &json!({"text":"keep this request","approved":true}))
            .unwrap();
        a.stop();
        wait(&a);
        let rows = a.state().unwrap()["messages"].clone();
        assert_eq!(rows[0]["text"], "keep this request");
        assert!(rows
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["role"] != "assistant"));
        assert!(!a.busy.load(Ordering::SeqCst));
    }
    #[test]
    fn cannot_approve_unfinished_task_or_run_stale_plan() {
        let (_t, a) = app();
        let path = project(&a);
        let b = workflow::create_board(
            "goal",
            "high",
            r#"{"tasks":[{"title":"a","instructions":"b","acceptance":"c"}]}"#,
        )
        .unwrap();
        a.store.save_board(&path, &b).unwrap();
        assert!(a
            .dispatch(
                "task",
                &json!({"id":b["id"],"index":0,"operation":"approve","fields":{}})
            )
            .is_err());
        assert!(a
            .dispatch("pair_run", &json!({"id":"stale","index":0,"approved":true}))
            .is_err());
        assert!(!a.busy.load(Ordering::SeqCst));
    }
}
