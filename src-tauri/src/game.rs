// Installs vanilla + Java + NeoForge + the modpack, then starts the game.
use crate::net::{self, Job};
use anyhow::{anyhow, bail, Context, Result};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    path::{Component, Path, PathBuf},
};
use tauri::{AppHandle, Emitter};

/// Player-owned files: sent on first install, never overwritten afterwards (keybinds, video settings, minimap...).
/// `*` matches anything, including `/`.
/// shortcut: hardcoded list, move it into the server's config.json if admins need to change it without a launcher update
const USER_FILES: &[&str] = &[
    "options.txt",
    "servers.dat",
    "config/*-client.*",
    "config/sodium-*",
    "config/iris*",
    "config/MouseTweaks.cfg",
    "config/bobby.conf",
    "config/freecam.json5",
    "config/immediatelyfast.json",
    "config/figura.json",
    "config/emotecraft*",
    "config/xaero*",
    "config/axiom/*",
    "config/glorycore_pins_*",
    "config/glorycore_waypoints_off",
    "config/glorycore_brew_skip_confirm",
];

/// Modpacks are installed only from these Ed25519-signed manifests (made by celestia-update/tools/Sign.java),
/// never from the API's verify list: the API is plain HTTP and its server could be hacked.
const SIGNED_MANIFESTS: &[(&str, &str)] = &[(
    "glory_academy_neo",
    "https://github.com/XLostZodiacX/celestia-modlist/releases/download/modlist/manifest.json",
)];
const MANIFEST_KEY: [u8; 32] = [
    0x72, 0x4b, 0x11, 0x85, 0x4d, 0xa0, 0x30, 0x69, 0x1a, 0x06, 0x9a, 0x9b, 0x76, 0x9b, 0x6b, 0xf4, 0x79, 0x9c, 0xa5, 0xd1, 0xff, 0xda, 0x88, 0x42,
    0x65, 0x9a, 0x6f, 0x0f, 0xf5, 0xde, 0x87, 0xb0,
];

/// Top-level instance entries a heavy repair keeps: things the server can't give back.
const KEEP_ON_WIPE: &[&str] = &["saves", "screenshots", "schematics", "options.txt"];

/// Mojang's names for this OS: (library rule os.name, java-runtime platform, java binary inside the runtime folder)
#[cfg(windows)]
const OS: (&str, &str, &str) = ("windows", "windows-x64", "bin/javaw.exe");
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
const OS: (&str, &str, &str) = ("osx", "mac-os-arm64", "jre.bundle/Contents/Home/bin/java");
#[cfg(all(target_os = "macos", not(target_arch = "aarch64")))]
const OS: (&str, &str, &str) = ("osx", "mac-os", "jre.bundle/Contents/Home/bin/java");
const CP_SEP: &str = if cfg!(windows) { ";" } else { ":" };

#[derive(Deserialize)]
pub struct Loader {
    pub mc_version: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub build: String,
    #[serde(default)]
    pub enable: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub instancename: String,
    pub loader: Loader,
    #[serde(default)]
    pub repair: bool,
    /// heavy repair: wipe the instance folder except KEEP_ON_WIPE; the UI sends it together with `repair`
    #[serde(default)]
    pub full_repair: bool,
    pub server_version: Value,
    #[serde(rename = "verifyURL")]
    pub verify_url: String,
}

pub struct Settings {
    pub ram_min: u64,
    pub ram_max: u64,
    pub width: u64,
    pub height: u64,
}

pub fn glob(pat: &str, s: &str) -> bool {
    match pat.split_once('*') {
        None => pat == s,
        Some((head, tail)) => {
            s.starts_with(head) && (0..=s.len() - head.len()).any(|i| s.is_char_boundary(head.len() + i) && glob(tail, &s[head.len() + i..]))
        }
    }
}

/// Server-supplied paths must stay inside the instance folder.
fn safe_rel(p: &str) -> Option<PathBuf> {
    let p = Path::new(p);
    p.components().all(|c| matches!(c, Component::Normal(_))).then(|| p.to_path_buf())
}

fn msg(app: &AppHandle, m: &str) {
    let _ = app.emit("update-message", m);
}

fn read_json(p: &Path) -> Result<Value> {
    Ok(serde_json::from_slice(&std::fs::read(p).with_context(|| p.display().to_string())?)?)
}

