use crate::util::{self, required, text, R};
use serde_json::{json, Value};
use std::sync::OnceLock;
fn templates() -> &'static Value {
    static V: OnceLock<Value> = OnceLock::new();
    V.get_or_init(|| {
        serde_json::from_str(include_str!("../resources/prompts.json"))
            .expect("bundled prompt templates")
    })
}
pub fn template(name: &str) -> &'static str {
    templates()[name].as_str().unwrap_or("")
}
pub fn recipes() -> Vec<Value> {
    templates()["BUILTIN_RECIPES"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}
pub fn validate_options(p: &Value) -> R<()> {
    for flag in ["useWorktree", "workerFallback", "fallbackApproved"] {
        if p.get(flag).is_some_and(|v| !v.is_boolean()) {
            return Err("Tùy chọn thực thi phải là giá trị bật hoặc tắt.".into());
        }
    }
    if p.get("level").is_some_and(|v| !v.is_string())
        || p.get("lead").is_some_and(|v| !v.is_string())
        || p.get("cycles").is_some_and(|v| v.as_u64().is_none())
    {
        return Err("Cấu hình phải có đúng kiểu dữ liệu.".into());
    }
    if !["high", "medium"].contains(&p["level"].as_str().unwrap_or("high"))
        || !["muse", "codex"].contains(&p["lead"].as_str().unwrap_or("muse"))
        || !matches!(p["cycles"].as_u64().unwrap_or(2), 1..=3)
    {
        return Err("Cấu hình mức Neon hoặc số vòng không hợp lệ.".into());
    }
    Ok(())
}
pub fn create_board(goal: &str, level: &str, output: &str) -> R<Value> {
    required(&json!({"goal":goal}), "goal", 20000)?;
    if !["high", "medium"].contains(&level) {
        return Err("Hãy chọn Neon High hoặc Medium.".into());
    }
    if output.len() > 2_300_000 {
        return Err("Kế hoạch quá lớn.".into());
    }
    let mut raw = output.trim().trim_start_matches('\u{feff}').trim();
    let mut fenced_json = false;
    if raw.starts_with("~~~") || raw.starts_with("\u{0060}\u{0060}\u{0060}") {
        let fence = if raw.starts_with("~~~") {
            "~~~"
        } else {
            "\u{0060}\u{0060}\u{0060}"
        };
        let end = raw.rfind(fence).ok_or("Khối kế hoạch không hợp lệ.")?;
        let start = raw.find('\n').ok_or("Khối kế hoạch không hợp lệ.")?;
        if end <= start || end + fence.len() != raw.len() {
            return Err("Khối kế hoạch chưa hoàn chỉnh.".into());
        }
        fenced_json = raw[..start].contains("json");
        raw = raw[start + 1..end].trim();
    }
    let parsed: Value = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(_) => {
            if fenced_json || raw.starts_with(['{', '[', '"']) || raw.contains("\"tasks\"") {
                return Err("Kế hoạch JSON không hợp lệ. Đã giữ kế hoạch cũ.".into());
            }
            json!({"tasks":[{"title":"Thực hiện kế hoạch","instructions":raw,"acceptance":"Kiểm tra kết quả theo mục tiêu và kế hoạch được giao."}]})
        }
    };
    let rows = parsed["tasks"]
        .as_array()
        .ok_or("Kế hoạch cần danh sách công việc.")?;
    if !(1..=12).contains(&rows.len()) {
        return Err("Kế hoạch cần từ 1 đến 12 công việc.".into());
    }
    let mut tasks = vec![];
    for row in rows {
        tasks.push(json!({"title":required(row,"title",150)?,"instructions":required(row,"instructions",12000)?,"acceptance":required(row,"acceptance",3000)?,"status":"pending","result":"","channel":""}));
    }
    Ok(
        json!({"id":uuid::Uuid::new_v4().simple().to_string(),"goal":goal,"level":level,"tasks":tasks}),
    )
}
pub fn update_board(board: &mut Value, index: usize, op: &str, fields: &Value) -> R<()> {
    let rows = board["tasks"]
        .as_array_mut()
        .ok_or("Kế hoạch không hợp lệ.")?;
    if index >= rows.len() {
        return Err("Công việc không tồn tại.".into());
    }
    let f = fields.as_object().ok_or("Trường cập nhật không hợp lệ.")?;
    let status = text(&rows[index], "status").to_string();
    if op == "edit" && status == "pending" {
        if f.is_empty() {
            return Err("Chưa có thay đổi.".into());
        }
        for (k, _) in f {
            let limit = match k.as_str() {
                "title" => 150,
                "instructions" => 12000,
                "acceptance" => 3000,
                _ => return Err("Chỉ được sửa tên, hướng dẫn hoặc tiêu chí.".into()),
            };
            required(fields, k, limit)?;
        }
        for (k, v) in f {
            rows[index][k] = v.clone();
        }
        return Ok(());
    }
    if rows[..index].iter().any(|t| t["status"] != "done") {
        return Err("Hãy hoàn thành công việc trước theo thứ tự.".into());
    }
    if op == "reopen" && rows[index + 1..].iter().any(|t| t["status"] != "pending") {
        return Err("Chưa thể mở lại khi việc tiếp theo đã chạy.".into());
    }
    let task = &mut rows[index];
    match (op, status.as_str()) {
        ("dispatch", "pending" | "sent") => {
            if f.len() != 1 || !["web", "code", "codex", "pair"].contains(&text(fields, "channel"))
            {
                return Err("Kênh giao việc không hợp lệ.".into());
            }
            task["status"] = json!("sent");
            task["channel"] = fields["channel"].clone();
        }
        ("round", "pending" | "sent") => {
            if f.len() != 3
                || !["muse", "codex", "human"].contains(&text(fields, "actor"))
                || !["propose", "implement", "critique", "refine", "guidance"]
                    .contains(&text(fields, "role"))
            {
                return Err("Thông tin vòng đồng luyện không hợp lệ.".into());
            }
            let content = required(fields, "text", 30000)?;
            if task["rounds"].is_null() {
                task["rounds"] = json!([]);
            }
            let rounds = task["rounds"]
                .as_array_mut()
                .ok_or("Nhật ký vòng không hợp lệ.")?;
            if rounds.len() >= 12 {
                return Err("Mỗi công việc tối đa 12 vòng.".into());
            }
            rounds.push(json!({"actor":fields["actor"],"role":fields["role"],"text":content,"time":chrono::Local::now().format("%H:%M").to_string()}));
            let muse = rounds.iter().any(|r| r["actor"] == "muse");
            let codex = rounds.iter().any(|r| r["actor"] == "codex");
            if fields["actor"] == "human" {
                if !task["handoff"].is_object() {
                    task["handoff"] = json!({});
                }
                task["handoff"]["owner"] = json!(if muse && !codex { "codex" } else { "muse" });
                task["handoff"]["verdict"] = json!("refine");
                task["handoff"]["note"] = json!(util::short(content, 1200));
            }
            task["status"] = json!("sent");
            task["channel"] = json!(if muse && codex {
                "pair"
            } else if codex {
                "codex"
            } else {
                "web"
            });
        }
        ("result", "sent") => {
            if f.len() != 1 {
                return Err("Kết quả không hợp lệ.".into());
            }
            task["result"] = json!(required(fields, "result", 50000)?);
            task["status"] = json!("review");
            task.as_object_mut().unwrap().remove("feedback");
        }
        ("feedback", "review") => {
            if f.len() != 1 {
                return Err("Nhận xét không hợp lệ.".into());
            }
            task["feedback"] = json!(required(fields, "feedback", 20000)?);
        }
        ("handoff", "pending" | "sent" | "review" | "done") => {
            if f.is_empty()
                || f.keys().any(|k| {
                    ![
                        "owner",
                        "verdict",
                        "note",
                        "changedFiles",
                        "worktree",
                        "autoSkills",
                    ]
                    .contains(&k.as_str())
                })
            {
                return Err("Bàn giao không hợp lệ.".into());
            }
            if status == "done" && *fields != json!({"worktree":null}) {
                return Err("Công việc đã duyệt.".into());
            }
            if f.contains_key("owner")
                && !["neon", "muse", "codex", "human", ""].contains(&text(fields, "owner"))
            {
                return Err("Chủ sở hữu không hợp lệ.".into());
            }
            if f.contains_key("verdict")
                && !["", "pass", "refine", "needs_human", "stalled"]
                    .contains(&text(fields, "verdict"))
            {
                return Err("Trạng thái bàn giao không hợp lệ.".into());
            }
            for k in ["note", "changedFiles"] {
                if let Some(v) = f.get(k) {
                    if v.as_str()
                        .is_none_or(|s| s.chars().count() > 4000 || s.contains('\0'))
                    {
                        return Err("Nội dung bàn giao không hợp lệ.".into());
                    }
                }
            }
            if let Some(w) = f.get("worktree") {
                if !w.is_null() {
                    required(w, "path", 1000)?;
                    required(w, "branch", 500)?;
                }
            }
            if let Some(s) = f.get("autoSkills") {
                if s.as_array().is_none_or(|a| {
                    a.len() > 8
                        || a.iter().any(|v| {
                            v.as_str()
                                .is_none_or(|s| s.is_empty() || s.chars().count() > 160)
                        })
                }) {
                    return Err("Danh sách skill không hợp lệ.".into());
                }
            }
            if !task["handoff"].is_object() {
                task["handoff"] = json!({});
            }
            for (k, v) in f {
                if v.is_null() {
                    task["handoff"].as_object_mut().unwrap().remove(k);
                } else {
                    task["handoff"][k] = v.clone();
                }
            }
        }
        ("approve", "review") if f.is_empty() => task["status"] = json!("done"),
        ("rework", "review" | "sent") | ("reopen", "done") if f.is_empty() => {
            task["status"] = json!("pending");
            task["channel"] = json!("");
        }
        _ => return Err("Thao tác không phù hợp với trạng thái công việc.".into()),
    }
    Ok(())
}
pub fn schedule(lead: &str, cycles: usize) -> Vec<(String, String)> {
    let mut out = if lead == "codex" {
        vec![
            ("codex".into(), "implement".into()),
            ("muse".into(), "critique".into()),
            ("codex".into(), "refine".into()),
        ]
    } else {
        vec![
            ("muse".into(), "propose".into()),
            ("codex".into(), "implement".into()),
        ]
    };
    for _ in 1..cycles {
        out.extend([
            ("muse".into(), "critique".into()),
            ("codex".into(), "refine".into()),
        ]);
    }
    out
}
pub fn remaining(task: &Value, lead: &str, cycles: usize) -> Vec<(String, String)> {
    let all = schedule(lead, cycles);
    if task["status"] != "sent" {
        return all;
    }
    let Some(rounds) = task["rounds"].as_array() else {
        return all;
    };
    if task["handoff"]["verdict"] == "pass"
        && rounds.last().is_some_and(|r| r["role"] == "critique")
    {
        return vec![];
    }
    let done: Vec<_> = rounds
        .iter()
        .enumerate()
        .filter(|(_, r)| r["actor"] != "human")
        .filter(|(i, r)| {
            !(r["actor"] == "codex"
                && parse_handoff(text(r, "text"))["verdict"] == "needs_human"
                && rounds.get(i + 1).is_some_and(|n| n["actor"] == "human"))
        })
        .map(|(_, r)| (text(r, "actor").to_string(), text(r, "role").to_string()))
        .collect();
    for n in (1..=all.len().min(done.len())).rev() {
        if done[done.len() - n..] == all[..n] {
            return all[n..].to_vec();
        }
    }
    all
}
pub fn parse_handoff(s: &str) -> Value {
    static HUMAN: OnceLock<regex::Regex> = OnceLock::new();
    static PASS: OnceLock<regex::Regex> = OnceLock::new();
    static ROUTE: OnceLock<regex::Regex> = OnceLock::new();
    let human = HUMAN.get_or_init(|| {
        regex::Regex::new(r"(?im)^\s*(?:\*{1,2}|#{1,3}\s*)?\[CẦN NGƯỜI DÙNG(?:\s*:\s*([^\]]+))?\]")
            .unwrap()
    });
    if let Some(c) = human.captures(s) {
        let note = c
            .get(1)
            .map(|m| m.as_str())
            .unwrap_or_else(|| s[c.get(0).unwrap().end()..].trim());
        return json!({"owner":"human","verdict":"needs_human","note":util::short(&util::redact(note),1200)});
    }
    if PASS
        .get_or_init(|| regex::Regex::new(r"(?i)^\s*(?:\*{1,2}|#{1,3}\s*)?\[ĐẠT\]").unwrap())
        .is_match(s)
    {
        return json!({"owner":"neon","verdict":"pass","note":""});
    }
    if let Some(c) = ROUTE
        .get_or_init(|| {
            regex::Regex::new(
                r"(?i)^\s*(?:\*{1,2}|#{1,3}\s*)?\[CHUYỂN\s+(CODEX|MUSE)(?:\s*:\s*([^\]]+))?\]",
            )
            .unwrap()
        })
        .captures(s)
    {
        return json!({"owner":c[1].to_lowercase(),"verdict":"refine","note":util::short(&util::redact(c.get(2).map(|m|m.as_str()).unwrap_or("")),1200)});
    }
    json!({"owner":"","verdict":"refine","note":""})
}
pub fn summarize(task: &Value) -> String {
    let empty = vec![];
    task["rounds"]
        .as_array()
        .unwrap_or(&empty)
        .iter()
        .map(|r| {
            format!(
                "{} · {}\n{}",
                text(r, "actor"),
                text(r, "role"),
                text(r, "text")
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}
pub fn planner_prompt(goal: &str, notes: &str, context: &str, skills: &str) -> String {
    format!(
        "{}\n\n{}\n\nGhi chú tham khảo\n{}\n\nMục tiêu\n{}\n\nKỹ năng tham khảo\n{}",
        template("_PLAN"),
        context,
        notes,
        goal,
        skills
    )
}
pub fn review_prompt(board: &Value, index: usize, skills: &str) -> String {
    let t = &board["tasks"][index];
    format!(
        "{}\nMục tiêu\n{}\nCông việc\n{}\n{}\nTiêu chí\n{}\nKết quả\n{}\nKỹ năng tham khảo\n{}",
        template("_REVIEW"),
        text(board, "goal"),
        text(t, "title"),
        text(t, "instructions"),
        text(t, "acceptance"),
        text(t, "result"),
        skills
    )
}
pub fn pair_prompt(
    board: &Value,
    index: usize,
    actor: &str,
    role: &str,
    context: &str,
    skills: &str,
) -> String {
    let t = &board["tasks"][index];
    let name = match (actor, role) {
        ("muse", "propose") => "_MUSE_PROPOSE",
        ("muse", _) => "_MUSE_CRITIQUE",
        (_, "implement") => "_CODEX_IMPLEMENT",
        _ => "_CODEX_REFINE",
    };
    let completed = board["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .take(index)
        .filter(|t| t["status"] == "done")
        .map(|t| {
            format!(
                "{}\n{}",
                text(t, "title"),
                util::short(text(t, "result"), 2200)
            )
        })
        .collect::<Vec<_>>()
        .join("\n\n");
    format!("{}\n\nMục tiêu\n{}\nCông việc\n{}\n{}\nTiêu chí\n{}\n\nBàn giao\n{}\n\nNhận xét kiểm tra\n{}\n\nNhật ký\n{}\n\nKỹ năng tham khảo\n{}\n\nCác việc đã duyệt\n{}",template(name),text(board,"goal"),text(t,"title"),text(t,"instructions"),text(t,"acceptance"),context,text(t,"feedback"),util::short(&summarize(t),30000),util::short(skills,12000),util::short(&completed,10000))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn board() -> Value {
        create_board("goal","high",r#"{"tasks":[{"title":"a","instructions":"do","acceptance":"test"},{"title":"b","instructions":"do","acceptance":"test"}]}"#).unwrap()
    }
    #[test]
    fn planner_cannot_set_done() {
        let b = create_board(
            "g",
            "high",
            r#"{"tasks":[{"title":"a","instructions":"x","acceptance":"y","status":"done"}]}"#,
        )
        .unwrap();
        assert_eq!(b["tasks"][0]["status"], "pending");
    }
    #[test]
    fn enforce_order_and_rounds() {
        let mut b = board();
        assert!(update_board(&mut b, 1, "dispatch", &json!({"channel":"pair"})).is_err());
        for _ in 0..12 {
            update_board(
                &mut b,
                0,
                "round",
                &json!({"actor":"muse","role":"critique","text":"review"}),
            )
            .unwrap();
        }
        assert!(update_board(
            &mut b,
            0,
            "round",
            &json!({"actor":"muse","role":"critique","text":"overflow"})
        )
        .is_err());
    }
    #[test]
    fn resume_does_not_repeat_completed_step() {
        let mut b = board();
        update_board(
            &mut b,
            0,
            "round",
            &json!({"actor":"muse","role":"propose","text":"proposal"}),
        )
        .unwrap();
        assert_eq!(
            remaining(&b["tasks"][0], "muse", 2)[0],
            ("codex".into(), "implement".into())
        );
    }
    #[test]
    fn malformed_json_is_not_a_prose_task() {
        assert!(create_board("g", "high", r#"{"tasks": broken}"#).is_err());
    }
    #[test]
    fn human_gate_is_detected_after_progress_paragraph() {
        assert_eq!(
            parse_handoff("progress completed\n\n**[CẦN NGƯỜI DÙNG: chọn nhánh]**")["verdict"],
            "needs_human"
        );
        assert_eq!(parse_handoff("### [ĐẠT]\nverified")["verdict"], "pass");
        assert_eq!(
            parse_handoff("[CHUYỂN CODEX: cần sửa test]")["owner"],
            "codex"
        );
        assert_eq!(
            parse_handoff("the document contains [ĐẠT] text")["verdict"],
            "refine"
        );
    }
    #[test]
    fn malformed_workflow_option_types_are_rejected() {
        for p in [
            json!({"cycles":true}),
            json!({"cycles":"2"}),
            json!({"lead":false}),
            json!({"useWorktree":"yes"}),
        ] {
            assert!(validate_options(&p).is_err());
        }
    }
}
