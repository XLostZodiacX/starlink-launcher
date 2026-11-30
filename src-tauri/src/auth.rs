// Microsoft -> Xbox Live -> XSTS -> Minecraft login, same flow and client id msmc used.
use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::Path;

pub const CLIENT_ID: &str = "00000000402b5328";
pub const REDIRECT: &str = "https://login.live.com/oauth20_desktop.srf";
const SCOPE: &str = "service::user.auth.xboxlive.com::MBI_SSL";

pub fn login_url() -> String {
    format!(
        "https://login.live.com/oauth20_authorize.srf?client_id={CLIENT_ID}&response_type=code&scope={SCOPE}&redirect_uri={REDIRECT}&prompt=select_account"
    )
}

/// Field names match the old msmc account.json, so existing players stay signed in.
#[derive(Serialize, Deserialize, Clone)]
pub struct Account {
    pub access_token: String,
    pub refresh_token: String,
    pub uuid: String,
    pub name: String,
    pub meta: Meta,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Meta {
    pub access_token_expires_in: i64,
    #[serde(default)]
    pub demo: bool,
}

impl Account {
    /// What the UI gets: no tokens.
    pub fn public(&self) -> Value {
        json!({ "name": self.name, "uuid": self.uuid, "meta": self.meta })
    }
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64
}

pub async fn from_code(c: &reqwest::Client, code: &str) -> Result<Account> {
    finish(c, ms_token(c, &[("code", code), ("grant_type", "authorization_code")]).await?).await
}

pub async fn refresh(c: &reqwest::Client, acc: &Account) -> Result<Account> {
    finish(c, ms_token(c, &[("refresh_token", &acc.refresh_token), ("grant_type", "refresh_token")]).await?).await
}

async fn ms_token(c: &reqwest::Client, extra: &[(&str, &str)]) -> Result<(String, String)> {
    let mut form = vec![("client_id", CLIENT_ID), ("redirect_uri", REDIRECT), ("scope", SCOPE)];
    form.extend_from_slice(extra);
    let v: Value = c.post("https://login.live.com/oauth20_token.srf").form(&form).send().await?.json().await?;
    let at = v["access_token"].as_str().ok_or_else(|| anyhow!("Microsoft: {}", v["error_description"]))?;
    Ok((at.into(), v["refresh_token"].as_str().unwrap_or_default().into()))
}

async fn post(c: &reqwest::Client, url: &str, body: Value) -> Result<Value> {
    let res = c.post(url).header("Accept", "application/json").json(&body).send().await?;
    let status = res.status();
    let v: Value = res.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        let hint = match v["XErr"].as_u64() {
            Some(2148916233) => "บัญชีนี้ยังไม่มีบัญชี Xbox กรุณาเข้า minecraft.net ด้วยบัญชีนี้ก่อน",
            Some(2148916238) => "บัญชีเด็ก ต้องให้ผู้ปกครองเพิ่มเข้า Family ก่อน",
            _ => "",
        };
        bail!("{url} -> {status} {hint} {v}");
    }
    Ok(v)
}

async fn finish(c: &reqwest::Client, (ms, refresh_token): (String, String)) -> Result<Account> {
    let xbl = post(c, "https://user.auth.xboxlive.com/user/authenticate", json!({
        "Properties": { "AuthMethod": "RPS", "SiteName": "user.auth.xboxlive.com", "RpsTicket": ms },
        "RelyingParty": "http://auth.xboxlive.com", "TokenType": "JWT"
    })).await?;
    let xsts = post(c, "https://xsts.auth.xboxlive.com/xsts/authorize", json!({
        "Properties": { "SandboxId": "RETAIL", "UserTokens": [xbl["Token"]] },
        "RelyingParty": "rp://api.minecraftservices.com/", "TokenType": "JWT"
    })).await?;
    let uhs = xsts["DisplayClaims"]["xui"][0]["uhs"].as_str().context("no uhs")?;
    let token = xsts["Token"].as_str().context("no xsts token")?;
    let mc = post(c, "https://api.minecraftservices.com/authentication/login_with_xbox", json!({
        "identityToken": format!("XBL3.0 x={uhs};{token}")
    })).await?;
    let access_token = mc["access_token"].as_str().context("no minecraft token")?.to_string();

    let res = c.get("https://api.minecraftservices.com/minecraft/profile").bearer_auth(&access_token).send().await?;
    if res.status() == 404 {
        bail!("บัญชีนี้ยังไม่ได้ซื้อ Minecraft Java Edition");
    }
    let profile: Value = res.error_for_status()?.json().await?;
    Ok(Account {
        access_token,
        refresh_token,
        uuid: profile["id"].as_str().context("no uuid")?.into(),
        name: profile["name"].as_str().context("no name")?.into(),
        meta: Meta { access_token_expires_in: now() + mc["expires_in"].as_i64().unwrap_or(86400), demo: false },
    })
}

// ---- storage: DPAPI-encrypted so other Windows users / copied files can't reuse the tokens ----

pub fn load(data_dir: &Path) -> Option<Account> {
    if let Ok(enc) = std::fs::read(data_dir.join("account.dat")) {
        return serde_json::from_slice(&dpapi(&enc, false)?).ok();
    }
    // one-time migration from the old launcher's plaintext file
    let legacy = data_dir.join("account.json");
    let acc: Account = serde_json::from_slice(&std::fs::read(&legacy).ok()?).ok()?;
    if save(data_dir, &acc).is_ok() {
        let _ = std::fs::remove_file(legacy);
    }
    Some(acc)
}

pub fn save(data_dir: &Path, acc: &Account) -> Result<()> {
    let enc = dpapi(&serde_json::to_vec(acc)?, true).context("encrypt failed")?;
    let p = data_dir.join("account.dat");
    std::fs::write(&p, enc)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

pub fn clear(data_dir: &Path) {
    let _ = std::fs::remove_file(data_dir.join("account.dat"));
    let _ = std::fs::remove_file(data_dir.join("account.json"));
}

// shortcut: on macOS the tokens are stored unencrypted, readable only by the user (0600); move to the Keychain if that's not enough
#[cfg(not(windows))]
fn dpapi(input: &[u8], _encrypt: bool) -> Option<Vec<u8>> {
    Some(input.to_vec())
}

#[cfg(windows)]
fn dpapi(input: &[u8], encrypt: bool) -> Option<Vec<u8>> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::*;
    let inb = CRYPT_INTEGER_BLOB { cbData: input.len() as u32, pbData: input.as_ptr() as *mut u8 };
    let mut out = CRYPT_INTEGER_BLOB { cbData: 0, pbData: std::ptr::null_mut() };
    let ok = unsafe {
        if encrypt {
            CryptProtectData(&inb, std::ptr::null(), std::ptr::null(), std::ptr::null(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        } else {
            CryptUnprotectData(&inb, std::ptr::null_mut(), std::ptr::null(), std::ptr::null(), std::ptr::null(), CRYPTPROTECT_UI_FORBIDDEN, &mut out)
        }
    };
    if ok == 0 {
        return None;
    }
    let v = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec() };
    unsafe { LocalFree(out.pbData as _) };
    Some(v)
}
