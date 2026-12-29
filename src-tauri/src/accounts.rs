use crate::{
    codex_auth,
    util::{self, R},
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

pub const PROVIDERS: [&str; 4] = ["gemini", "claude", "codex", "muse"];
const ACCOUNTS_FILE: &str = "accounts.json";
const GEMINI_KEY_FILE: &str = "gemini-api-key.bin";
const MAX_BLOB: u64 = 8192;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub id: String,
    pub label: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub base_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountStore {
    pub auto_rotate: bool,
    pub active: BTreeMap<String, String>,
    pub accounts: BTreeMap<String, Vec<Account>>,
}

impl Default for AccountStore {
    fn default() -> Self {
        let mut active = BTreeMap::new();
        let mut accounts = BTreeMap::new();
        for p in PROVIDERS {
            active.insert(p.to_string(), "default".to_string());
            accounts.insert(p.to_string(), vec![default_account(p)]);
        }
        Self {
            auto_rotate: true,
            active,
            accounts,
        }
    }
}

fn default_account(provider: &str) -> Account {
    let (label, kind) = match provider {
        "codex" => ("Mặc định (Hệ thống)", "default"),
        "claude" => ("Antigravity (Mặc định)", "default"),
        "gemini" => ("Antigravity (Mặc định)", "default"),
        "muse" => ("Muse #1 (Mặc định)", "muse_web"),
        _ => ("Mặc định", "default"),
    };
    Account {
        id: "default".into(),
        label: label.into(),
        kind: kind.into(),
        model: String::new(),
        base_url: String::new(),
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 36
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn valid_kind(provider: &str, kind: &str) -> bool {
    match provider {
        "codex" => matches!(kind, "default" | "oauth" | "api_key"),
        "claude" => matches!(kind, "default" | "claude_cli"),
        "gemini" => matches!(kind, "default" | "gemini_api_key"),
        "muse" => kind == "muse_web",
        _ => false,
    }
}

fn valid_model_optional(model: &str) -> R<String> {
    let m = model.trim();
    if m.is_empty() {
        return Ok(String::new());
    }
    if util::looks_like_api_key(m) {
        return Err("Đây có vẻ là API key. Hãy dán vào ô API key.".into());
    }
    if m.len() > 128
        || !m
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':' | b'/'))
    {
        return Err("Tên model không hợp lệ.".into());
    }
    Ok(m.to_string())
}

fn valid_gemini_key(key: &str) -> bool {
    let k = key.trim();
    (20..=1024).contains(&k.len())
        && k.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

impl AccountStore {
    pub fn load(base: &Path) -> Self {
        let path = base.join(ACCOUNTS_FILE);
        let mut store = fs::read_to_string(path)
            .ok()
            .and_then(|raw| serde_json::from_str::<AccountStore>(&raw).ok())
            .unwrap_or_default();
        store.normalize();
        store
    }

    fn normalize(&mut self) {
        for p in PROVIDERS {
            let list = self.accounts.entry(p.to_string()).or_default();
            list.retain(|a| valid_id(&a.id) && valid_kind(p, &a.kind));
            if !list.iter().any(|a| a.id == "default") {
                list.insert(0, default_account(p));
            }
            let active = self
                .active
                .entry(p.to_string())
                .or_insert_with(|| "default".into());
            if !list.iter().any(|a| a.id == *active) {
                *active = "default".into();
            }
        }
    }

    pub fn save(&self, base: &Path) -> R<()> {
        let bytes = serde_json::to_vec_pretty(self).map_err(util::err)?;
        util::atomic_write(&base.join(ACCOUNTS_FILE), &bytes)
    }

    pub fn active_account(&self, provider: &str) -> Account {
        let active_id = self
            .active
            .get(provider)
            .map(String::as_str)
            .unwrap_or("default");
        self.accounts
            .get(provider)
            .and_then(|list| list.iter().find(|a| a.id == active_id))
            .cloned()
            .unwrap_or_else(|| default_account(provider))
    }

    pub fn get_account(&self, provider: &str, id: &str) -> R<Account> {
        if !PROVIDERS.contains(&provider) {
            return Err("Dịch vụ không hợp lệ.".into());
        }
        self.accounts
            .get(provider)
            .and_then(|list| list.iter().find(|a| a.id == id))
            .cloned()
            .ok_or_else(|| "Không tìm thấy tài khoản này.".into())
    }

    pub fn list(&self, provider: &str) -> Vec<Account> {
        self.accounts.get(provider).cloned().unwrap_or_default()
    }

    pub fn profile_dir(&self, base: &Path, provider: &str, id: &str) -> PathBuf {
        if id == "default" {
            return match provider {
                "muse" => base.join("muse-webview"),
                _ => base.to_path_buf(),
            };
        }
        base.join("accounts").join(provider).join(id)
    }

    pub fn muse_window_label(id: &str) -> String {
        if id == "default" {
            "muse".into()
        } else {
            format!("muse-{id}")
        }
    }

    pub fn next_account(&self, provider: &str, tried_ids: &[String]) -> Option<Account> {
        let list = self.accounts.get(provider)?;
        if list.len() <= 1 {
            return None;
        }
        let active_id = self
            .active
            .get(provider)
            .map(String::as_str)
            .unwrap_or("default");
        let start = list.iter().position(|a| a.id == active_id).unwrap_or(0);
        for offset in 1..=list.len() {
            let acc = &list[(start + offset) % list.len()];
            if !tried_ids.iter().any(|t| t == &acc.id) {
                return Some(acc.clone());
            }
        }
        None
    }

    pub fn to_public_json(&self, base: &Path) -> Value {
        let mut by_provider = serde_json::Map::new();
        for p in PROVIDERS {
            let rows: Vec<Value> = self
                .list(p)
                .into_iter()
                .map(|acc| {
                    let dir = self.profile_dir(base, p, &acc.id);
                    let has_session = match (p, acc.kind.as_str()) {
                        ("codex", "default") => codex_auth::active(base),
                        ("codex", "api_key") => codex_auth::active(&dir),
                        ("codex", "oauth") => dir.join("auth.json").exists(),
                        ("claude", "claude_cli") => dir.exists(),
                        ("gemini", "gemini_api_key") => dir.join(GEMINI_KEY_FILE).exists(),
                        ("muse", "muse_web") => dir.exists(),
                        _ => true,
                    };
                    let (base_url, model) = if p == "codex" && acc.kind == "api_key" {
                        let st = codex_auth::status(&dir);
                        (
                            st["baseUrl"].as_str().unwrap_or(&acc.base_url).to_string(),
                            st["model"].as_str().unwrap_or(&acc.model).to_string(),
                        )
                    } else {
                        (acc.base_url.clone(), acc.model.clone())
                    };
                    json!({
                        "id": acc.id,
                        "label": acc.label,
                        "kind": acc.kind,
                        "model": model,
                        "baseUrl": base_url,
                        "hasSession": has_session,
                    })
                })
                .collect();
            by_provider.insert(p.to_string(), Value::Array(rows));
        }
        json!({
            "autoRotate": self.auto_rotate,
            "active": self.active,
            "accounts": by_provider,
        })
    }

    pub fn add(&mut self, base: &Path, p: &Value) -> R<Account> {
        let provider = p["provider"]
            .as_str()
            .filter(|s| PROVIDERS.contains(s))
            .ok_or("Dịch vụ không hợp lệ.")?;
        let label = p["label"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.chars().count() <= 48)
            .ok_or("Nhập tên gợi nhớ cho tài khoản (1–48 ký tự).")?
            .to_string();
        let kind = p["kind"]
            .as_str()
            .filter(|k| *k != "default" && valid_kind(provider, k))
            .ok_or("Loại tài khoản không hợp lệ.")?
            .to_string();

        let id = format!("acc_{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let dir = self.profile_dir(base, provider, &id);
        fs::create_dir_all(&dir).map_err(util::err)?;

        let mut model = valid_model_optional(p["model"].as_str().unwrap_or(""))?;
        let mut base_url = String::new();

        match (provider, kind.as_str()) {
            ("codex", "api_key") => {
                let mut payload = json!({
                    "mode": "api_key",
                    "key": p["key"],
                });
                if let Some(u) = p.get("baseUrl") {
                    payload["baseUrl"] = u.clone();
                }
                if !model.is_empty() {
                    payload["model"] = json!(model);
                }
                let st = codex_auth::configure(&dir, &payload).inspect_err(|_| {
                    let _ = fs::remove_dir_all(&dir);
                })?;
                base_url = st["baseUrl"].as_str().unwrap_or("").to_string();
                model = st["model"].as_str().unwrap_or("").to_string();
            }
            ("gemini", "gemini_api_key") => {
                let key = p["key"]
                    .as_str()
                    .map(str::trim)
                    .filter(|k| valid_gemini_key(k))
                    .ok_or("Hãy dán Gemini API key hợp lệ.")?;
                if let Err(e) = save_gemini_key(&dir, key) {
                    let _ = fs::remove_dir_all(&dir);
                    return Err(e);
                }
            }
            _ => {}
        }

        let acc = Account {
            id: id.clone(),
            label,
            kind,
            model,
            base_url,
        };
        self.accounts
            .entry(provider.to_string())
            .or_default()
            .push(acc.clone());
        if p["activate"] == true {
            self.active.insert(provider.to_string(), id);
        }
        self.save(base)?;
        Ok(acc)
    }

    pub fn select(&mut self, base: &Path, provider: &str, id: &str) -> R<()> {
        let _ = self.get_account(provider, id)?;
        self.active.insert(provider.to_string(), id.to_string());
        self.save(base)
    }

    pub fn set_auto_rotate(&mut self, base: &Path, enabled: bool) -> R<()> {
        self.auto_rotate = enabled;
        self.save(base)
    }

    pub fn remove(&mut self, base: &Path, provider: &str, id: &str) -> R<()> {
        if id == "default" {
            return Err("Không thể xóa tài khoản mặc định.".into());
        }
        let _ = self.get_account(provider, id)?;
        let dir = self.profile_dir(base, provider, id);
        if let Some(list) = self.accounts.get_mut(provider) {
            list.retain(|a| a.id != id);
        }
        if self.active.get(provider).map(String::as_str) == Some(id) {
            self.active.insert(provider.to_string(), "default".into());
        }
        self.save(base)?;
        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }
}

pub fn save_gemini_key(dir: &Path, key: &str) -> R<()> {
    if !valid_gemini_key(key) {
        return Err("Hãy dán Gemini API key hợp lệ.".into());
    }
    let blob = codex_auth::encrypt_secret(key.trim().as_bytes())?;
    util::atomic_write(&dir.join(GEMINI_KEY_FILE), &blob)
        .map_err(|_| "Không lưu được Gemini API key trên máy này.".into())
}

pub fn load_gemini_key(dir: &Path) -> R<String> {
    let path = dir.join(GEMINI_KEY_FILE);
    let file = fs::File::open(path).map_err(|_| "Chưa có Gemini API key cho tài khoản này.")?;
    let mut bytes = Vec::new();
    file.take(MAX_BLOB + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Không đọc được Gemini API key đã lưu.")?;
    if bytes.is_empty() || bytes.len() as u64 > MAX_BLOB {
        return Err("Tệp Gemini API key không hợp lệ.".into());
    }
    let plain = codex_auth::decrypt_secret(&bytes)?;
    let key = String::from_utf8(plain).map_err(|_| "Gemini API key đã lưu không hợp lệ.")?;
    if !valid_gemini_key(&key) {
        return Err("Gemini API key đã lưu không hợp lệ.".into());
    }
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_store_persists_switches_rotates_and_encrypts_keys() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let mut store = AccountStore::load(base);
        assert_eq!(store.active_account("codex").id, "default");
        assert_eq!(store.active_account("muse").id, "default");

        let codex_oauth = store
            .add(
                base,
                &json!({"provider":"codex","label":"GPT #2","kind":"oauth","activate":true}),
            )
            .unwrap();
        assert_eq!(store.active_account("codex").id, codex_oauth.id);
        assert_eq!(
            store
                .next_account("codex", std::slice::from_ref(&codex_oauth.id))
                .unwrap()
                .id,
            "default"
        );

        let gem_key = "AIzaSyFixtureRelayMultiAccountKey0123456";
        let gem_acc = store
            .add(
                base,
                &json!({"provider":"gemini","label":"Gemini Key #1","kind":"gemini_api_key","key":gem_key,"model":"gemini-2.5-pro"}),
            )
            .unwrap();
        let gem_dir = store.profile_dir(base, "gemini", &gem_acc.id);
        let encrypted = fs::read(gem_dir.join(GEMINI_KEY_FILE)).unwrap();
        assert!(!encrypted
            .windows(gem_key.len())
            .any(|w| w == gem_key.as_bytes()));
        assert_eq!(load_gemini_key(&gem_dir).unwrap(), gem_key);

        let public = store.to_public_json(base).to_string();
        assert!(!public.contains(gem_key));

        let reloaded = AccountStore::load(base);
        assert_eq!(reloaded.list("codex").len(), 2);
        assert_eq!(reloaded.list("gemini").len(), 2);
        assert!(store.remove(base, "codex", "default").is_err());

        store.remove(base, "gemini", &gem_acc.id).unwrap();
        assert_eq!(store.list("gemini").len(), 1);
    }
}
