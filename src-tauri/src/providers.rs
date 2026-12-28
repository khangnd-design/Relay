use crate::util::{self, err, text, R};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread,
    time::{Duration, Instant},
};
pub type Emit = Arc<dyn Fn(&str, Value) + Send + Sync>;
#[derive(Clone, Copy)]
pub struct Execution {
    pub read_only: bool,
    pub planning: bool,
}
#[derive(Debug, Clone)]
pub struct ModelResult {
    pub state: String,
    pub message: String,
}
impl ModelResult {
    pub fn new(state: &str, message: impl Into<String>) -> Self {
        Self {
            state: state.into(),
            message: message.into(),
        }
    }
}
pub fn defaults() -> Value {
    json!({"first":"auto","fallback":true,"codex":"","gemini":"gemini-4-neon-medium","claude":"claude-sonnet-5-5-medium"})
}
pub fn validate(cfg: &Value) -> R<()> {
    if cfg.as_object().is_none_or(|o| o.len() != 5)
        || !["auto", "gemini", "codex", "claude"].contains(&text(cfg, "first"))
        || !cfg["fallback"].is_boolean()
    {
        return Err("Cấu hình chuyển model không hợp lệ.".into());
    }
    let re = regex::Regex::new(r"^[a-zA-Z0-9][a-zA-Z0-9._:-]{0,110}$").unwrap();
    for key in ["gemini", "codex", "claude"] {
        let m = cfg[key].as_str().ok_or("Tên model không hợp lệ.")?;
        if key == "codex" && m.is_empty() {
            continue;
        }
        if !re.is_match(m) || (key != "codex" && !m.starts_with(&format!("{key}-"))) {
            return Err(format!("Tên model không hợp lệ cho {key}."));
        }
    }
    Ok(())
}
pub fn name(key: &str) -> &str {
    match key {
        "codex" => "Codex",
        "gemini" => "Gemini",
        "claude" => "Claude",
        "spark" => "Muse Spark",
        _ => "Relay",
    }
}
pub fn order(cfg: &Value) -> Vec<String> {
    let first = if cfg["first"] == "auto" {
        "gemini"
    } else {
        text(cfg, "first")
    };
    let mut out = vec![first.into()];
    if cfg["fallback"] == true {
        out.extend(
            ["codex", "gemini", "claude"]
                .into_iter()
                .filter(|k| *k != first)
                .map(str::to_string),
        );
    }
    out
}
fn path_exe(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|p| p.join(name))
        .find(|p| {
            p.is_absolute() && p.is_file() && p.parent() != std::env::current_dir().ok().as_deref()
        })
}
pub fn find_cli(key: &str) -> R<PathBuf> {
    if key != "codex" {
        let p = PathBuf::from(std::env::var("USERPROFILE").unwrap_or_default())
            .join(".gemini/bin/agy.exe");
        if p.is_file() {
            return Ok(p);
        }
        return path_exe("agy.exe")
            .ok_or_else(|| "Không tìm thấy Antigravity CLI (agy.exe).".into());
    }
    if let Some(p) = path_exe("codex.exe") {
        return Ok(p);
    }
    let mut c = util::command("powershell.exe");
    c.args(["-NoProfile","-NonInteractive","-Command","[Console]::OutputEncoding=[Text.Encoding]::UTF8; (Get-AppxPackage OpenAI.Codex | Select-Object -First 1).InstallLocation"]);
    if let Ok(out) = util::capture(c, None, Duration::from_secs(12)) {
        let root = String::from_utf8_lossy(&out.stdout);
        let p = PathBuf::from(root.trim()).join("app/resources/codex.exe");
        if p.is_absolute() && p.is_file() {
            return Ok(p);
        }
    }
    Err("Không tìm thấy Codex CLI.".into())
}
pub fn no_transfer(message: &str) -> bool {
    let m = message.to_lowercase().replace(['_', '-'], " ");
    regex::Regex::new(r"\b(401|402|403|404|unauthori[sz]ed|forbidden|api.key|permissions?|denied|auth\w*|oauth|unauthenticated|credentials?|invalid.token|token.expired|context.length|context.window|deactivated|suspend\w*|banned|policy|abuse|restricted|restriction|disabled|revoked|safety|unusual.activity|suspicious|account.closed|cancel\w*|blocked|locked|violation|billing|spend\w*.limit|spend.control|payment|credits?|sign.in|log.in|login|tool|mcp|command.execution|sandbox|agent.message|assistant|function.call|file.change)\b").unwrap().is_match(&m)
}
pub fn is_quota_error(message: &str) -> bool {
    if no_transfer(message) {
        return false;
    }
    regex::Regex::new(r"(?i)usage[_ -]limit[_ -](?:reached|exceeded)|(?:quota|allowance)(?: for [^\n]{1,60})?(?: has been| is| was)?[_ -](?:exceeded|exhausted|depleted|reached)|exhausted (?:your |the |model )?quota|insufficient_quota|no (?:remaining )?quota|(?:weekly|daily|monthly|five.hour|5.hour|model|plan) (?:usage |rate )?limit (?:reached|exceeded)|model[_ -]quota[_ -]limit|(?:429|rate.limit|resource_exhausted).{0,160}(?:quota reset|reset[s ]+at|weekly limit|usage limit)").unwrap().is_match(message)
}
fn provider_error(value: &Value) -> (String, bool) {
    let mut node = value;
    let mut parts = vec![];
    while node.is_object() {
        for key in [
            "code",
            "status",
            "status_code",
            "statusCode",
            "http_status",
            "httpStatus",
            "http_status_code",
            "httpStatusCode",
            "http_code",
            "httpCode",
            "error_code",
            "error_type",
            "type",
            "reason",
            "finished_reason",
            "message",
            "source",
            "origin",
        ] {
            let v = &node[key];
            if v.is_string() || v.is_number() {
                parts.push(if let Some(s) = v.as_str() {
                    s.into()
                } else {
                    v.to_string()
                });
            }
        }
        node = &node["error"];
    }
    if node.is_string() {
        parts.push(node.as_str().unwrap().into());
    }
    let reason = parts.join(" ");
    let http=regex::Regex::new(r"(?i)\b(?:http(?:/\d(?:\.\d)?)?(?:[ _-]+(?:error|status(?:[ _-]?code)?))?|status(?:[ _-]?code)?)[\s:=]+429\b|^\s*429\b").unwrap().is_match(&reason)||parts.iter().any(|p|p=="429");
    let bare = parts
        .iter()
        .any(|p| regex::Regex::new(r"(?i)^\s*429(?:\s*$|\s*[: -]?\s*(?:too many requests|resource_exhausted|rate limit)\b)").unwrap().is_match(p));
    let quota = (http || bare || is_quota_error(&reason)) && !no_transfer(&reason);
    (util::short(&util::redact(&reason), 1000), quota)
}
#[derive(Debug, Clone)]
struct Tool {
    kind: String,
    conversation: String,
    ids: BTreeMap<String, String>,
    read_params: String,
}
impl Tool {
    fn matches(&self, o: &Self) -> bool {
        if !self.conversation.is_empty()
            && !o.conversation.is_empty()
            && self.conversation != o.conversation
        {
            return false;
        }
        if !self.kind.is_empty() && !o.kind.is_empty() && self.kind != o.kind {
            return false;
        }
        if !self.read_params.is_empty()
            && !o.read_params.is_empty()
            && self.read_params != o.read_params
        {
            return false;
        }
        if !self.ids.is_empty() && !o.ids.is_empty() {
            let common = self
                .ids
                .iter()
                .filter_map(|(k, v)| o.ids.get(k).map(|w| v == w))
                .collect::<Vec<_>>();
            return !common.is_empty() && common.iter().all(|v| *v);
        }
        if !self.read_params.is_empty() && !o.read_params.is_empty() {
            return true;
        }
        self.ids.is_empty()
            && o.ids.is_empty()
            && self.kind == o.kind
            && self.conversation == o.conversation
    }
}
pub struct Decoder {
    key: String,
    pub buffer: String,
    final_text: String,
    completed: bool,
    failure: Option<(String, bool)>,
    last_error: Option<(String, bool)>,
    pending: Vec<Tool>,
    planning: bool,
}
impl Decoder {
    pub fn new(key: &str, planning: bool) -> Self {
        Self {
            key: key.into(),
            buffer: String::new(),
            final_text: String::new(),
            completed: false,
            failure: None,
            last_error: None,
            pending: vec![],
            planning,
        }
    }
    fn tool(&mut self, step: Tool, done: bool) {
        let matches = self
            .pending
            .iter()
            .enumerate()
            .filter(|(_, s)| s.matches(&step))
            .map(|(i, _)| i)
            .collect::<Vec<_>>();
        if matches.len() == 1 {
            let i = matches[0];
            if done {
                self.pending.remove(i);
                return;
            }
            if !step.ids.is_empty() || !step.read_params.is_empty() {
                let mut old = self.pending.remove(i);
                old.ids.extend(step.ids);
                self.pending.push(old);
                return;
            }
        }
        if done
            && step.ids.is_empty()
            && !step.kind.is_empty()
            && matches.iter().all(|i| self.pending[*i].ids.is_empty())
        {
            if let Some(i) = matches.first() {
                self.pending.remove(*i);
            }
        }
        if !done {
            self.pending.push(step);
        }
    }
    pub fn feed(&mut self, obj: &Value) -> Vec<(&'static str, Value)> {
        let mut out = vec![];
        if !obj.is_object() {
            return out;
        }
        if self.key == "codex" {
            match text(obj, "type") {
                "turn.completed" => self.completed = true,
                "turn.failed" => self.failure = Some(provider_error(obj)),
                "error" => self.last_error = Some(provider_error(obj)),
                typ @ ("item.started" | "item.completed") => {
                    let item = &obj["item"];
                    if !item.is_object() {
                        return out;
                    }
                    let kind = text(item, "type");
                    let done = typ == "item.completed";
                    if is_tool(kind) {
                        let mut ids = BTreeMap::new();
                        for k in ["id", "call_id"] {
                            if item[k].is_string() || item[k].is_number() {
                                ids.insert(
                                    k.into(),
                                    item[k]
                                        .as_str()
                                        .map(str::to_string)
                                        .unwrap_or_else(|| item[k].to_string()),
                                );
                            }
                        }
                        self.tool(
                            Tool {
                                kind: kind.into(),
                                ids,
                                conversation: String::new(),
                                read_params: String::new(),
                            },
                            done,
                        );
                        out.push((
                            if done { "action" } else { "activity" },
                            json!(if done {
                                format!("Đã chạy · {kind}")
                            } else {
                                kind.into()
                            }),
                        ));
                    }
                    if kind == "agent_message" && done {
                        if let Some(msg) = item["text"].as_str() {
                            if !self.buffer.is_empty() {
                                self.buffer.push_str("\n\n");
                            }
                            self.buffer.push_str(msg);
                            if item["phase"] != "commentary" {
                                self.final_text = msg.into();
                            }
                            out.push(("text", json!(self.buffer)));
                        } else {
                            self.failure = Some(("CLI trả văn bản không hợp lệ.".into(), false));
                        }
                    }
                }
                _ => {}
            }
        } else {
            match text(obj, "event") {
                "step_update" => {
                    let s = &obj["step_update"];
                    if !s.is_object() {
                        return out;
                    }
                    if s["step_type"] == "agent_response" {
                        if let Some(delta) = s["text_delta"].as_str() {
                            self.buffer.push_str(delta);
                            out.push(("text", json!(self.buffer)));
                        }
                    } else if s["step_type"] == "tool" {
                        let info = &s["tool_info"];
                        let kind = s["tool_name"]
                            .as_str()
                            .or_else(|| info["name"].as_str())
                            .unwrap_or("")
                            .to_string();
                        let mut ids = BTreeMap::new();
                        for source in [info, s] {
                            for k in ["step_index", "step_id", "tool_call_id", "id"] {
                                if source[k].is_string() || source[k].is_number() {
                                    ids.insert(
                                        k.into(),
                                        source[k]
                                            .as_str()
                                            .map(str::to_string)
                                            .unwrap_or_else(|| source[k].to_string()),
                                    );
                                }
                            }
                        }
                        let done = ["DONE", "FAILED", "CANCELLED", "CANCELED"]
                            .contains(&text(s, "state").to_uppercase().as_str());
                        let params = &info["parameters"];
                        let read_params = if kind == "read_file" && params.is_object() {
                            params.to_string()
                        } else {
                            String::new()
                        };
                        self.tool(
                            Tool {
                                kind: kind.clone(),
                                conversation: text(s, "conversation_id").into(),
                                ids,
                                read_params,
                            },
                            done,
                        );
                        out.push((
                            if done { "action" } else { "activity" },
                            json!(if done {
                                format!("Đã chạy · {kind}")
                            } else {
                                kind
                            }),
                        ));
                    }
                }
                "result" => {
                    let r = &obj["result"];
                    if !r.is_object() {
                        self.failure = Some(("CLI trả event result không hợp lệ.".into(), false));
                    } else if r["status"] == "SUCCESS" {
                        let response = if self.planning && !r["structured_output"].is_null() {
                            r["structured_output"].clone()
                        } else {
                            r["response"].clone()
                        };
                        if response.is_string() {
                            self.final_text = response.as_str().unwrap().into();
                            self.completed = true;
                        } else if self.planning && response.is_object() {
                            self.final_text = response.to_string();
                            self.completed = true;
                        } else {
                            self.failure =
                                Some(("CLI trả event result không hợp lệ.".into(), false));
                        }
                    } else {
                        self.failure = Some(provider_error(r));
                    }
                }
                _ => {}
            }
        }
        out
    }
    pub fn finish(&self, code: i32, diag: &str) -> ModelResult {
        let success = code == 0 && self.completed && self.failure.is_none();
        let failure = self.failure.clone().or_else(|| {
            if code != 0 {
                self.last_error.clone()
            } else {
                None
            }
        });
        let (reason, quota) = failure.unwrap_or_default();
        if !self.pending.is_empty() && (success || quota) {
            return ModelResult::new(
                "error",
                format!(
                    "Có {} lệnh gọi công cụ chưa hoàn tất. Đã dừng và giữ tiến độ.",
                    self.pending.len()
                ),
            );
        }
        if success {
            let msg = if self.final_text.trim().is_empty() {
                &self.buffer
            } else {
                &self.final_text
            };
            if !msg.trim().is_empty() {
                return ModelResult::new("ok", msg.trim());
            }
        }
        ModelResult::new(
            if quota { "quota" } else { "error" },
            if reason.trim().is_empty() {
                util::short(
                    &util::redact(if diag.trim().is_empty() {
                        "CLI kết thúc mà chưa trả lời."
                    } else {
                        diag
                    }),
                    1000,
                )
            } else {
                reason
            },
        )
    }
}
fn is_tool(kind: &str) -> bool {
    [
        "command_execution",
        "file_change",
        "web_search",
        "image_generation",
        "function_call",
        "tool",
        "tool_call",
    ]
    .contains(&kind)
        || kind.ends_with("_tool_call")
}
fn direct_tool(key: &str, obj: &Value) -> bool {
    if key == "codex" {
        is_tool(text(&obj["item"], "type"))
    } else {
        obj["event"] == "step_update" && obj["step_update"]["step_type"] == "tool"
    }
}
pub fn model_command(
    key: &str,
    model: &str,
    prompt: &str,
    direct: bool,
    read_only: bool,
    planning: bool,
) -> R<(Command, Vec<u8>)> {
    let exe = find_cli(key)?;
    let mut c = util::command(exe);
    c.env_clear().envs(util::environment(direct));
    if key == "codex" {
        c.args([
            "exec",
            "--ignore-user-config",
            "-c",
            "model_provider=\"openai\"",
            "-c",
            "forced_login_method=\"chatgpt\"",
            "-c",
            "windows.sandbox=\"elevated\"",
            "-c",
            "approval_policy=\"never\"",
            "--sandbox",
            if direct || read_only {
                "read-only"
            } else {
                "workspace-write"
            },
            "--skip-git-repo-check",
            "--ephemeral",
            "--json",
        ]);
        if direct {
            c.args([
                "--ignore-rules",
                "--web-search",
                "disabled",
                "--no-subagents",
                "--no-read-memories",
                "-c",
                "mcp_servers={}",
                "-c",
                "suppress_unstable_features_warning=true",
                "--enable",
                "skip_host_skill_discovery",
            ]);
            for feature in [
                "shell_tool",
                "shell_snapshot",
                "unified_exec",
                "unified_exec_tty",
                "incremental_exec_tools",
                "apps",
                "plugins",
                "remote_plugin",
                "hooks",
                "skill_mcp_dependency_install",
                "computer_use",
                "in_app_browser",
                "code_mode",
                "code_mode_host",
                "image_generation",
                "view_image",
                "multi_agent",
                "multi_agent_v2",
                "memories",
            ] {
                c.args(["--disable", feature]);
            }
        }
        if !model.is_empty() {
            c.args(["--model", model]);
        }
        c.arg("-");
        Ok((c, prompt.as_bytes().to_vec()))
    } else {
        if direct || read_only {
            let mut deny = vec!["write_file(*)", "command(*)", "mcp(*)", "execute_url(*)"];
            if direct {
                deny.extend(["read_file(*)", "read_url(*)"]);
            }
            c.args([
                "--mode",
                "plan",
                "--disable-slash-commands",
                "--settings",
                &json!({"permissions":{"deny":deny}}).to_string(),
            ]);
            if direct {
                c.arg("--no-server");
            }
            if planning {
                let schema = json!({"type":"object","required":["tasks"],"additionalProperties":false,"properties":{"tasks":{"type":"array","minItems":1,"maxItems":12,"items":{"type":"object","required":["title","instructions","acceptance"],"additionalProperties":false,"properties":{"title":{"type":"string"},"instructions":{"type":"string"},"acceptance":{"type":"string"}}}}}});
                c.args(["--json-schema", &schema.to_string()]);
            }
        } else {
            c.args(["--mode", "accept-edits"]);
        }
        c.args([
            "--sandbox",
            "--model",
            model,
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--print-timeout",
            "2h",
            "--print=",
        ]);
        Ok((
            c,
            format!(
                "{}\n",
                json!({"event":"user","message":{"role":"user","content":prompt}})
            )
            .into_bytes(),
        ))
    }
}
pub fn run_model(
    key: &str,
    model: &str,
    prompt: &str,
    folder: Option<&str>,
    execution: Execution,
    cancel: Arc<AtomicBool>,
    emit: Emit,
) -> ModelResult {
    let Execution {
        read_only,
        planning,
    } = execution;
    if cancel.load(Ordering::SeqCst) {
        return ModelResult::new("cancelled", "");
    }
    let isolated = if folder.is_none() {
        match tempfile::tempdir() {
            Ok(t) => Some(t),
            Err(e) => return ModelResult::new("error", err(e)),
        }
    } else {
        None
    };
    let cwd = folder
        .map(Path::new)
        .or_else(|| isolated.as_ref().map(|t| t.path()))
        .unwrap();
    let (mut cmd, input) =
        match model_command(key, model, prompt, folder.is_none(), read_only, planning) {
            Ok(v) => v,
            Err(e) => return ModelResult::new("error", e),
        };
    cmd.current_dir(cwd);
    run_cli(cmd, input, key, planning, folder.is_none(), cancel, emit)
}
fn run_cli(
    mut cmd: Command,
    input: Vec<u8>,
    key: &str,
    planning: bool,
    direct: bool,
    cancel: Arc<AtomicBool>,
    emit: Emit,
) -> ModelResult {
    let mut child = match cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(p) => p,
        Err(e) => return ModelResult::new("error", util::redact(&err(e))),
    };
    let (tx, rx) = mpsc::sync_channel(256);
    let _job = match util::ProcessJob::attach(&mut child) {
        Ok(job) => job,
        Err(error) => return ModelResult::new("error", error),
    };
    for (src, pipe) in [
        (
            1,
            Box::new(child.stdout.take().unwrap()) as Box<dyn std::io::Read + Send>,
        ),
        (
            2,
            Box::new(child.stderr.take().unwrap()) as Box<dyn std::io::Read + Send>,
        ),
    ] {
        let tx = tx.clone();
        thread::spawn(move || {
            let mut reader = BufReader::new(pipe);
            loop {
                let mut line = Vec::new();
                match reader.by_ref().take(2_000_001).read_until(b'\n', &mut line) {
                    Ok(0) => break,
                    Ok(_) => {
                        let over = line.len() > 2_000_000;
                        if tx.send((src, Some(line))).is_err() || over {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            let _ = tx.send((src, None));
        });
    }
    drop(tx);
    let mut stdin = child.stdin.take().unwrap();
    thread::spawn(move || {
        let _ = stdin.write_all(&input);
    });
    let mut dec = Decoder::new(key, planning);
    let mut eof = 0;
    let mut diag = std::collections::VecDeque::new();
    let start = Instant::now();
    let result = loop {
        if cancel.load(Ordering::SeqCst) {
            break ModelResult::new("cancelled", "");
        }
        if start.elapsed() > Duration::from_secs(7200) {
            break ModelResult::new(
                "error",
                "Đã dừng sau 2 giờ. Kiểm tra tiến độ trước khi thử lại.",
            );
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok((_, None)) => eof += 1,
            Ok((src, Some(line))) => {
                if line.len() > 2_000_000 {
                    break ModelResult::new("error", "Event CLI quá lớn.");
                }
                let line = String::from_utf8_lossy(&line);
                if src == 1 {
                    if let Ok(obj) = serde_json::from_str::<Value>(&line) {
                        if direct && direct_tool(key, &obj) {
                            break ModelResult::new(
                                "error",
                                "CLI báo sử dụng công cụ trong chế độ trò chuyện. Đã dừng.",
                            );
                        }
                        for (kind, value) in dec.feed(&obj) {
                            emit(kind, value);
                        }
                        if dec.buffer.len() > 2_000_000 {
                            break ModelResult::new("error", "Phản hồi CLI quá lớn.");
                        }
                    }
                } else if !line.trim().is_empty() && !line.contains(" WARN ") {
                    diag.push_back(util::short(&util::redact(line.trim()), 360));
                    if diag.len() > 4 {
                        diag.pop_front();
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => eof = 2,
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        match child.try_wait() {
            Ok(Some(status)) if eof >= 2 => {
                break dec.finish(
                    status.code().unwrap_or(-1),
                    &diag.into_iter().collect::<Vec<_>>().join("\n"),
                )
            }
            Err(e) => break ModelResult::new("error", err(e)),
            _ => {}
        }
    };
    util::kill_tree(&mut child);
    result
}
fn parse_time(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| {
        v.as_str()
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
            .map(|d| d.timestamp() as f64)
    })
}
pub fn agy_limits(raw: &Value) -> Value {
    let mut out = json!({});
    if let Some(groups) = raw
        .pointer("/command/data/groups")
        .and_then(Value::as_array)
    {
        for g in groups {
            let name = text(g, "name");
            let lower = name.to_lowercase();
            let key = if lower.contains("gemini") {
                "gemini"
            } else if lower.contains("claude") {
                "claude"
            } else {
                continue;
            };
            let mut p: Option<f64> = None;
            let mut reset: Option<f64> = None;
            let mut detail = vec![format!("Antigravity · {name}")];
            if let Some(buckets) = g["buckets"].as_array() {
                for b in buckets {
                    if let Some(f) = b["remaining_fraction"].as_f64() {
                        let pct = (f * 100.).clamp(0., 100.);
                        p = Some(p.unwrap_or(100.).min(pct));
                        detail.push(format!("{} · {:.0}%", text(b, "window"), pct));
                        if pct == 0. {
                            reset = parse_time(&b["reset_time"]).or(reset);
                        }
                    }
                }
            }
            out[key] = json!({"percent":p,"reset":reset,"detail":detail.join("\n"),"stamp":chrono::Utc::now().timestamp()});
        }
    }
    out
}
pub fn codex_limits(raw: &Value) -> Value {
    let l = if raw["rateLimits"].is_object() {
        &raw["rateLimits"]
    } else {
        &raw["rateLimitsByLimitId"]["codex"]
    };
    let mut p: Option<f64> = None;
    let mut resets: Option<f64> = None;
    for k in ["primary", "secondary"] {
        if let Some(used) = l[k]["usedPercent"].as_f64() {
            let left = (100. - used).clamp(0., 100.);
            p = Some(p.unwrap_or(100.).min(left));
            if left == 0. {
                if let Some(r) = parse_time(&l[k]["resetsAt"]) {
                    resets = Some(resets.unwrap_or(0.).max(r));
                }
            }
        }
    }
    json!({"percent":p,"reset":resets,"stamp":chrono::Utc::now().timestamp(),"detail":format!("ChatGPT CLI · {}",text(l,"planType")),"halt":l["spendControlReached"]==true||(raw["ordinaryUsageAllowed"]==false&&p!=Some(0.))})
}
pub fn read_quotas(base: &Path) -> (Value, Value) {
    let mut quotas = json!({});
    let mut models = json!({});
    for k in ["codex", "gemini", "claude"] {
        quotas[k] = json!({"percent":null,"detail":format!("Kiểm tra đăng nhập {} CLI và kết nối mạng.",name(k))});
    }
    if let Ok(exe) = find_cli("gemini") {
        let mut c = util::command(&exe);
        c.current_dir(base).args(["usage", "--json"]);
        if let Ok(out) = util::capture(c, None, Duration::from_secs(24)) {
            if let Ok(v) = serde_json::from_slice::<Value>(&out.stdout) {
                if let Some(q) = agy_limits(&v).as_object() {
                    for (k, v) in q {
                        quotas[k] = v.clone();
                    }
                }
            }
        }
        let mut c = util::command(exe);
        c.current_dir(base).arg("models");
        if let Ok(out) = util::capture(c, None, Duration::from_secs(24)) {
            let s = String::from_utf8_lossy(&out.stdout);
            for key in ["gemini", "claude"] {
                models[key] = json!(s
                    .lines()
                    .filter_map(|s| s.split_whitespace().next())
                    .filter(|s| s.starts_with(&format!("{key}-")))
                    .collect::<Vec<_>>());
            }
        }
    }
    if let Ok(v) = codex_quota(base) {
        quotas["codex"] = v;
    }
    (quotas, models)
}
fn codex_quota(base: &Path) -> R<Value> {
    codex_account_limits(&find_cli("codex")?, base, Duration::from_secs(12))
        .map(|data| codex_limits(&data))
}

pub fn codex_account_limits(exe: &Path, base: &Path, timeout: Duration) -> R<Value> {
    let mut c = util::command(exe);
    c.current_dir(base).args([
        "app-server",
        "-c",
        "model_provider=\"openai\"",
        "--forced-login-method",
        "chatgpt",
    ]);
    let mut child = c
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(err)?;
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let _job = util::ProcessJob::attach(&mut child)?;
    let (tx, rx) = mpsc::sync_channel(64);
    thread::spawn(move || {
        for l in BufReader::new(stdout).lines().map_while(Result::ok) {
            if l.len() > 2_000_000 || tx.send(l).is_err() {
                break;
            }
        }
    });
    let result = (|| {
        let start = Instant::now();
        for (id, method, p) in [
            (
                0,
                "initialize",
                json!({"clientInfo":{"name":"relay","title":"Relay","version":"0.2.0"}}),
            ),
            (1, "account/rateLimits/read", json!({})),
        ] {
            writeln!(stdin, "{}", json!({"id":id,"method":method,"params":p})).map_err(err)?;
            stdin.flush().map_err(err)?;
            loop {
                let remaining = timeout.saturating_sub(start.elapsed());
                if remaining.is_zero() {
                    return Err("Codex không phản hồi hạn mức.".into());
                }
                let l = match rx.recv_timeout(remaining.min(Duration::from_secs(1))) {
                    Ok(line) => line,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(error) => return Err(err(error)),
                };
                let Ok(v) = serde_json::from_str::<Value>(&l) else {
                    continue;
                };
                if v["id"] == id {
                    if !v["error"].is_null() {
                        let (message, _) = provider_error(&v["error"]);
                        return Err(if message.is_empty() {
                            "Không đọc được hạn mức ChatGPT.".into()
                        } else {
                            message
                        });
                    }
                    if id == 1 {
                        return Ok(v["result"].clone());
                    }
                    writeln!(stdin, "{}", json!({"method":"initialized"})).map_err(err)?;
                    stdin.flush().map_err(err)?;
                    break;
                }
            }
        }
        Err("Không đọc được hạn mức.".into())
    })();
    util::kill_tree(&mut child);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn codex_requires_terminal_turn() {
        let mut d = Decoder::new("codex", false);
        d.feed(&json!({"type":"item.completed","item":{"type":"agent_message","text":"hello"}}));
        assert_eq!(d.finish(0, "").state, "error");
        d.feed(&json!({"type":"turn.completed"}));
        assert_eq!(d.finish(0, "").message, "hello");
    }
    #[test]
    fn unfinished_tool_prevents_quota_fallback() {
        let mut d = Decoder::new("codex", false);
        d.feed(&json!({"type":"item.started","item":{"id":"a","type":"command_execution"}}));
        d.feed(&json!({"type":"turn.failed","error":{"code":"usage_limit_reached","message":"weekly limit reached"}}));
        assert_eq!(d.finish(1, "").state, "error");
    }
    #[test]
    fn malformed_events_do_not_panic() {
        for v in [
            json!(null),
            json!([]),
            json!({"type":"item.completed","item":42}),
            json!({"event":"result","result":[]}),
        ] {
            let mut d = Decoder::new("codex", false);
            d.feed(&v);
            assert_eq!(d.finish(0, "").state, "error");
        }
    }
    #[test]
    fn completed_ordinary_tool_allows_success() {
        let mut d = Decoder::new("codex", false);
        for typ in ["item.started", "item.completed"] {
            d.feed(&json!({"type":typ,"item":{"id":"x","type":"command_execution"}}));
        }
        d.feed(&json!({"type":"item.completed","item":{"type":"agent_message","text":"done"}}));
        d.feed(&json!({"type":"turn.completed"}));
        assert_eq!(d.finish(0, "").state, "ok");
    }
    #[test]
    fn classification_does_not_switch_for_auth_or_tool_text() {
        for m in [
            "403 forbidden quota exceeded",
            "tool reported usage_limit_reached",
            "billing limit reached",
            "HTTP 503",
            "authentication failed",
        ] {
            assert!(!is_quota_error(m));
        }
        assert!(is_quota_error("usage_limit_reached"));
        assert!(is_quota_error("weekly limit reached"));
    }
    #[test]
    fn agy_structured_plan_and_alias_updates() {
        let mut d = Decoder::new("gemini", true);
        d.feed(&json!({"event":"result","result":{"status":"SUCCESS","structured_output":{"tasks":[]}}}));
        assert_eq!(d.finish(0, "").message, r#"{"tasks":[]}"#);
    }
    #[test]
    fn quotas_use_most_restrictive_window() {
        let q = codex_limits(
            &json!({"rateLimits":{"primary":{"usedPercent":10},"secondary":{"usedPercent":70}}}),
        );
        assert_eq!(q["percent"], 30.);
    }
    #[test]
    fn python_provider_regression_corpus() {
        let cases: Value =
            serde_json::from_str(include_str!("../resources/provider-regressions.json")).unwrap();
        let mut failures = vec![];
        for (i, case) in cases.as_array().unwrap().iter().enumerate() {
            let mut decoder = Decoder::new(text(case, "key"), case["planning"] == true);
            for event in case["events"].as_array().unwrap() {
                decoder.feed(event);
            }
            let result = decoder.finish(
                case["exit"].as_i64().unwrap() as i32,
                text(case, "diagnostics"),
            );
            if result.state != case["expected"] {
                failures.push(format!(
                    "case {i} expected {} got {}\n{}",
                    case["expected"], result.state, case
                ));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n\n"));
    }
    #[cfg(windows)]
    #[test]
    fn real_subprocess_stream_is_decoded() {
        let lines = [
            json!({"type":"item.completed","item":{"type":"agent_message","text":"tiếng Việt 🦀"}}),
            json!({"type":"turn.completed"}),
        ];
        let script = format!(
            "[Console]::OutputEncoding=[Text.UTF8Encoding]::new($false);{}",
            lines
                .iter()
                .map(|v| format!(
                    "[Console]::WriteLine('{}');",
                    v.to_string().replace('\'', "''")
                ))
                .collect::<String>()
        );
        let mut cmd = util::command("powershell.exe");
        cmd.args(["-NoProfile", "-NonInteractive", "-Command", &script]);
        let result = run_cli(
            cmd,
            vec![],
            "codex",
            false,
            true,
            Arc::new(AtomicBool::new(false)),
            Arc::new(|_, _| {}),
        );
        assert_eq!(result.state, "ok", "{}", result.message);
        assert_eq!(result.message, "tiếng Việt 🦀");
    }
    #[cfg(windows)]
    #[test]
    fn cancelled_subprocess_stops_promptly() {
        let mut cmd = util::command("powershell.exe");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Start-Sleep -Seconds 60",
        ]);
        let cancel = Arc::new(AtomicBool::new(false));
        let trigger = cancel.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            trigger.store(true, Ordering::SeqCst);
        });
        let start = Instant::now();
        let result = run_cli(
            cmd,
            vec![],
            "codex",
            false,
            true,
            cancel,
            Arc::new(|_, _| {}),
        );
        assert_eq!(result.state, "cancelled");
        assert!(start.elapsed() < Duration::from_secs(5));
    }
    #[test]
    #[ignore = "contacts the user's signed-in Codex CLI"]
    fn live_codex_text_round_trip() {
        let cancel = Arc::new(AtomicBool::new(false));
        let trigger = cancel.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_secs(60));
            trigger.store(true, Ordering::SeqCst);
        });
        let result = run_model(
            "codex",
            "",
            "Reply with exactly RELAY_RUST_OK. Do not use tools.",
            None,
            Execution {
                read_only: true,
                planning: false,
            },
            cancel,
            Arc::new(|_, _| {}),
        );
        assert_eq!(result.state, "ok", "{}", result.message);
        assert_eq!(result.message.trim(), "RELAY_RUST_OK");
    }
}
