use crate::{
    accounts::{self, AccountStore},
    codex_auth, diagnostics, git, muse,
    providers::{self, Emit, Execution, ModelResult},
    room, skills,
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
    room: room::RoomConfig,
    accounts: AccountStore,
    modes: HashMap<(String, String), String>,
    convs: HashMap<String, String>,
    cooldowns: HashMap<String, i64>,
    telemetry: Value,
}
pub struct App {
    pub store: Store,
    pub fixture: bool,
    pub exiting: Arc<AtomicBool>,
    pub busy: AtomicBool,
    cancel: Arc<AtomicBool>,
    runtime: Mutex<Runtime>,
    operation: Mutex<()>,
    events: Mutex<VecDeque<Value>>,
    worker: Mutex<Option<thread::JoinHandle<()>>>,
    refreshing: AtomicBool,
    last_refresh: Mutex<Option<Instant>>,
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
                Ok(mut v) => {
                    if v["codex"]
                        .as_str()
                        .is_some_and(crate::util::looks_like_api_key)
                    {
                        v["codex"] = json!("");
                        warning = Some(
                            if crate::util::atomic_write(
                                &base.join("settings.json"),
                                v.to_string().as_bytes(),
                            )
                            .is_ok()
                            {
                                "Đã xóa API key khỏi ô model. Mở Kết nối Codex để nhập URL, model và key mới."
                            } else {
                                "Đã ẩn API key trong ô model. Không ghi được settings.json. Hãy lưu lại cài đặt."
                            },
                        );
                    }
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
        if codex_auth::active(&base) {
            quotas["codex"] = codex_api_quota();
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
            room: room::RoomConfig::load(&base),
            accounts: AccountStore::load(&base),
            modes: HashMap::new(),
            convs: HashMap::new(),
            cooldowns: HashMap::new(),
            telemetry,
        };
        let app = Arc::new(Self {
            store,
            fixture,
            exiting: Arc::new(AtomicBool::new(false)),
            busy: AtomicBool::new(false),
            cancel: Arc::new(AtomicBool::new(false)),
            runtime: Mutex::new(rt),
            operation: Mutex::new(()),
            events: Mutex::new(VecDeque::new()),
            worker: Mutex::new(None),
            refreshing: AtomicBool::new(false),
            last_refresh: Mutex::new(None),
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
            json!({"path":r.path,"projects":self.store.projects()?,"messages":self.store.history(&r.path,&r.conv)?,"notes":self.store.notes(&r.path)?,"settings":r.cfg,"models":r.models,"quotas":r.quotas,"busy":self.busy.load(Ordering::SeqCst),"theme":r.theme,"readOnly":Self::mode(&r)=="readonly","leadWorker":r.lead,"room":r.room.to_json(),"accounts":r.accounts.to_public_json(&self.store.base),"autoSkills":true,"conversation":r.conv,"conversations":self.store.conversations(&r.path)?,"execMode":Self::mode(&r),"hasGit":git::is_repo(&r.path),"codexAuth":codex_auth::status(&self.store.base)}),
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
        self.refresh_inner(false);
    }
    pub fn refresh_force(self: &Arc<Self>) {
        self.refresh_inner(true);
    }
    fn refresh_inner(self: &Arc<Self>, force: bool) {
        if !self.online || self.fixture {
            return;
        }
        if !force {
            let recent = self
                .last_refresh
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .is_some_and(|t| t.elapsed() < Duration::from_secs(60));
            if recent {
                return;
            }
        }
        if self.refreshing.swap(true, Ordering::SeqCst) {
            return;
        }
        *self.last_refresh.lock().unwrap_or_else(|p| p.into_inner()) = Some(Instant::now());
        let app = self.clone();
        thread::spawn(move || {
            let (api, codex_home) = {
                let r = app.rt();
                let acc = r.accounts.active_account("codex");
                match acc.kind.as_str() {
                    "api_key" => (true, None),
                    "oauth" => (
                        false,
                        Some(r.accounts.profile_dir(&app.store.base, "codex", &acc.id)),
                    ),
                    _ => (codex_auth::active(&app.store.base), None),
                }
            };
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                providers::read_quotas(&app.store.base, !api, codex_home.as_deref())
            }));
            if let Ok((q, m)) = result {
                let mut r = app.runtime.lock().unwrap();
                let still_api = {
                    let acc = r.accounts.active_account("codex");
                    acc.kind == "api_key"
                        || (acc.kind == "default" && codex_auth::active(&app.store.base))
                };
                if let Some(o) = q.as_object() {
                    for (k, v) in o {
                        if k == "codex" && (api || still_api) {
                            continue;
                        }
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
        if matches!(
            action,
            "codex_auth_check" | "codex_auth_probe" | "account_check"
        ) {
            let _check = self
                .diagnostic_check
                .try_lock()
                .map_err(|_| "Đang kiểm tra kết nối. Hãy thử lại sau.")?;
            if action == "account_check" {
                let provider = required(p, "provider", 20)?;
                let id = required(p, "id", 40)?;
                let r = self.rt();
                let acc = r.accounts.get_account(provider, id)?;
                let dir = r.accounts.profile_dir(&self.store.base, provider, &acc.id);
                return Ok(match (provider, acc.kind.as_str()) {
                    ("codex", "default") => diagnostics::codex(&self.store.base, self.fixture),
                    ("codex", "api_key") => diagnostics::codex(&dir, self.fixture),
                    ("codex", "oauth") => diagnostics::codex_oauth_profile(&dir, self.fixture),
                    ("claude", "claude_cli") => diagnostics::claude_cli_profile(&dir, self.fixture),
                    ("claude", _) => {
                        diagnostics::antigravity_status(&self.store.base, self.fixture)
                    }
                    ("gemini", "gemini_api_key") => {
                        diagnostics::gemini_api_profile(&dir, self.fixture)
                    }
                    ("gemini", _) => {
                        diagnostics::antigravity_status(&self.store.base, self.fixture)
                    }
                    ("muse", _) => {
                        let win_label = AccountStore::muse_window_label(&acc.id);
                        diagnostics::muse_profile_status(&win_label, &dir, &acc.label, self.fixture)
                    }
                    _ => json!({"id":provider,"state":"unknown","detail":"Chưa hỗ trợ kiểm tra."}),
                });
            }
            return Ok(if action == "codex_auth_probe" {
                diagnostics::probe_codex_api(
                    &self.store.base,
                    self.fixture,
                    text(&self.rt().cfg, "codex"),
                )
            } else {
                diagnostics::codex(&self.store.base, self.fixture)
            });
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
            "codex_auth_status",
            "accounts_status",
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
            "room_continue",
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
            "room_config" => {
                let mut cur = r.room.to_json();
                if let Some(o) = p.as_object() {
                    for (k, v) in o {
                        cur[k] = v.clone();
                    }
                }
                let next = room::RoomConfig::from_json(&cur)?;
                next.save(&self.store.base)?;
                self.runtime.lock().unwrap().room = next.clone();
                Ok(next.to_json())
            }
            "room_continue" => {
                let items = p["targets"]
                    .as_array()
                    .ok_or("Danh sách chuyển tiếp không hợp lệ.")?;
                let mut queue = Vec::new();
                for item in items.iter().take(3) {
                    let key = required(item, "key", 20)?;
                    if !room::ALL_MEMBERS.contains(&key) {
                        return Err("Model chuyển tiếp không hợp lệ.".into());
                    }
                    let from = item["from"].as_str().unwrap_or("").trim().to_string();
                    let note = item["note"].as_str().unwrap_or("").trim().to_string();
                    queue.push((key.to_string(), from, note));
                }
                if queue.is_empty() {
                    return Err("Không có model để chuyển tiếp.".into());
                }
                self.launch(move |app| app.room_run_queue(queue, false, true))?;
                self.store.history(path, &r.conv)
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
                self.refresh_force();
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
            "codex_auth_status" => Ok(codex_auth::status(&self.store.base)),
            "accounts_status" => Ok(r.accounts.to_public_json(&self.store.base)),
            "account_add" => {
                let mut rt = self.runtime.lock().unwrap();
                let acc = rt.accounts.add(&self.store.base, p)?;
                let snapshot = rt.accounts.to_public_json(&self.store.base);
                drop(rt);
                self.event("accounts", snapshot.clone());
                self.refresh();
                Ok(json!({"account": acc, "accounts": snapshot}))
            }
            "account_select" => {
                let provider = required(p, "provider", 20)?;
                let id = required(p, "id", 40)?;
                let mut rt = self.runtime.lock().unwrap();
                rt.accounts.select(&self.store.base, provider, id)?;
                rt.cooldowns.remove(provider);
                if provider == "codex" {
                    let acc = rt.accounts.active_account("codex");
                    rt.quotas["codex"] = if acc.kind == "api_key"
                        || (acc.kind == "default" && codex_auth::active(&self.store.base))
                    {
                        codex_api_quota()
                    } else {
                        json!({"percent":null,"detail":"Chưa đọc hạn mức ChatGPT."})
                    };
                    self.event("quota", json!({"quotas":rt.quotas,"models":rt.models}));
                }
                let snapshot = rt.accounts.to_public_json(&self.store.base);
                drop(rt);
                self.event("accounts", snapshot.clone());
                self.refresh_force();
                Ok(snapshot)
            }
            "account_remove" => {
                let provider = required(p, "provider", 20)?;
                let id = required(p, "id", 40)?;
                if provider == "muse" && id != "default" {
                    crate::muse_bridge::close_window_for(&AccountStore::muse_window_label(id));
                }
                let mut rt = self.runtime.lock().unwrap();
                rt.accounts.remove(&self.store.base, provider, id)?;
                rt.cooldowns.remove(provider);
                let snapshot = rt.accounts.to_public_json(&self.store.base);
                drop(rt);
                self.event("accounts", snapshot.clone());
                Ok(snapshot)
            }
            "account_auto_rotate" => {
                let enabled = p["enabled"].as_bool().ok_or("Trạng thái không hợp lệ.")?;
                let mut rt = self.runtime.lock().unwrap();
                rt.accounts.set_auto_rotate(&self.store.base, enabled)?;
                let snapshot = rt.accounts.to_public_json(&self.store.base);
                drop(rt);
                self.event("accounts", snapshot.clone());
                Ok(snapshot)
            }
            "account_login" => {
                let provider = required(p, "provider", 20)?;
                let id = required(p, "id", 40)?;
                let acc = r.accounts.get_account(provider, id)?;
                let dir = r.accounts.profile_dir(&self.store.base, provider, &acc.id);
                if self.fixture {
                    return Ok(json!({"started":true,"detail":"Fixture login started."}));
                }
                match (provider, acc.kind.as_str()) {
                    ("muse", _) => {
                        let win_label = AccountStore::muse_window_label(&acc.id);
                        crate::muse_bridge::open_login_window_for(&win_label, &dir, &acc.label)?;
                        Ok(json!({"started":true,"detail":format!("Đã mở cửa sổ Muse Web cho {}. Đăng nhập xong hãy bấm Kiểm tra.", acc.label)}))
                    }
                    ("codex", "oauth") => {
                        let exe = providers::find_cli("codex")?;
                        fs::create_dir_all(&dir).map_err(err)?;
                        spawn_interactive_login(&exe, &["login"], Some(("CODEX_HOME", &dir)), &dir)?;
                        Ok(json!({"started":true,"detail":format!("Đã mở cửa sổ đăng nhập ChatGPT cho {}. Hoàn tất trên trình duyệt rồi bấm Kiểm tra.", acc.label)}))
                    }
                    ("codex", "default") => {
                        let exe = providers::find_cli("codex")?;
                        spawn_interactive_login(&exe, &["login"], None, &self.store.base)?;
                        Ok(json!({"started":true,"detail":"Đã mở cửa sổ codex login cho tài khoản mặc định."}))
                    }
                    ("claude", "claude_cli") => {
                        let exe = providers::find_claude_cli()?;
                        fs::create_dir_all(&dir).map_err(err)?;
                        spawn_interactive_login(
                            &exe,
                            &["auth", "login"],
                            Some(("CLAUDE_CONFIG_DIR", &dir)),
                            &dir,
                        )?;
                        Ok(json!({"started":true,"detail":format!("Đã mở cửa sổ đăng nhập Claude Code cho {}. Hoàn tất trên trình duyệt rồi bấm Kiểm tra.", acc.label)}))
                    }
                    ("gemini", "default") | ("claude", "default") => Err(
                        "Tài khoản Antigravity OAuth lưu trong Windows Credential Manager (chỉ 1 acc Google OAuth cùng lúc). Để đổi acc Antigravity, mở terminal chạy agy và gõ /logout rồi đăng nhập lại; hoặc thêm tài khoản API Key / Claude Code OAuth ở bên dưới."
                            .into(),
                    ),
                    _ => Err("Tài khoản dạng API key không cần đăng nhập trình duyệt. Hãy bấm Kiểm tra.".into()),
                }
            }
            "codex_auth_config" => {
                let mut r = self.runtime.lock().unwrap();
                let status = codex_auth::configure(&self.store.base, p)?;
                r.cooldowns.remove("codex");
                r.quotas["codex"] = if status["mode"] == "api_key" {
                    codex_api_quota()
                } else {
                    json!({"percent":null,"detail":"Chưa đọc hạn mức ChatGPT."})
                };
                self.event("quota", json!({"quotas":r.quotas,"models":r.models}));
                Ok(status)
            }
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
                            let acc = r.accounts.active_account("muse");
                            let dir = r.accounts.profile_dir(&self.store.base, "muse", &acc.id);
                            let win_label = AccountStore::muse_window_label(&acc.id);
                            muse::status_for_profile(
                                &win_label,
                                &dir,
                                &acc.label,
                                self.cancel.clone(),
                            )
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
                            let acc = r.accounts.active_account("muse");
                            let dir = r.accounts.profile_dir(&self.store.base, "muse", &acc.id);
                            let win_label = AccountStore::muse_window_label(&acc.id);
                            muse::send_stream_for_profile(
                                &win_label,
                                &dir,
                                &acc.label,
                                s,
                                self.cancel.clone(),
                                None,
                            )?
                        };
                        Ok(json!({"answer":answer}))
                    }
                })();
                self.busy.store(false, Ordering::SeqCst);
                result
            }
            "mcp_launch" => {
                if crate::muse_bridge::available() {
                    let acc = r.accounts.active_account("muse");
                    let dir = r.accounts.profile_dir(&self.store.base, "muse", &acc.id);
                    let win_label = AccountStore::muse_window_label(&acc.id);
                    return crate::muse_bridge::open_login_window_for(&win_label, &dir, &acc.label);
                }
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
                let h = self.store.history(path, &r.conv)?;
                let user_text = if action == "send" {
                    required(p, "text", 20000)?.trim().to_string()
                } else {
                    h.as_array()
                        .unwrap()
                        .iter()
                        .rev()
                        .find(|v| v["role"] == "user")
                        .map(|v| text(v, "text").to_string())
                        .unwrap_or_default()
                };
                let room_plan = room::resolve_plan(&user_text, text(&r.cfg, "first"), &r.room);
                let needs_approval = if let Some(ref plan) = room_plan {
                    plan.targets.len() > 1
                        || (plan.allow_handoff && r.room.auto_handoff && r.room.members.len() > 1)
                } else {
                    r.cfg["fallback"] == true
                };
                if needs_approval && p["approved"] != true {
                    return Err("Hãy xác nhận chia sẻ ngữ cảnh giữa các model.".into());
                }
                if action == "retry" && p["confirmed"] != true {
                    return Err("Hãy xác nhận thử lại yêu cầu.".into());
                }
                if action == "send" {
                    self.store.append(path, &r.conv, "user", &user_text, "")?;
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
                if let Some(plan) = room_plan {
                    let queue = plan
                        .targets
                        .into_iter()
                        .map(|k| (k, String::new(), String::new()))
                        .collect();
                    self.launch(move |app| {
                        app.room_run_queue(queue, plan.broadcast, plan.allow_handoff)
                    })?;
                } else {
                    self.launch(move |app| app.chat_run(paid))?;
                }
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
    fn prompt(&self, r: &Runtime, workdir: &str, handoff: bool, provider_key: &str) -> R<String> {
        let h = self.store.history(&r.path, &r.conv)?;
        let rows = h.as_array().unwrap();
        let latest = rows
            .iter()
            .rposition(|v| v["role"] == "user")
            .ok_or("Chưa có yêu cầu.")?;
        let latest_text = text(&rows[latest], "text");
        if provider_key == "muse" && r.path.is_empty() && !handoff {
            let has_other_context = rows[..latest].iter().any(|v| {
                v["role"] == "assistant" && !matches!(text(v, "provider"), "Muse" | "Muse Web")
                    || (v["role"] == "system" && text(v, "text").starts_with("[BẢN NÉN NGỮ CẢNH]"))
            });
            if !has_other_context {
                return Ok(util::short(&util::redact(latest_text), 20000));
            }
        }
        let skills = if r.path.is_empty() && !latest_text.contains('@') && latest_text.len() < 80 {
            String::new()
        } else {
            skills::auto_context(workdir, latest_text, &[]).1
        };
        let head = if r.path.is_empty() {
            "Bạn đang trò chuyện trực tiếp qua Relay. Chỉ trả lời văn bản, không dùng công cụ, đọc tệp hoặc chạy lệnh. Chưa gắn dự án. Ưu tiên yêu cầu mới nhất."
        } else if matches!(provider_key, "muse" | "spark") {
            "Bạn đang trò chuyện qua Relay (chỉ trả lời văn bản, không truy cập trực tiếp tệp trên máy). Dựa trên ghi chú, lịch sử, trạng thái Git và yêu cầu mới nhất để hỗ trợ dự án."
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
        execution: Execution<'_>,
        emit: Emit,
    ) -> ModelResult {
        let Execution {
            read_only,
            planning,
            fast,
            ..
        } = execution;
        let started = Instant::now();
        let result = if self.fixture {
            for _ in 0..5 {
                if self.cancel.load(Ordering::SeqCst) {
                    return ModelResult::new("cancelled", "");
                }
                thread::sleep(Duration::from_millis(20));
            }
            let response = if prompt.contains("FIXTURE_QUOTA_FIRST")
                && self.rt().accounts.active_account(key).id == "default"
            {
                return ModelResult::new("quota", "fixture quota exceeded on default account");
            } else if prompt.contains("FIXTURE_HANDOFF_CLAUDE") && key == "gemini" {
                "Mình đã lên dàn ý ngắn.\n@claude: viết tiếp phần chính giúp mình nhé.".into()
            } else if key == "muse" {
                "fixture muse web response 🦀".into()
            } else if planning {
                json!({"tasks":[{"title":"fixture task","instructions":"Create fixture-result.txt","acceptance":"File contains verified"}]}).to_string()
            } else if read_only && folder.is_some() {
                "Yêu cầu đạt. Bằng chứng được ghi nhận. Duyệt kết quả.".into()
            } else if let Some(folder) = folder {
                if let Err(e) = fs::write(Path::new(folder).join("fixture-result.txt"), "verified")
                {
                    return ModelResult::new("error", err(e));
                }
                "Implemented fixture-result.txt. [CHUYỂN MUSE]".into()
            } else if prompt.contains("phòng chat nhóm Relay") {
                format!("Chào bạn, mình là {} 🦀", providers::name(key))
            } else {
                "fixture direct response 🦀".into()
            };
            emit("text", json!(response));
            ModelResult::new("ok", response)
        } else if key == "muse" {
            emit("activity", json!("Đang gửi tới Muse Web…"));
            let cleaned = util::clean(folder.unwrap_or(""), prompt, 49000);
            let acc = self.rt().accounts.active_account("muse");
            let dir = self
                .rt()
                .accounts
                .profile_dir(&self.store.base, "muse", &acc.id);
            let win_label = AccountStore::muse_window_label(&acc.id);
            let on_chunk = |chunk: &str| emit("text", json!(chunk));
            match muse::send_stream_for_profile(
                &win_label,
                &dir,
                &acc.label,
                &cleaned,
                self.cancel.clone(),
                Some(&on_chunk),
            ) {
                Ok(reply) => {
                    emit("text", json!(reply));
                    ModelResult::new("ok", reply)
                }
                Err(_) if self.cancel.load(Ordering::SeqCst) => ModelResult::new("cancelled", ""),
                Err(e) => ModelResult::new("error", e),
            }
        } else {
            let acc = self.rt().accounts.active_account(key);
            let profile_dir = self
                .rt()
                .accounts
                .profile_dir(&self.store.base, key, &acc.id);
            let mut eff_model = model.to_string();
            let mut codex_api_profile = None;
            let mut codex_home_dir = None;
            let mut claude_cfg_dir = None;
            let mut gemini_key_val = None;

            match (key, acc.kind.as_str()) {
                ("codex", "default") => match codex_auth::load(&self.store.base) {
                    Ok(secret) => codex_api_profile = secret,
                    Err(error) => return ModelResult::new("error", error),
                },
                ("codex", "api_key") => match codex_auth::load(&profile_dir) {
                    Ok(Some(secret)) => codex_api_profile = Some(secret),
                    Ok(None) => {
                        return ModelResult::new("error", "Tài khoản Codex API này chưa có key.")
                    }
                    Err(error) => return ModelResult::new("error", error),
                },
                ("codex", "oauth") => {
                    codex_home_dir = Some(profile_dir.clone());
                    if !acc.model.is_empty() {
                        eff_model = acc.model.clone();
                    }
                }
                ("claude", "claude_cli") => {
                    claude_cfg_dir = Some(profile_dir.clone());
                    eff_model = acc.model.clone();
                }
                ("gemini", "gemini_api_key") => match accounts::load_gemini_key(&profile_dir) {
                    Ok(k) => {
                        gemini_key_val = Some(k);
                        eff_model = acc.model.clone();
                    }
                    Err(error) => return ModelResult::new("error", error),
                },
                _ => {}
            }
            let api_base_dir = if acc.kind == "api_key" {
                profile_dir.as_path()
            } else {
                self.store.base.as_path()
            };
            providers::run_model(
                key,
                &eff_model,
                prompt,
                folder,
                Execution {
                    read_only,
                    planning,
                    probe: false,
                    fast,
                    codex_api: codex_api_profile.as_ref().map(|p| (api_base_dir, p)),
                    codex_home: codex_home_dir.as_deref(),
                    claude_config: claude_cfg_dir.as_deref(),
                    gemini_api_key: gemini_key_val.as_deref(),
                },
                self.cancel.clone(),
                emit,
            )
        };
        let metric_key = if key == "muse" { "muse_mcp" } else { key };
        self.telemetry_record(metric_key, &result, started.elapsed().as_millis());
        result
    }
    fn run_model_with_rotation(
        self: &Arc<Self>,
        key: &str,
        model: &str,
        prompt: &str,
        folder: Option<&str>,
        execution: Execution<'_>,
        emit: Emit,
    ) -> ModelResult {
        let mut tried = Vec::new();
        loop {
            let current_acc = self.rt().accounts.active_account(key);
            tried.push(current_acc.id.clone());
            let result = self.run_model(key, model, prompt, folder, execution, emit.clone());
            if result.state != "quota" || self.cancel.load(Ordering::SeqCst) {
                return result;
            }
            let next_opt = {
                let r = self.rt();
                if r.accounts.auto_rotate {
                    r.accounts.next_account(key, &tried)
                } else {
                    None
                }
            };
            let Some(next_acc) = next_opt else {
                return result;
            };
            let snapshot = {
                let mut rt = self.runtime.lock().unwrap();
                if rt
                    .accounts
                    .select(&self.store.base, key, &next_acc.id)
                    .is_err()
                {
                    return result;
                }
                rt.cooldowns.remove(key);
                rt.accounts.to_public_json(&self.store.base)
            };
            self.event("accounts", snapshot);
            let r = self.rt();
            let note = format!(
                "{} ({}) hết hạn mức → tự đổi sang {}.",
                providers::name(key),
                current_acc.label,
                next_acc.label
            );
            let _ = self.store.append(&r.path, &r.conv, "system", &note, "");
            if let Ok(hist) = self.store.history(&r.path, &r.conv) {
                self.event("history", hist);
            }
        }
    }
    fn chat_run(self: Arc<Self>, paid: bool) -> R<()> {
        let r = self.rt();
        let order = providers::order(&r.cfg);
        let workdir = if Self::mode(&r) == "worktree" && order.iter().any(|k| k != "muse") {
            text(&self.chat_worktree(true)?, "path").to_string()
        } else {
            r.path.clone()
        };
        let mut handoff = false;
        let mut success = false;
        for key in order {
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
            let raw_prompt = self.prompt(&r, &workdir, handoff, &key)?;
            let prompt = if key == "muse" && !r.path.is_empty() && r.path != workdir {
                util::clean(&r.path, &raw_prompt, 49000)
            } else {
                raw_prompt
            };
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
            let mut model = if key == "muse" {
                muse::MODEL.into()
            } else {
                text(&r.cfg, &key).to_string()
            };
            if key == "muse" {
                self.event("stream", json!({"provider":provider,"text":""}));
            }
            let is_lead_cmd = prompt.contains("/lead ");
            if key == "gemini" && r.lead && (!r.path.is_empty() || is_lead_cmd) {
                let h = self.store.history(&r.path, &r.conv)?;
                if is_lead_cmd
                    || handoff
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
            let fast_chat = r.path.is_empty() && !is_lead_cmd;
            let result = self.run_model_with_rotation(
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
                    probe: false,
                    fast: fast_chat,
                    codex_api: None,
                    ..Execution::default()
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
            let result = self.spark.run(
                &self.prompt(&r, &workdir, true, "spark")?,
                self.cancel.clone(),
            );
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
    fn room_prompt(
        &self,
        r: &Runtime,
        workdir: &str,
        key: &str,
        broadcast: bool,
        delegated_from: &str,
        directive: &str,
    ) -> R<String> {
        let h = self.store.history(&r.path, &r.conv)?;
        let rows = h.as_array().unwrap();
        let latest = rows
            .iter()
            .rposition(|v| v["role"] == "user")
            .ok_or("Chưa có yêu cầu.")?;
        let latest_text = text(&rows[latest], "text");
        let name = providers::name(key);
        let roster = room::member_list_label(&r.room.members);
        let mut head = if key == "muse" {
            let mut s = format!(
                "Bạn là {name} trong phòng chat nhóm cùng {roster}. Trả lời ngắn gọn tự nhiên đúng vai {name}, chỉ bằng văn bản."
            );
            if broadcast {
                s.push_str(" Tin nhắn chung cho cả phòng, chỉ trả lời 1 đến 3 câu gọn gàng.");
            } else {
                s.push_str(
                    " Nếu được yêu cầu giao việc cho AI khác, thêm dòng cuối dạng @tên: nhiệm vụ.",
                );
            }
            s
        } else {
            let mut s = format!(
                "Bạn là {name} (@{key}) đang ở trong phòng chat nhóm Relay cùng người dùng và các AI: {roster}.\n\
                 - Trả lời đúng vai {name}, tự nhiên và ngắn gọn như group chat thật. Đọc tin nhắn trước đó trong phòng để không lặp lại ý người khác.\n\
                 - KHÔNG giả làm AI khác và KHÔNG viết thay phần trả lời của AI khác.\n\
                 - Chỉ khi người dùng yêu cầu bạn điều phối hoặc giao việc cho AI khác trong phòng, hãy kết thúc bằng dòng riêng theo dạng:\n\
                   @<tên>: <nhiệm vụ cụ thể>\n\
                   (ví dụ: @codex: viết mã phần X). Không dùng dòng @<tên>: khi chỉ chào hỏi hoặc trả lời bình thường."
            );
            if r.path.is_empty() {
                s.push_str("\n- Chỉ trả lời bằng văn bản, không tự ý đọc/sửa tệp hay chạy lệnh.");
            } else if Self::mode(r) == "readonly" {
                s.push_str("\n- CHỈ ĐỌC. Không sửa tệp hoặc chạy lệnh thay đổi hệ thống.");
            } else {
                s.push_str("\n- Bạn đang làm việc trong thư mục dự án hiện tại. Kiểm tra mã nguồn trước khi sửa và giữ nguyên thay đổi của người dùng.");
            }
            if broadcast {
                s.push_str("\n- Đây là tin nhắn chung cho cả phòng. Trả lời phần của riêng bạn thật gọn (1–3 câu nếu chỉ chào hỏi) và KHÔNG điều hướng thêm AI khác.");
            }
            s
        };
        if !delegated_from.is_empty() {
            head.push_str(&format!(
                "\n{delegated_from} vừa điều hướng lượt này cho bạn{}",
                if directive.is_empty() {
                    ".".into()
                } else {
                    format!(" với yêu cầu: {directive}")
                }
            ));
        }

        let mut parts = vec![head];
        if !r.path.is_empty() {
            parts.push(self.store.context(&r.path)?);
            parts.push(self.store.notes(&r.path)?);
            parts.push(git::snapshot(workdir).to_string());
            let (_, skills) = skills::auto_context(workdir, latest_text, &[]);
            if !skills.is_empty() {
                parts.push(skills);
            }
        }
        let start = rows[..latest]
            .iter()
            .rposition(|v| {
                v["role"] == "system" && text(v, "text").starts_with("[BẢN NÉN NGỮ CẢNH]")
            })
            .unwrap_or(0);
        let history = rows[start..latest]
            .iter()
            .filter(|v| {
                if text(v, "role") != "system" {
                    return true;
                }
                let t = text(v, "text");
                !t.contains("không phản hồi:") && !t.contains("hết hạn mức")
            })
            .rev()
            .take(if key == "muse" { 12 } else { 36 })
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .map(|v| {
                let role = text(v, "role");
                let who = if role == "user" {
                    "Người dùng"
                } else if role == "system" {
                    "Hệ thống"
                } else {
                    text(v, "provider")
                };
                format!("[{who}]: {}", text(v, "text"))
            })
            .collect::<Vec<_>>()
            .join("\n");
        if !history.trim().is_empty() {
            let hist_limit = if key == "muse" { 6000 } else { 18000 };
            parts.push(format!(
                "Diễn biến phòng chat gần đây:\n{}",
                util::short(&history, hist_limit)
            ));
        }
        let total_limit = if key == "muse" { 12000 } else { 36000 };
        Ok(format!(
            "{}\n\nTin nhắn của người dùng:\n{}",
            util::short(&util::redact(&parts.join("\n\n")), total_limit),
            util::short(&util::redact(latest_text), 20000)
        ))
    }
    fn room_run_queue(
        self: Arc<Self>,
        initial: Vec<(String, String, String)>,
        broadcast: bool,
        allow_handoff: bool,
    ) -> R<()> {
        let r = self.rt();
        let has_cli = initial.iter().any(|(k, _, _)| k != "muse")
            || (allow_handoff && r.room.members.iter().any(|k| k != "muse"));
        let workdir = if Self::mode(&r) == "worktree" && has_cli {
            text(&self.chat_worktree(true)?, "path").to_string()
        } else {
            r.path.clone()
        };
        let mut queue: VecDeque<(String, String, String)> = initial.into();
        if broadcast && queue.len() > 1 {
            let db_lock = Arc::new(Mutex::new(()));
            let jobs: Vec<(String, String, String)> = queue.drain(..).collect();
            self.event(
                "status",
                json!(format!(
                    "Phòng chat · {} AI đang trả lời song song…",
                    jobs.len()
                )),
            );
            thread::scope(|scope| {
                for (key, from_name, directive) in jobs {
                    let app = self.clone();
                    let workdir_ref = workdir.clone();
                    let r_path = r.path.clone();
                    let r_conv = r.conv.clone();
                    let lock = db_lock.clone();
                    scope.spawn(move || {
                        if app.cancel.load(Ordering::SeqCst) {
                            return;
                        }
                        let current = app.rt();
                        let provider = providers::name(&key).to_string();
                        if current.quotas[&key]["halt"] == true || Self::limited(&current, &key) {
                            let _g = lock.lock().unwrap();
                            let _ = app.store.append(
                                &r_path,
                                &r_conv,
                                "system",
                                &format!("{provider} đang hết hạn mức hoặc tạm nghỉ, bỏ qua lượt."),
                                "",
                            );
                            if let Ok(h) = app.store.history(&r_path, &r_conv) {
                                app.event("history", h);
                            }
                            return;
                        }
                        let raw_prompt = match app.room_prompt(
                            &current,
                            &workdir_ref,
                            &key,
                            true,
                            &from_name,
                            &directive,
                        ) {
                            Ok(p) => p,
                            Err(_) => return,
                        };
                        let prompt = if key == "muse" && !r_path.is_empty() && r_path != workdir_ref
                        {
                            util::clean(&r_path, &raw_prompt, 49000)
                        } else {
                            raw_prompt
                        };
                        let model = if key == "muse" {
                            muse::MODEL.into()
                        } else {
                            text(&current.cfg, &key).to_string()
                        };
                        let emit: Emit = Arc::new(|_, _| {});
                        let result = app.run_model_with_rotation(
                            &key,
                            &model,
                            &prompt,
                            if r_path.is_empty() {
                                None
                            } else {
                                Some(&workdir_ref)
                            },
                            Execution {
                                read_only: Self::mode(&current) == "readonly",
                                planning: false,
                                probe: false,
                                fast: true,
                                codex_api: None,
                                ..Execution::default()
                            },
                            emit,
                        );
                        let _g = lock.lock().unwrap();
                        if result.state == "ok" {
                            let _ = app.store.append(
                                &r_path,
                                &r_conv,
                                "assistant",
                                &result.message,
                                &provider,
                            );
                        } else if result.state != "cancelled" {
                            let detail = util::short(&util::redact(&result.message), 220);
                            let _ = app.store.append(
                                &r_path,
                                &r_conv,
                                "system",
                                &format!("{provider} không phản hồi: {detail}"),
                                "",
                            );
                        }
                        let _ = app.store.checkpoint(
                            &r_path,
                            &r_conv,
                            &provider,
                            &result.state,
                            &workdir_ref,
                        );
                        if let Ok(h) = app.store.history(&r_path, &r_conv) {
                            app.event("history", h);
                        }
                    });
                }
            });
            if self.cancel.load(Ordering::SeqCst) {
                self.store.append(
                    &r.path,
                    &r.conv,
                    "system",
                    "Đã dừng. Tiến độ đã lưu được giữ lại.",
                    "",
                )?;
            }
            return Ok(());
        }
        let multi_turn = queue.len() > 1;
        let mut any_ok = false;
        let mut auto_hops = 0usize;

        while let Some((key, from_name, directive)) = queue.pop_front() {
            if self.cancel.load(Ordering::SeqCst) {
                break;
            }
            let current = self.rt();
            let provider = providers::name(&key).to_string();
            if current.quotas[&key]["halt"] == true || Self::limited(&current, &key) {
                let msg = format!("{provider} đang hết hạn mức hoặc tạm nghỉ, bỏ qua lượt.");
                if multi_turn || any_ok || !queue.is_empty() {
                    self.store.append(&r.path, &r.conv, "system", &msg, "")?;
                    self.event("history", self.store.history(&r.path, &r.conv)?);
                    continue;
                }
                return Err(msg);
            }
            let raw_prompt =
                self.room_prompt(&current, &workdir, &key, broadcast, &from_name, &directive)?;
            let prompt = if key == "muse" && !r.path.is_empty() && r.path != workdir {
                util::clean(&r.path, &raw_prompt, 49000)
            } else {
                raw_prompt
            };

            let progress = Arc::new(Mutex::new((
                None::<i64>,
                String::new(),
                Instant::now() - Duration::from_secs(1),
            )));
            let app = self.clone();
            let path = r.path.clone();
            let conv = r.conv.clone();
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

            let mut model = if key == "muse" {
                muse::MODEL.into()
            } else {
                text(&current.cfg, &key).to_string()
            };
            if key == "gemini" && current.lead && !broadcast && !r.path.is_empty() {
                model = "gemini-4-neon-high".into();
            }
            self.event("stream", json!({"provider":provider,"text":""}));

            let result = self.run_model_with_rotation(
                &key,
                &model,
                &prompt,
                if r.path.is_empty() {
                    None
                } else {
                    Some(&workdir)
                },
                Execution {
                    read_only: Self::mode(&current) == "readonly",
                    planning: false,
                    probe: false,
                    fast: r.path.is_empty(),
                    codex_api: None,
                    ..Execution::default()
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
                    any_ok = true;
                    if allow_handoff && !self.cancel.load(Ordering::SeqCst) {
                        let latest_room = self.rt().room;
                        let handoffs = room::parse_handoff_targets(
                            &result.message,
                            &key,
                            &latest_room.members,
                        )
                        .into_iter()
                        .filter(|(target, _)| !queue.iter().any(|(q, _, _)| q == target))
                        .collect::<Vec<_>>();
                        if !handoffs.is_empty() {
                            if latest_room.auto_handoff {
                                for (target, note) in handoffs {
                                    if auto_hops >= room::MAX_AUTO_HOPS {
                                        self.store.append(
                                            &r.path,
                                            &r.conv,
                                            "system",
                                            "Đã đạt giới hạn 4 lượt tự điều hướng trong phiên này.",
                                            "",
                                        )?;
                                        self.event(
                                            "history",
                                            self.store.history(&r.path, &r.conv)?,
                                        );
                                        break;
                                    }
                                    auto_hops += 1;
                                    let target_name = providers::name(&target);
                                    let label_note = if note.is_empty() {
                                        format!("{provider} điều hướng sang {target_name}.")
                                    } else {
                                        format!("{provider} → {target_name}: {note}")
                                    };
                                    self.store.append(
                                        &r.path,
                                        &r.conv,
                                        "system",
                                        &label_note,
                                        "",
                                    )?;
                                    self.event("history", self.store.history(&r.path, &r.conv)?);
                                    queue.push_back((target, provider.clone(), note));
                                }
                            } else {
                                let payload = handoffs
                                    .into_iter()
                                    .map(|(target, note)| {
                                        json!({
                                            "key": target,
                                            "name": providers::name(&target),
                                            "from": provider,
                                            "note": note,
                                        })
                                    })
                                    .collect::<Vec<_>>();
                                self.event(
                                    "room_handoff",
                                    json!({
                                        "from": provider,
                                        "path": r.path,
                                        "conversation": r.conv,
                                        "targets": payload,
                                    }),
                                );
                            }
                        }
                    }
                }
                "cancelled" => break,
                _ => {
                    if multi_turn || any_ok || !queue.is_empty() {
                        let detail = util::short(&util::redact(&result.message), 220);
                        self.store.append(
                            &r.path,
                            &r.conv,
                            "system",
                            &format!("{provider} không phản hồi: {detail}"),
                            "",
                        )?;
                        self.event("history", self.store.history(&r.path, &r.conv)?);
                    } else {
                        return Err(format!(
                            "{provider} gặp lỗi. Đã giữ tiến độ.\n{}",
                            result.message
                        ));
                    }
                }
            }
        }

        if self.cancel.load(Ordering::SeqCst) {
            self.store.append(
                &r.path,
                &r.conv,
                "system",
                "Đã dừng. Tiến độ đã lưu được giữ lại.",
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
            let result = self.run_model_with_rotation(
                key,
                &model,
                &prompt,
                Some(workdir),
                Execution {
                    read_only: neon,
                    planning,
                    probe: false,
                    codex_api: None,
                    ..Execution::default()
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

fn codex_api_quota() -> Value {
    json!({"percent":null,"detail":"Dùng API key. Kiểm tra hạn mức và hóa đơn tại nhà cung cấp đã chọn."})
}

fn spawn_interactive_login(
    exe: &Path,
    args: &[&str],
    env_key: Option<(&str, &Path)>,
    cwd: &Path,
) -> R<()> {
    let mut c = std::process::Command::new("cmd.exe");
    c.env_clear().envs(util::environment(false));
    if let Some((k, v)) = env_key {
        c.env(k, v);
    }
    let mut cmd_line = format!("\"{}\"", exe.display());
    for a in args {
        cmd_line.push(' ');
        cmd_line.push_str(a);
    }
    let full = format!("{cmd_line} & echo. & echo Dang nhap xong co the dong cua so nay. & pause");
    c.args(["/C", &full]).current_dir(cwd);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x00000010);
    }
    c.spawn().map_err(err)?;
    Ok(())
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
    fn codex_api_profile_binds_credentials_to_the_selected_endpoint() {
        let (_t, a) = app();
        let mode = "api_key";
        let original = concat!("fixture-", "relay-openai-key-0123");
        let rotated = concat!("fixture-", "relay-gateway-key-4567");
        let endpoint = "https://example.com/v1";
        a.dispatch("codex_auth_config", &json!({"mode":mode,"key":original}))
            .unwrap();
        assert!(a
            .dispatch(
                "codex_auth_config",
                &json!({"mode":mode,"baseUrl":endpoint,"model":"test-model"})
            )
            .is_err());
        assert!(a.dispatch("codex_auth_config", &json!({"mode":mode,"baseUrl":"http://example.com/v1","key":rotated,"model":"test-model"})).is_err());
        let saved = a.dispatch("codex_auth_config", &json!({"mode":mode,"baseUrl":format!("{endpoint}/"),"key":rotated,"model":"test-model"})).unwrap();
        assert_eq!(
            saved,
            json!({"mode":mode,"hasKey":true,"baseUrl":endpoint,"model":"test-model"})
        );
        let reopened = App::new(a.store.base.clone(), true, false, String::new()).unwrap();
        assert_eq!(
            reopened.dispatch("codex_auth_status", &json!({})).unwrap(),
            saved
        );
        assert!(reopened
            .dispatch(
                "codex_auth_config",
                &json!({"mode":mode,"baseUrl":"https://api.openai.com/v1","key":rotated})
            )
            .is_err());
    }
    #[test]
    fn codex_api_key_persists_without_returning_or_storing_plaintext() {
        let (_t, a) = app();
        let key = "sk-fixture-relay-credential-98765";
        assert_eq!(
            a.dispatch("codex_auth_status", &json!({})).unwrap(),
            json!({"mode":"chatgpt","hasKey":false,"baseUrl":codex_auth::BASE_URL,"model":""})
        );
        assert!(a
            .dispatch("codex_auth_config", &json!({"mode":"api_key"}))
            .is_err());
        let saved = a
            .dispatch("codex_auth_config", &json!({"mode":"api_key","key":key}))
            .unwrap();
        assert_eq!(
            saved,
            json!({"mode":"api_key","hasKey":true,"baseUrl":codex_auth::BASE_URL,"model":""})
        );
        let encrypted = fs::read(a.store.base.join("codex-api-key.bin")).unwrap();
        assert!(!encrypted
            .windows(key.len())
            .any(|part| part == key.as_bytes()));
        let reopened = App::new(a.store.base.clone(), true, false, String::new()).unwrap();
        assert_eq!(
            reopened.dispatch("codex_auth_status", &json!({})).unwrap(),
            saved
        );
        assert_eq!(
            reopened
                .dispatch("provider_diagnostics", &json!({}))
                .unwrap()["providers"][0]["state"],
            "models_available"
        );
        assert_eq!(
            reopened
                .dispatch(
                    "codex_auth_config",
                    &json!({"mode":"chatgpt","removeKey":true})
                )
                .unwrap(),
            json!({"mode":"chatgpt","hasKey":false,"baseUrl":codex_auth::BASE_URL,"model":""})
        );
        assert!(!a.store.base.join("codex-api-key.bin").exists());
    }
    #[test]
    fn clears_codex_key_mistakenly_saved_in_settings() {
        let (_t, a) = app();
        let base = &a.store.base;
        let mut cfg = providers::defaults();
        cfg["codex"] = json!(concat!("sk-", "dummyfixture000000000000000"));
        cfg["first"] = json!("claude");
        fs::write(base.join("settings.json"), cfg.to_string()).unwrap();
        let _reopened = App::new(base.clone(), true, false, String::new()).unwrap();
        let saved: Value =
            serde_json::from_str(&fs::read_to_string(base.join("settings.json")).unwrap()).unwrap();
        assert_eq!(saved["codex"], "");
        assert_eq!(saved["first"], "claude");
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
    fn multi_account_add_select_and_quota_rotation_work() {
        let (_t, a) = app();
        let added = a
            .dispatch(
                "account_add",
                &json!({"provider":"codex","label":"GPT #2","kind":"oauth","activate":false}),
            )
            .unwrap();
        let second_id = added["account"]["id"].as_str().unwrap().to_string();
        assert_eq!(a.state().unwrap()["accounts"]["active"]["codex"], "default");
        a.dispatch("configure", &json!({"first":"codex","fallback":false}))
            .unwrap();
        a.dispatch("send", &json!({"text":"FIXTURE_QUOTA_FIRST"}))
            .unwrap();
        wait(&a);
        let state = a.state().unwrap();
        assert_eq!(state["accounts"]["active"]["codex"], second_id);
        assert!(state["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["role"] == "assistant" && m["text"] == "fixture direct response 🦀"));
        assert!(state["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["role"] == "system" && text(m, "text").contains("GPT #2")));
    }
    #[test]
    fn room_broadcast_runs_all_enabled_members_sequentially() {
        let (_t, a) = app();
        a.dispatch(
            "room_config",
            &json!({"members":["gemini","claude","muse"],"autoHandoff":true}),
        )
        .unwrap();
        a.dispatch("configure", &json!({"first":"room"})).unwrap();
        a.dispatch("send", &json!({"text":"chào cả phòng","approved":true}))
            .unwrap();
        wait(&a);
        let rows = a.state().unwrap()["messages"].clone();
        let mut providers_replied: Vec<_> = rows
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["role"] == "assistant")
            .map(|m| m["provider"].as_str().unwrap().to_string())
            .collect();
        providers_replied.sort();
        assert_eq!(providers_replied, vec!["Claude", "Gemini", "Muse Web"]);
    }
    #[test]
    fn direct_mention_overrides_model_and_supports_auto_and_manual_handoff() {
        let (_t, a) = app();
        a.dispatch(
            "room_config",
            &json!({"members":["gemini","claude","muse"],"autoHandoff":true}),
        )
        .unwrap();
        a.dispatch("configure", &json!({"first":"gemini","fallback":false}))
            .unwrap();
        a.dispatch("send", &json!({"text":"@muse chào bạn","approved":true}))
            .unwrap();
        wait(&a);
        let state = a.state().unwrap();
        assert_eq!(state["settings"]["first"], "gemini");
        assert_eq!(state["messages"][1]["provider"], "Muse Web");

        a.dispatch("new_conversation", &json!({})).unwrap();
        a.dispatch(
            "send",
            &json!({"text":"@gemini FIXTURE_HANDOFF_CLAUDE","approved":true}),
        )
        .unwrap();
        wait(&a);
        let auto_replies: Vec<_> = a.state().unwrap()["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["role"] == "assistant")
            .map(|m| m["provider"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(auto_replies, vec!["Gemini", "Claude"]);

        a.dispatch("room_config", &json!({"autoHandoff":false}))
            .unwrap();
        a.dispatch("new_conversation", &json!({})).unwrap();
        a.dispatch("send", &json!({"text":"@gemini FIXTURE_HANDOFF_CLAUDE"}))
            .unwrap();
        let mut saw_handoff = None;
        let start = Instant::now();
        while a.busy.load(Ordering::SeqCst) || saw_handoff.is_none() {
            for ev in a.poll() {
                if ev["kind"] == "room_handoff" {
                    saw_handoff = Some(ev["data"].clone());
                }
            }
            if !a.busy.load(Ordering::SeqCst) {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(10));
            thread::sleep(Duration::from_millis(10));
        }
        let handoff = saw_handoff.expect("manual handoff event");
        assert_eq!(handoff["targets"][0]["key"], "claude");
        a.dispatch("room_continue", &json!({"targets": handoff["targets"]}))
            .unwrap();
        wait(&a);
        let manual_replies: Vec<_> = a.state().unwrap()["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["role"] == "assistant")
            .map(|m| m["provider"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(manual_replies, vec!["Gemini", "Claude"]);
    }
    #[test]
    fn muse_web_direct_and_project_chat_work_text_only_and_record_telemetry() {
        let (_t, a) = app();
        let cfg = a
            .dispatch("configure", &json!({"first":"muse","fallback":false}))
            .unwrap();
        assert_eq!(cfg["first"], "muse");
        assert_eq!(providers::order(&cfg), vec!["muse"]);
        let mut with_fallback = cfg.clone();
        with_fallback["fallback"] = json!(true);
        assert_eq!(
            providers::order(&with_fallback),
            vec!["muse", "codex", "gemini", "claude"]
        );
        a.dispatch("send", &json!({"text":"chào muse"})).unwrap();
        wait(&a);
        let state = a.state().unwrap();
        assert_eq!(state["messages"][1]["provider"], "Muse Web");
        assert_eq!(state["messages"][1]["text"], "fixture muse web response 🦀");
        let stats = a.dispatch("telemetry", &json!({})).unwrap();
        assert_eq!(stats["muse_mcp"]["calls"], 1);
        assert_eq!(stats["muse_mcp"]["ok"], 1);

        let path = project(&a);
        a.dispatch("send", &json!({"text":"phân tích giúp dự án"}))
            .unwrap();
        wait(&a);
        let state = a.state().unwrap();
        assert_eq!(state["messages"][1]["provider"], "Muse Web");
        assert!(!Path::new(&path).join("fixture-result.txt").exists());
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
