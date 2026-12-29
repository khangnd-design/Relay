use crate::util::{self, R};
use serde_json::{json, Value};
use std::{fs, path::Path};

pub const ALL_MEMBERS: [&str; 4] = ["gemini", "claude", "codex", "muse"];
pub const MAX_AUTO_HOPS: usize = 4;
const ROOM_FILE: &str = "room.json";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomConfig {
    pub members: Vec<String>,
    pub auto_handoff: bool,
}

impl Default for RoomConfig {
    fn default() -> Self {
        Self {
            members: ALL_MEMBERS.iter().map(|s| (*s).to_string()).collect(),
            auto_handoff: true,
        }
    }
}

impl RoomConfig {
    pub fn to_json(&self) -> Value {
        json!({
            "members": self.members,
            "autoHandoff": self.auto_handoff,
        })
    }

    pub fn load(base: &Path) -> Self {
        let path = base.join(ROOM_FILE);
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        let Ok(v) = serde_json::from_str::<Value>(&raw) else {
            return Self::default();
        };
        Self::from_json(&v).unwrap_or_default()
    }

    pub fn from_json(v: &Value) -> R<Self> {
        let mut cfg = Self::default();
        if let Some(arr) = v.get("members") {
            let list = arr
                .as_array()
                .ok_or("Danh sách thành viên phòng chat không hợp lệ.")?;
            let mut members = Vec::new();
            for item in list {
                let id = item
                    .as_str()
                    .ok_or("Tên thành viên phòng chat không hợp lệ.")?;
                if !ALL_MEMBERS.contains(&id) {
                    return Err(format!("Thành viên phòng chat không hợp lệ: {id}."));
                }
                if !members.iter().any(|m| m == id) {
                    members.push(id.to_string());
                }
            }
            if members.is_empty() {
                return Err("Phòng chat cần ít nhất 1 model đang bật.".into());
            }
            cfg.members = members;
        }
        if let Some(auto) = v.get("autoHandoff") {
            cfg.auto_handoff = auto
                .as_bool()
                .ok_or("Trạng thái tự điều hướng không hợp lệ.")?;
        }
        Ok(cfg)
    }

    pub fn save(&self, base: &Path) -> R<()> {
        let bytes = serde_json::to_vec_pretty(&self.to_json()).map_err(util::err)?;
        util::atomic_write(&base.join(ROOM_FILE), &bytes)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomPlan {
    pub targets: Vec<String>,
    pub broadcast: bool,
    pub allow_handoff: bool,
}

fn canonical_handle(token: &str) -> Option<&'static str> {
    match token.to_ascii_lowercase().as_str() {
        "gemini" | "neon" => Some("gemini"),
        "claude" | "sonnet" => Some("claude"),
        "codex" | "gpt" => Some("codex"),
        "muse" | "museweb" => Some("muse"),
        _ => None,
    }
}

fn is_all_handle(token: &str) -> bool {
    matches!(
        token.to_ascii_lowercase().as_str(),
        "all" | "everyone" | "room" | "team" | "phong" | "phòng"
    )
}

fn boundary_before(prev: Option<char>) -> bool {
    match prev {
        None => true,
        Some(c) => !(c.is_alphanumeric() || matches!(c, '_' | '.' | '-' | '@')),
    }
}

fn boundary_after(next: Option<char>) -> bool {
    match next {
        None => true,
        Some(c) => !(c.is_alphanumeric() || matches!(c, '_' | '.' | '-')),
    }
}

/// Parses `@all` and `@<model>` handles from a user message, ignoring emails and domain names.
pub fn parse_user_mentions(text: &str) -> (bool, Vec<String>) {
    let chars: Vec<char> = text.chars().collect();
    let mut broadcast_all = false;
    let mut mentions = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '@' && boundary_before(i.checked_sub(1).map(|idx| chars[idx])) {
            let start = i + 1;
            let mut end = start;
            while end < chars.len() && (chars[end].is_alphanumeric() || chars[end] == '_') {
                end += 1;
            }
            if end > start && boundary_after(chars.get(end).copied()) {
                let token: String = chars[start..end].iter().collect();
                if is_all_handle(&token) {
                    broadcast_all = true;
                } else if let Some(provider) = canonical_handle(&token) {
                    if !mentions.iter().any(|m| m == provider) {
                        mentions.push(provider.to_string());
                    }
                }
            }
            i = end;
            continue;
        }
        i += 1;
    }
    (broadcast_all, mentions)
}

/// Decides whether a user turn should run via Room/Mention dispatch or standard single-provider routing.
pub fn resolve_plan(user_text: &str, first: &str, room: &RoomConfig) -> Option<RoomPlan> {
    let (broadcast_all, mentions) = parse_user_mentions(user_text);
    if broadcast_all {
        return Some(RoomPlan {
            targets: room.members.clone(),
            broadcast: true,
            allow_handoff: false,
        });
    }
    if !mentions.is_empty() {
        return Some(RoomPlan {
            targets: mentions,
            broadcast: false,
            allow_handoff: true,
        });
    }
    if first == "room" {
        return Some(RoomPlan {
            targets: room.members.clone(),
            broadcast: true,
            allow_handoff: false,
        });
    }
    None
}