/// Mojang rules: allowed unless a matching rule says otherwise. Feature-gated rules never match (no features on).
fn allowed(rules: &Value) -> bool {
    let Some(rules) = rules.as_array() else { return true };
    let mut ok = false;
    for r in rules {
        if r.get("features").is_some() {
            continue;
        }
        let os = &r["os"];
        let name_ok = os["name"].as_str().map_or(true, |n| n == OS.0);
        let arch_ok = os["arch"].as_str().map_or(true, |a| a != "x86");
        if name_ok && arch_ok {
            ok = r["action"] == "allow";
        }
    }
    ok
}

fn maven_path(name: &str) -> Option<String> {
    let (coord, ext) = name.split_once('@').unwrap_or((name, "jar"));
    let parts: Vec<&str> = coord.split(':').collect();
    let (g, a, v) = (parts.first()?, parts.get(1)?, parts.get(2)?);
    let file = match parts.get(3) {
        Some(c) => format!("{a}-{v}-{c}.{ext}"),
        None => format!("{a}-{v}.{ext}"),
    };
    Some(format!("{}/{a}/{v}/{file}", g.replace('.', "/")))
}

fn lib_job(root: &Path, lib: &Value, verify: bool) -> Option<Job> {
    let art = &lib["downloads"]["artifact"];
    let url = art["url"].as_str().filter(|u| !u.is_empty())?; // empty url = generated by the NeoForge installer
    let path = art["path"].as_str().map(String::from).or_else(|| maven_path(lib["name"].as_str()?))?;
    Some(Job {
        url: url.into(),
        path: root.join("libraries").join(path),
        hash: art["sha1"].as_str().map(String::from),
        size: art["size"].as_u64().unwrap_or(0),
        verify,
    })
}

async fn vanilla_json(c: &reqwest::Client, root: &Path, id: &str) -> Result<Value> {
    let p = root.join("versions").join(id).join(format!("{id}.json"));
    if let Ok(v) = read_json(&p) {
        return Ok(v);
    }
    let manifest = net::get_json(c, "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json").await?;
    let url = manifest["versions"]
        .as_array()
        .and_then(|vs| vs.iter().find(|v| v["id"] == id))
        .and_then(|v| v["url"].as_str())
        .ok_or_else(|| anyhow!("ไม่พบ Minecraft เวอร์ชัน {id}"))?;
    let v = net::get_json(c, url).await?;
    std::fs::create_dir_all(p.parent().unwrap())?;
    std::fs::write(&p, serde_json::to_vec(&v)?)?;
    Ok(v)
}

async fn asset_jobs(c: &reqwest::Client, root: &Path, v: &Value) -> Result<Vec<Job>> {
    let id = v["assetIndex"]["id"].as_str().context("no assetIndex")?;
    let p = root.join("assets/indexes").join(format!("{id}.json"));
    let index = match read_json(&p) {
        Ok(i) => i,
        Err(_) => {
            let i = net::get_json(c, v["assetIndex"]["url"].as_str().context("no assetIndex url")?).await?;
            std::fs::create_dir_all(p.parent().unwrap())?;
            std::fs::write(&p, serde_json::to_vec(&i)?)?;
            i
        }
    };
    let objects = index["objects"].as_object().context("bad asset index")?;
    let mut seen = HashSet::new();
    Ok(objects
        .values()
        .filter_map(|o| {
            let h = o["hash"].as_str()?;
            seen.insert(h).then(|| Job {
                url: format!("https://resources.download.minecraft.net/{}/{h}", &h[..2]),
                path: root.join("assets/objects").join(&h[..2]).join(h),
                hash: Some(h.into()),
                size: o["size"].as_u64().unwrap_or(0),
                verify: false,
            })
        })
        .collect())
}

