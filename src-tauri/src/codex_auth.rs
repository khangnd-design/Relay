use crate::util::{self, R};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{fs, io::Read, path::Path};

pub const BASE_URL: &str = "https://api.openai.com/v1";
const KEY_FILE: &str = "codex-api-key.bin";
const MAX_BLOB: u64 = 8192;

#[derive(Deserialize, Serialize)]
pub struct Profile {
    pub key: String,
    pub base_url: String,
    pub model: String,
}

pub fn active(base: &Path) -> bool {
    base.join(KEY_FILE).exists()
}

pub fn status(base: &Path) -> Value {
    let has_key = active(base);
    let profile = load(base).ok().flatten();
    json!({"mode":if has_key {"api_key"} else {"chatgpt"},"hasKey":has_key,
        "baseUrl":profile.as_ref().map_or(BASE_URL, |p| p.base_url.as_str()),
        "model":profile.as_ref().map_or("", |p| p.model.as_str())})
}

fn normalize_url(raw: &str) -> R<String> {
    let raw = raw.trim().trim_end_matches('/');
    if raw.is_empty() {
        return Ok(BASE_URL.into());
    }
    let invalid = || {
        "Nhập URL HTTPS đầy đủ, ví dụ https://example.com/v1, không kèm thông tin xác thực."
            .to_string()
    };
    if raw.len() > 1024
        || !raw.starts_with("https://")
        || raw
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control() || matches!(b, b'\\' | b'@'))
    {
        return Err(invalid());
    }
    let url = reqwest::Url::parse(raw).map_err(|_| invalid())?;
    if url.scheme() != "https"
        || !url.has_host()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || (url.host_str() == Some("api.openai.com") && url.as_str() != BASE_URL)
    {
        return Err(invalid());
    }
    Ok(url.as_str().trim_end_matches('/').into())
}

fn model_name(raw: &str, base_url: &str) -> R<String> {
    let model = raw.trim();
    if util::looks_like_api_key(model) {
        return Err("Đây có vẻ là API key. Hãy dán vào ô API key và nhập tên model riêng.".into());
    }
    if model.is_empty() && base_url == BASE_URL {
        return Ok(String::new());
    }
    if model.len() > 128
        || model.is_empty()
        || !model
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':' | b'/'))
    {
        return Err("Nhập đúng tên model mà nhà cung cấp hỗ trợ.".into());
    }
    Ok(model.into())
}

#[cfg(test)]
#[test]
fn rejects_api_key_as_profile_model() {
    assert!(model_name(concat!("sk-", "dummyfixture000000000000000"), BASE_URL).is_err());
}

fn valid_key(key: &str) -> bool {
    (20..=1024).contains(&key.len())
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

pub fn configure(base: &Path, p: &Value) -> R<Value> {
    let path = base.join(KEY_FILE);
    match p["mode"].as_str() {
        Some("api_key") => {
            let previous = if p.get("key").is_some() {
                load(base).ok().flatten()
            } else {
                load(base)?
            };
            let prior_url = previous.as_ref().map_or(BASE_URL, |v| v.base_url.as_str());
            let prior_model = previous.as_ref().map_or("", |v| v.model.as_str());
            let base_url = if let Some(value) = p.get("baseUrl") {
                normalize_url(value.as_str().ok_or("URL API không hợp lệ.")?)?
            } else {
                prior_url.into()
            };
            let model = if let Some(value) = p.get("model") {
                model_name(value.as_str().ok_or("Tên model không hợp lệ.")?, &base_url)?
            } else {
                model_name(
                    if prior_url == base_url {
                        prior_model
                    } else {
                        ""
                    },
                    &base_url,
                )?
            };
            let key = if let Some(data) = p.get("key") {
                data.as_str()
                    .map(str::trim)
                    .filter(|key| valid_key(key))
                    .ok_or("Hãy dán API key hợp lệ.")?
                    .to_owned()
            } else {
                if prior_url != base_url {
                    return Err("Hãy dán key của nhà cung cấp mới khi đổi URL API.".into());
                }
                previous
                    .as_ref()
                    .map(|v| v.key.clone())
                    .ok_or("Hãy dán API key trước khi bật chế độ này.")?
            };
            if prior_url != base_url && previous.as_ref().is_some_and(|v| v.key == key) {
                return Err("Hãy dùng key dành riêng cho URL API mới.".into());
            }
            let payload = serde_json::to_vec(&Profile {
                key,
                base_url,
                model,
            })
            .map_err(|_| "Không tạo được cấu hình API.")?;
            let blob = protect(&payload, false)?;
            util::atomic_write(&path, &blob)
                .map_err(|_| "Không lưu được kết nối API trên máy này.")?;
        }
        Some("chatgpt") => {
            if active(base) && p["removeKey"] != true {
                return Err("Hãy xác nhận xóa API key đã lưu để quay về ChatGPT.".into());
            }
            if let Err(error) = fs::remove_file(path) {
                if error.kind() != std::io::ErrorKind::NotFound {
                    return Err("Không xóa được API key đã lưu.".into());
                }
            }
        }
        _ => return Err("Chế độ kết nối Codex không hợp lệ.".into()),
    }
    Ok(status(base))
}

pub fn load(base: &Path) -> R<Option<Profile>> {
    let path = base.join(KEY_FILE);
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("Không đọc được API key đã lưu.".into()),
    };
    let mut bytes = Vec::new();
    file.take(MAX_BLOB + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Không đọc được API key đã lưu.")?;
    if bytes.len() as u64 > MAX_BLOB || bytes.is_empty() {
        return Err("Tệp API key không hợp lệ. Hãy nhập lại key.".into());
    }
    let data = protect(&bytes, true)?;
    let profile = if let Ok(profile) = serde_json::from_slice::<Profile>(&data) {
        let base_url = normalize_url(&profile.base_url)?;
        let model = model_name(&profile.model, &base_url)?;
        Profile {
            key: profile.key,
            base_url,
            model,
        }
    } else {
        Profile {
            key: String::from_utf8(data).unwrap_or_default(),
            base_url: BASE_URL.into(),
            model: String::new(),
        }
    };
    if !valid_key(&profile.key) {
        return Err("API key đã lưu không hợp lệ. Hãy nhập lại key.".into());
    }
    Ok(Some(profile))
}

pub(crate) fn encrypt_secret(bytes: &[u8]) -> R<Vec<u8>> {
    protect(bytes, false)
}

pub(crate) fn decrypt_secret(bytes: &[u8]) -> R<Vec<u8>> {
    protect(bytes, true)
}

#[cfg(windows)]
fn protect(bytes: &[u8], decrypt: bool) -> R<Vec<u8>> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::Cryptography::{
            CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
        },
    };
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    // DPAPI uses the current Windows user unless CRYPTPROTECT_LOCAL_MACHINE is set.
    let ok = unsafe {
        if decrypt {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }
    };
    if ok == 0 {
        return Err(if decrypt {
            "Windows không mở được API key đã lưu. Hãy nhập lại key."
        } else {
            "Windows không mã hóa được API key."
        }
        .into());
    }
    if output.pbData.is_null() {
        return Err("Windows không trả dữ liệu API key.".into());
    }
    unsafe {
        let data = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(output.pbData.cast());
        Ok(data)
    }
}

#[cfg(not(windows))]
fn protect(_: &[u8], _: bool) -> R<Vec<u8>> {
    Err("Lưu API key hiện yêu cầu Windows.".into())
}