/// Parses explicit delegation lines from a model's reply, ignoring fenced code blocks and prose mentions.
/// Supported line formats:
/// - `@codex: viết hàm X`
/// - `**@claude**: phản biện Y`
/// - `- @muse: kiểm tra Z`
/// - `[GIAO @codex] viết hàm X`
pub fn parse_handoff_targets(
    reply: &str,
    speaker: &str,
    allowed_members: &[String],
) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut in_fence = false;
    for raw_line in reply.lines() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence || trimmed.is_empty() {
            continue;
        }
        let line = trimmed
            .trim_start_matches(['-', '*', '•', '>'])
            .trim()
            .trim_start_matches("**")
            .trim_start_matches("__")
            .trim();

        let parsed = parse_bracket_directive(line).or_else(|| parse_at_directive(line));
        if let Some((target, note)) = parsed {
            if target == speaker || !allowed_members.iter().any(|m| m == target) {
                continue;
            }
            if !out.iter().any(|(k, _)| k == target) {
                out.push((target.to_string(), util::short(note.trim(), 400)));
                if out.len() >= 3 {
                    break;
                }
            }
        }
    }
    out
}

fn parse_bracket_directive(line: &str) -> Option<(&'static str, &str)> {
    let rest = line.strip_prefix('[')?;
    let end = rest.find(']')?;
    let header = rest[..end].trim();
    let after = rest[end + 1..]
        .trim()
        .trim_start_matches([':', '：', '-', '—'])
        .trim();
    let mut parts = header.split_whitespace();
    let verb = parts.next()?.to_ascii_lowercase();
    if !matches!(
        verb.as_str(),
        "giao" | "chuyển" | "chuyen" | "next" | "handoff"
    ) {
        return None;
    }
    let handle = parts.next()?.trim_start_matches('@');
    let target = canonical_handle(handle)?;
    Some((target, after))
}

fn parse_at_directive(line: &str) -> Option<(&'static str, &str)> {
    let rest = line.strip_prefix('@')?;
    let mut end = 0;
    for (idx, ch) in rest.char_indices() {
        if ch.is_alphanumeric() || ch == '_' {
            end = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    if end == 0 {
        return None;
    }
    let target = canonical_handle(&rest[..end])?;
    let after = rest[end..]
        .trim_start_matches("**")
        .trim_start_matches("__")
        .trim_start();
    let body = after
        .strip_prefix(':')
        .or_else(|| after.strip_prefix('：'))
        .or_else(|| after.strip_prefix("—"))
        .or_else(|| after.strip_prefix("–"))
        .or_else(|| after.strip_prefix("->"))
        .or_else(|| after.strip_prefix('-'))?
        .trim();
    if body.is_empty() {
        return None;
    }
    Some((target, body))
}

pub fn member_list_label(members: &[String]) -> String {
    members
        .iter()
        .map(|k| format!("@{} ({})", k, crate::providers::name(k)))
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mentions_and_ignores_emails() {
        assert_eq!(
            parse_user_mentions("@gemini lên plan rồi nhờ @codex và @muse"),
            (false, vec!["gemini".into(), "codex".into(), "muse".into()])
        );
        assert_eq!(
            parse_user_mentions("@gpt sửa lỗi này đi"),
            (false, vec!["codex".into()])
        );
        assert_eq!(parse_user_mentions("@all chào cả nhà"), (true, vec![]));
        assert_eq!(
            parse_user_mentions("gửi mail tới dev@codex.io hoặc test@gemini.ai"),
            (false, vec![])
        );
        assert_eq!(
            parse_user_mentions("@claude @claude nhắc lại"),
            (false, vec!["claude".into()])
        );
    }

    #[test]
    fn resolves_room_and_override_plans() {
        let room = RoomConfig {
            members: vec!["gemini".into(), "claude".into(), "muse".into()],
            auto_handoff: true,
        };
        assert_eq!(resolve_plan("xin chào", "gemini", &room), None);
        assert_eq!(
            resolve_plan("xin chào", "room", &room),
            Some(RoomPlan {
                targets: vec!["gemini".into(), "claude".into(), "muse".into()],
                broadcast: true,
                allow_handoff: false,
            })
        );
        assert_eq!(
            resolve_plan("@muse nói đi", "gemini", &room),
            Some(RoomPlan {
                targets: vec!["muse".into()],
                broadcast: false,
                allow_handoff: true,
            })
        );
    }

    #[test]
    fn parses_only_explicit_handoff_directives() {
        let members = vec![
            "gemini".into(),
            "claude".into(),
            "codex".into(),
            "muse".into(),
        ];
        let reply = "Chào bạn, mình và @claude rất vui gặp bạn!\n```txt\n@codex: ignored inside fence\n```\n**@codex**: viết hàm parse JSON\n- [GIAO @muse] phản biện ngắn gọn\n@gemini: tự gọi mình bị bỏ qua";
        let handoffs = parse_handoff_targets(reply, "gemini", &members);
        assert_eq!(
            handoffs,
            vec![
                ("codex".into(), "viết hàm parse JSON".into()),
                ("muse".into(), "phản biện ngắn gọn".into()),
            ]
        );
    }
}