/// Mojang's own Java build for this version, under runtime/<component>. Returns that folder.
async fn java_jobs(c: &reqwest::Client, root: &Path, v: &Value, repair: bool, jobs: &mut Vec<Job>) -> Result<PathBuf> {
    let comp = v["javaVersion"]["component"].as_str().unwrap_or("java-runtime-delta");
    let dir = root.join("runtime").join(comp);
    // repair re-hashes Java too: a damaged runtime crashes the NeoForge installer (0xc0000409)
    // ".ok2": runtimes marked ".ok" by <=2.0.3 may hold swapped files (the .part collision), so re-hash them once
    if !repair && dir.join(".ok2").exists() && dir.join(OS.2).exists() {
        return Ok(dir);
    }
    let all = net::get_json(c, "https://piston-meta.mojang.com/v1/products/java-runtime/2ec0cc96c44e5a76b9c8b7c39df7210883d12871/all.json").await?;
    let url = all[OS.1][comp][0]["manifest"]["url"].as_str().ok_or_else(|| anyhow!("ไม่พบ Java {comp}"))?;
    let files = net::get_json(c, url).await?;
    for (p, f) in files["files"].as_object().context("bad java manifest")? {
        if f["type"] != "file" {
            continue;
        }
        let raw = &f["downloads"]["raw"];
        jobs.push(Job {
            url: raw["url"].as_str().context("java url")?.into(),
            path: dir.join(p),
            hash: raw["sha1"].as_str().map(String::from),
            size: raw["size"].as_u64().unwrap_or(0),
            verify: true, // only runs until the marker is written, and a swapped dll can have the right size
        });
    }
    Ok(dir)
}

/// Downloads land as 0644 on macOS; the runtime's programs need the executable bit back.
#[cfg(unix)]
fn mark_executable(runtime: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let bin = runtime.join(OS.2);
    let bin_dir = bin.parent().unwrap();
    let files = std::fs::read_dir(bin_dir).into_iter().flatten().flatten().map(|e| e.path());
    for p in files.chain([bin_dir.join("../lib/jspawnhelper")]) {
        let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755));
    }
}

fn verify_manifest(body: &Value, key: &[u8; 32]) -> Result<Vec<Value>> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let data = STANDARD.decode(body["data"].as_str().context("no data")?)?;
    let sig = ed25519_dalek::Signature::from_slice(&STANDARD.decode(body["sig"].as_str().context("no sig")?)?)?;
    ed25519_dalek::VerifyingKey::from_bytes(key)?.verify_strict(&data, &sig).map_err(|_| anyhow!("ลายเซ็นรายการไฟล์ modpack ไม่ถูกต้อง"))?;
    let v: Value = serde_json::from_slice(&data)?;
    Ok(v["files"].as_array().context("no files")?.clone())
}

#[test]
fn manifest_signature_is_checked() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use ed25519_dalek::{Signer, SigningKey};
    let sk = SigningKey::from_bytes(&[7; 32]);
    let data = br#"{"files":[{"path":"mods/a.jar"}]}"#;
    let body = |d: &[u8]| serde_json::json!({ "data": STANDARD.encode(d), "sig": STANDARD.encode(sk.sign(data).to_bytes()) });
    let key = sk.verifying_key().to_bytes();
    assert_eq!(verify_manifest(&body(data), &key).unwrap().len(), 1);
    assert!(verify_manifest(&body(br#"{"files":[{"path":"mods/evil.jar"}]}"#), &key).is_err());
    assert!(verify_manifest(&body(data), &MANIFEST_KEY).is_err());
}

/// The modpack from its signed manifest. Returns the set of mod file paths the server wants.
async fn pack_jobs(c: &reqwest::Client, instance: &str, game_dir: &Path, jobs: &mut Vec<Job>) -> Result<HashSet<PathBuf>> {
    let url = SIGNED_MANIFESTS.iter().find(|(n, _)| *n == instance).map(|(_, u)| *u).with_context(|| format!("modpack {instance} ไม่มีรายการไฟล์ที่เซ็นไว้"))?;
    let body = net::get_json(c, url).await.context("โหลดรายการไฟล์ modpack ไม่ได้")?;
    let list = verify_manifest(&body, &MANIFEST_KEY)?;
    let mut wanted = HashSet::new();
    for f in &list {
        let rel = f["path"].as_str().unwrap_or_default();
        let Some(relp) = safe_rel(rel) else { continue };
        let dest = game_dir.join(&relp);
        wanted.insert(dest.clone());
        if USER_FILES.iter().any(|p| glob(p, rel)) && dest.exists() {
            continue;
        }
        jobs.push(Job {
            url: f["url"].as_str().context("modpack url")?.into(),
            path: dest,
            hash: Some(f["sha256"].as_str().context("modpack sha256")?.into()),
            size: f["size"].as_u64().unwrap_or(0),
            verify: true, // players and other launchers touch these, size alone isn't enough
        });
    }
    Ok(wanted)
}

/// Mods the server no longer ships would load anyway and crash the game.
/// Repair also clears non-jar leftovers (.disabled, junk) the server didn't send.
fn remove_stale_mods(game_dir: &Path, wanted: &HashSet<PathBuf>, repair: bool) {
    let Ok(rd) = std::fs::read_dir(game_dir.join("mods")) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_file() && (repair || p.extension().is_some_and(|x| x == "jar")) && !wanted.contains(&p) {
            let _ = std::fs::remove_file(p);
        }
    }
}

async fn install_neoforge(app: &AppHandle, c: &reqwest::Client, root: &Path, java: &Path, build: &str, log: &Path) -> Result<String> {
    let id = format!("neoforge-{build}");
    if root.join("versions").join(&id).join(format!("{id}.json")).exists() {
        return Ok(id);
    }
    let installer = root.join("cache").join(format!("neoforge-{build}-installer.jar"));
    let url = format!("https://maven.neoforged.net/releases/net/neoforged/neoforge/{build}/neoforge-{build}-installer.jar");
    net::download_all(app, c, "กำลังโหลด NeoForge", vec![Job { url, path: installer.clone(), hash: None, size: 0, verify: false }]).await?;

    let profiles = root.join("launcher_profiles.json"); // the installer refuses to run without one
    if !profiles.exists() {
        std::fs::write(&profiles, r#"{"profiles":{}}"#)?;
    }
    msg(app, "กำลังติดตั้ง NeoForge (ครั้งแรกใช้เวลา 1-2 นาที)");
    let _ = app.emit("update-progress", "100");
    let out = std::fs::OpenOptions::new().create(true).append(true).open(log)?;
    let mut cmd = tokio::process::Command::new(java);
    cmd.arg("-jar").arg(&installer).arg("--install-client").arg(root).current_dir(root).stdout(out.try_clone()?).stderr(out);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let status = cmd.status().await?;
    if !status.success() || !root.join("versions").join(&id).join(format!("{id}.json")).exists() {
        bail!("ติดตั้ง NeoForge ไม่สำเร็จ ({status})");
    }
    Ok(id)
}

/// Placeholder substitution for ${name} in Mojang argument strings.
fn subst(s: &str, vars: &HashMap<&str, String>) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find("${") {
        out.push_str(&rest[..i]);
        match rest[i..].find('}') {
            Some(j) => {
                let key = &rest[i + 2..i + j];
                match vars.get(key) {
                    Some(v) => out.push_str(v),
                    None => out.push_str(&rest[i..=i + j]),
                }
                rest = &rest[i + j + 1..];
            }
            None => {
                out.push_str(&rest[i..]);
                rest = "";
            }
        }
    }
    out + rest
}

fn expand(args: &Value, vars: &HashMap<&str, String>, out: &mut Vec<String>) {
    for a in args.as_array().into_iter().flatten() {
        if let Some(s) = a.as_str() {
            out.push(subst(s, vars));
        } else if allowed(&a["rules"]) {
            match &a["value"] {
                Value::String(s) => out.push(subst(s, vars)),
                Value::Array(vs) => out.extend(vs.iter().filter_map(|v| v.as_str()).map(|s| subst(s, vars))),
                _ => {}
            }
        }
    }
}

pub struct Prepared {
    pub java: PathBuf,
    pub args: Vec<String>,
    pub game_dir: PathBuf,
}

pub struct Player {
    pub name: String,
    pub uuid: String,
    pub token: String,
}

pub async fn prepare(app: &AppHandle, root: &Path, req: &Request, player: &Player, s: &Settings, log: &Path) -> Result<Prepared> {
    if req.instancename.is_empty() || !req.instancename.chars().all(|ch| ch.is_ascii_alphanumeric() || "_-.".contains(ch)) || req.instancename.starts_with('.') {
        bail!("ชื่อ instance ไม่ถูกต้อง");
    }
    let c = net::client();
    let game_dir = root.join("instances").join(&req.instancename);
    let mcv = &req.loader.mc_version;
    let neo = req.loader.enable && !req.loader.kind.is_empty() && req.loader.kind != "vanilla";
    if neo && req.loader.kind != "neoforge" {
        bail!("ยังไม่รองรับ loader: {}", req.loader.kind);
    }

    if req.full_repair {
        msg(app, "กำลังล้างไฟล์ instance เก่า...");
        if let Ok(rd) = std::fs::read_dir(&game_dir) {
            for e in rd.flatten() {
                if KEEP_ON_WIPE.iter().any(|k| e.file_name() == *k) {
                    continue;
                }
                let p = e.path();
                let r = if p.is_dir() { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
                r.with_context(|| format!("ลบไม่ได้ (ปิดเกมก่อน): {}", p.display()))?;
            }
        }
    }
    if req.repair {
        msg(app, "กำลังล้างไฟล์ loader เก่า...");
        let _ = std::fs::remove_dir_all(root.join("versions").join(format!("neoforge-{}", req.loader.build)));
        let _ = std::fs::remove_dir_all(root.join("libraries/net/neoforged/neoforge"));
        let _ = std::fs::remove_dir_all(root.join("libraries/net/minecraft/client"));
        let _ = std::fs::remove_file(root.join("runtime").join("java-runtime-delta/.ok"));
    }

    msg(app, "กำลังเตรียมไฟล์...");
    let vanilla = vanilla_json(&c, root, mcv).await?;
    let client_jar = root.join("versions").join(mcv).join(format!("{mcv}.jar"));

    let mut jobs = Vec::new();
    let runtime = java_jobs(&c, root, &vanilla, req.repair, &mut jobs).await?;
    let java = runtime.join(OS.2);
    let java_jobs_count = jobs.len();
    jobs.push(Job {
        url: vanilla["downloads"]["client"]["url"].as_str().context("no client url")?.into(),
        path: client_jar.clone(),
        hash: vanilla["downloads"]["client"]["sha1"].as_str().map(String::from),
        size: vanilla["downloads"]["client"]["size"].as_u64().unwrap_or(0),
        verify: req.repair,
    });
    for lib in vanilla["libraries"].as_array().into_iter().flatten() {
        if allowed(&lib["rules"]) {
            jobs.extend(lib_job(root, lib, req.repair));
        }
    }
    jobs.extend(asset_jobs(&c, root, &vanilla).await?);
    let wanted = pack_jobs(&c, &req.instancename, &game_dir, &mut jobs).await?;
    if req.repair {
        jobs.iter_mut().for_each(|j| j.verify = true);
    }
    net::download_all(app, &c, "กำลังตรวจสอบไฟล์", jobs).await?;
    #[cfg(unix)]
    mark_executable(&runtime);
    if java_jobs_count > 0 {
        let _ = std::fs::write(runtime.join(".ok2"), "");
    }
    remove_stale_mods(&game_dir, &wanted, req.repair);
    if neo && req.loader.build.starts_with("21.1.") {
        // stops NeoForge 1.21.1 from running mod setup twice (random creativecore/xaero crashes), see loadfix/
        let _ = std::fs::write(game_dir.join("mods").join("starlink-loadfix.jar"), include_bytes!("../../loadfix/starlink-loadfix.jar"));
    }

    // merge loader profile on top of vanilla
    let (version_name, main_class, libs, jvm, game) = if neo {
        let id = install_neoforge(app, &c, root, &java, &req.loader.build, log).await?;
        let child = read_json(&root.join("versions").join(&id).join(format!("{id}.json")))?;
        let missing: Vec<Job> = child["libraries"].as_array().into_iter().flatten().filter_map(|l| lib_job(root, l, req.repair)).collect();
        net::download_all(app, &c, "กำลังตรวจสอบ NeoForge", missing).await?;
        let mut libs: Vec<Value> = child["libraries"].as_array().cloned().unwrap_or_default();
        libs.extend(vanilla["libraries"].as_array().cloned().unwrap_or_default());
        let cat = |k: &str| {
            let mut a = vanilla["arguments"][k].as_array().cloned().unwrap_or_default();
            a.extend(child["arguments"][k].as_array().cloned().unwrap_or_default());
            Value::Array(a)
        };
        let main = child["mainClass"].as_str().context("no mainClass")?.to_string();
        (id, main, libs, cat("jvm"), cat("game"))
    } else {
        let libs = vanilla["libraries"].as_array().cloned().unwrap_or_default();
        let main = vanilla["mainClass"].as_str().context("no mainClass")?.to_string();
        (mcv.clone(), main, libs, vanilla["arguments"]["jvm"].clone(), vanilla["arguments"]["game"].clone())
    };

    // classpath: first occurrence of group:artifact[:classifier] wins (loader before vanilla)
    let mut seen = HashSet::new();
    let mut cp = Vec::new();
    for lib in &libs {
        if !allowed(&lib["rules"]) {
            continue;
        }
        let Some(name) = lib["name"].as_str() else { continue };
        let parts: Vec<&str> = name.split(':').collect();
        let key = format!("{}:{}:{}", parts.first().unwrap_or(&""), parts.get(1).unwrap_or(&""), parts.get(3).unwrap_or(&""));
        if !seen.insert(key) {
            continue;
        }
        let path = lib["downloads"]["artifact"]["path"].as_str().map(String::from).or_else(|| maven_path(name));
        if let Some(p) = path {
            cp.push(root.join("libraries").join(p).display().to_string());
        }
    }
    if !neo {
        // NeoForge loads its own patched client from libraries; the vanilla jar too would clash on module packages
        cp.push(client_jar.display().to_string());
    }

    let natives = root.join("versions").join(mcv).join("natives");
    std::fs::create_dir_all(&natives)?;
    std::fs::create_dir_all(&game_dir)?;
    let vars: HashMap<&str, String> = HashMap::from([
        ("natives_directory", natives.display().to_string()),
        ("launcher_name", "starlink".into()),
        ("launcher_version", env!("CARGO_PKG_VERSION").into()),
        ("classpath", cp.join(CP_SEP)),
        ("classpath_separator", CP_SEP.into()),
        ("library_directory", root.join("libraries").display().to_string()),
        ("version_name", version_name.clone()),
        ("auth_player_name", player.name.clone()),
        ("game_directory", game_dir.display().to_string()),
        ("assets_root", root.join("assets").display().to_string()),
        ("assets_index_name", vanilla["assetIndex"]["id"].as_str().unwrap_or_default().into()),
        ("auth_uuid", player.uuid.clone()),
        ("auth_access_token", player.token.clone()),
        ("clientid", String::new()),
        ("auth_xuid", String::new()),
        ("user_type", "msa".into()),
        ("version_type", "release".into()),
    ]);

    let mut args = vec![
        format!("-Xms{}G", s.ram_min),
        format!("-Xmx{}G", s.ram_max),
        // Mojang launcher defaults: G1 with short pauses, the main fix for stutter on big modpacks
        "-XX:+UnlockExperimentalVMOptions".into(),
        "-XX:+UseG1GC".into(),
        "-XX:G1NewSizePercent=20".into(),
        "-XX:G1ReservePercent=20".into(),
        "-XX:MaxGCPauseMillis=50".into(),
        "-XX:G1HeapRegionSize=32M".into(),
    ];
    expand(&jvm, &vars, &mut args);
    args.push(main_class);
    expand(&game, &vars, &mut args);
    args.extend(["--width".into(), s.width.to_string(), "--height".into(), s.height.to_string()]);
    Ok(Prepared { java, args, game_dir })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_file_patterns() {
        let hit = |p: &str| USER_FILES.iter().any(|g| glob(g, p));
        assert!(hit("options.txt"));
        assert!(hit("config/keybindatlas-client.toml"));
        assert!(hit("config/sodium-extra-options.json"));
        assert!(hit("config/xaero/minimap.txt"));
        assert!(hit("config/starlinkutil-client.properties"));
        assert!(!hit("config/neoforge-common.toml"));
        assert!(!hit("mods/sodium-1.0.jar"));
    }

    #[test]
    fn paths_and_subst() {
        assert!(safe_rel("mods/a.jar").is_some());
        assert!(safe_rel("../evil.jar").is_none());
        assert!(safe_rel("C:/Windows/x").is_none());
        let vars = HashMap::from([("a", "1".to_string())]);
        assert_eq!(subst("-x=${a};${b}", &vars), "-x=1;${b}");
        assert_eq!(maven_path("net.neoforged:neoforge:21.1.1:client").unwrap(), "net/neoforged/neoforge/21.1.1/neoforge-21.1.1-client.jar");
    }
}
