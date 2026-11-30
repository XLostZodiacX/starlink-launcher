#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod auth;
mod crash;
mod game;
mod net;

use serde_json::{json, Value};
use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering::SeqCst},
        Mutex,
    },
};
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

struct Shared {
    root: PathBuf,
    account: Mutex<Option<auth::Account>>,
    running: AtomicBool,
    api: Mutex<Option<String>>, // launcher API origin, e.g. http://host:6600
}

impl Shared {
    fn data(&self) -> PathBuf {
        self.root.join("data")
    }
    fn log(&self) -> PathBuf {
        self.root.join("logs/launch.log")
    }
}

fn write_log(p: &Path, text: &str) {
    let _ = std::fs::create_dir_all(p.parent().unwrap());
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
        let _ = f.write_all(text.as_bytes());
    }
}

fn read_json(p: &Path) -> Value {
    std::fs::read(p).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(json!({}))
}

#[cfg(not(windows))]
fn total_mem() -> u64 {
    let out = std::process::Command::new("sysctl").args(["-n", "hw.memsize"]).output();
    out.ok().and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse().ok()).unwrap_or(8 << 30)
}

#[cfg(windows)]
fn total_mem() -> u64 {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    unsafe { GlobalMemoryStatusEx(&mut m) };
    m.ullTotalPhys
}

fn load_config(st: &Shared) -> Value {
    let mut c = read_json(&st.data().join("config.json"));
    if c["ram"]["max"].as_u64().is_none() {
        // big modpack: 6G when the PC can spare it
        let max = if total_mem() >= 12 << 30 { 6 } else { 4 };
        c = json!({ "ram": { "min": 2, "max": max }, "screen": { "width": 1280, "height": 720 } });
    }
    c
}

async fn show_error(app: &AppHandle, title: &str, text: String) {
    let app = app.clone();
    let title = title.to_string();
    let _ = tokio::task::spawn_blocking(move || {
        app.dialog().message(text).title(title).kind(MessageDialogKind::Error).blocking_show();
    })
    .await;
}

#[tauri::command]
async fn ipc(app: AppHandle, channel: String, arg: Value) -> Result<(), String> {
    let st = app.state::<Shared>();
    match channel.as_str() {
        "get-version" => app.emit("resp-version", read_json(&st.data().join("version.json"))).map_err(|e| e.to_string())?,
        "get-config" => {
            let c = load_config(&st);
            app.emit("config-loaded", json!({ "ram": c["ram"], "screen": c["screen"] })).map_err(|e| e.to_string())?;
        }
        "set-config" => {
            let n = |v: &Value, d: u64| v.as_u64().unwrap_or(d);
            let min = n(&arg["ram"]["min"], 2).max(2);
            let max = n(&arg["ram"]["max"], 4).max(4).max(min);
            let c = json!({
                "ram": { "min": min, "max": max },
                "screen": { "width": n(&arg["screen"]["width"], 1280), "height": n(&arg["screen"]["height"], 720) }
            });
            let _ = std::fs::write(st.data().join("config.json"), serde_json::to_vec_pretty(&c).unwrap());
        }
        "login" => login(&app, arg.as_str() == Some("manual")).await,
        "logout" => {
            auth::clear(&st.data());
            *st.account.lock().unwrap() = None; // otherwise the old account can still launch
            let _ = app.emit("logout-success", ());
        }
        "exit" => app.exit(0),
        "minimize" => {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.minimize();
            }
        }
        "launch" => {
            let raw = arg.as_str().unwrap_or_default().to_string();
            if st.running.swap(true, SeqCst) {
                return Ok(());
            }
            let app2 = app.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(e) = launch(&app2, &raw).await {
                    launch_failed(&app2, format!("{e:#}")).await;
                }
                app2.state::<Shared>().running.store(false, SeqCst);
            });
        }
        _ => return Err(format!("unknown channel {channel}")),
    }
    Ok(())
}

async fn login(app: &AppHandle, manual: bool) {
    let st = app.state::<Shared>();
    let c = net::client();
    if !manual {
        let Some(saved) = auth::load(&st.data()) else { return };
        match auth::refresh(&c, &saved).await {
            Ok(acc) => signed_in(app, acc),
            Err(e) => {
                // keep the saved token: a network blip shouldn't log the player out for good
                write_log(&st.log(), &format!("[login] refresh failed: {e:#}\n"));
                let _ = app.emit("logout-success", ());
            }
        }
        return;
    }

    let (tx, rx) = tokio::sync::oneshot::channel::<Option<String>>();
    let tx = std::sync::Arc::new(Mutex::new(Some(tx)));
    let (tx_nav, tx_close) = (tx.clone(), tx.clone());
    let url = auth::login_url().parse().unwrap();
    let win = WebviewWindowBuilder::new(app, "login", WebviewUrl::External(url))
        .title("เข้าสู่ระบบ Microsoft")
        .inner_size(500.0, 650.0)
        .center()
        .data_directory(st.root.join("cache/login-webview")) // keep the game launcher's webview profile separate
        .on_navigation(move |u| {
            if !u.as_str().starts_with(auth::REDIRECT) {
                return true;
            }
            let code = u.query_pairs().find(|(k, _)| k == "code").map(|(_, v)| v.into_owned());
            if let Some(tx) = tx_nav.lock().unwrap().take() {
                let _ = tx.send(code);
            }
            false
        })
        .build();
    let win = match win {
        Ok(w) => w,
        Err(e) => {
            let _ = app.emit("logout-success", ());
            return show_error(app, "ผิดพลาด", format!("เปิดหน้าล็อกอินไม่ได้\n\n{e}")).await;
        }
    };
    win.on_window_event(move |e| {
        if matches!(e, tauri::WindowEvent::Destroyed) {
            if let Some(tx) = tx_close.lock().unwrap().take() {
                let _ = tx.send(None);
            }
        }
    });

    let code = rx.await.ok().flatten();
    let _ = win.close();
    let Some(code) = code else {
        let _ = app.emit("logout-success", ());
        return;
    };
    match auth::from_code(&c, &code).await {
        Ok(acc) => signed_in(app, acc),
        Err(e) => {
            let _ = app.emit("logout-success", ());
            show_error(app, "ผิดพลาด", format!("ไม่สามารถเข้าสู่ระบบได้ กรุณาลองอีกครั้ง\n\n{e:#}")).await;
        }
    }
}

fn signed_in(app: &AppHandle, acc: auth::Account) {
    let st = app.state::<Shared>();
    if let Err(e) = auth::save(&st.data(), &acc) {
        write_log(&st.log(), &format!("[login] save failed: {e:#}\n"));
    }
    let _ = app.emit("login-success", acc.public());
    *st.account.lock().unwrap() = Some(acc);
}

async fn launch(app: &AppHandle, raw: &str) -> anyhow::Result<()> {
    let st = app.state::<Shared>();
    let player = {
        let acc = st.account.lock().unwrap().clone();
        match acc {
            Some(a) => game::Player { name: a.name, uuid: a.uuid, token: a.access_token },
            // dev builds only: STARLINK_OFFLINE=<name> launches without a Microsoft account, for testing installs
            None if cfg!(debug_assertions) && std::env::var("STARLINK_OFFLINE").is_ok() => game::Player {
                name: std::env::var("STARLINK_OFFLINE").unwrap(),
                uuid: "00000000000000000000000000000000".into(),
                token: "0".into(),
            },
            None => {
                let _ = app.emit("state", "idle");
                show_error(app, "ผิดพลาด", "กรุณาเข้าสู่ระบบ Microsoft ก่อนเข้าเกม".into()).await;
                return Ok(());
            }
        }
    };
    let req: game::Request = serde_json::from_str(raw)?;
    *st.api.lock().unwrap() = reqwest::Url::parse(&req.verify_url).ok().map(|u| u.origin().ascii_serialization());
    let _ = app.emit("state", "running");

    let log = st.log();
    let _ = std::fs::remove_file(&log);
    write_log(&log, &format!("===== {} {} {} {} =====\n", env!("CARGO_PKG_VERSION"), req.instancename, req.loader.kind, req.loader.build));

    let c = load_config(&st);
    let settings = game::Settings {
        ram_min: c["ram"]["min"].as_u64().unwrap_or(2),
        ram_max: c["ram"]["max"].as_u64().unwrap_or(4),
        width: c["screen"]["width"].as_u64().unwrap_or(1280),
        height: c["screen"]["height"].as_u64().unwrap_or(720),
    };
    let p = game::prepare(app, &st.root, &req, &player, &settings, &log).await?;

    // install succeeded: remember the version the UI shows
    let mut versions = read_json(&st.data().join("version.json"));
    versions[&req.instancename] = req.server_version.clone();
    let _ = std::fs::write(st.data().join("version.json"), versions.to_string());

    // the log gets sent to admins: never write the access token into it
    write_log(&log, &format!("[launch] {} {}\n", p.java.display(), p.args.join(" ").replace(&format!(" {} ", player.token), " *** ")));
    let _ = app.emit("update-message", "กำลังเปิดเกม...");
    // game output goes straight to the file: the launcher never sits between the game and its log, so it can't stall it
    // hidden while playing so the launcher's webview doesn't compete with the game for the GPU
    let win = app.get_webview_window("main");
    if let Some(w) = &win {
        let _ = w.hide();
    }
    let mut retried = false;
    let status = loop {
        let start = std::fs::metadata(&log).map(|m| m.len() as usize).unwrap_or(0);
        let out = std::fs::OpenOptions::new().create(true).append(true).open(&log)?;
        let status = tokio::process::Command::new(&p.java)
            .args(&p.args)
            .current_dir(&p.game_dir)
            .stdout(out.try_clone()?)
            .stderr(out)
            .spawn()?
            .wait()
            .await?;
        let bytes = std::fs::read(&log).unwrap_or_default();
        let run = String::from_utf8_lossy(bytes.get(start..).unwrap_or_default());
        #[cfg(windows)]
        if status.code().is_some_and(|c| c < 0) {
            write_log(&log, &faulting_module().await);
        }
        if retried || status.success() || !load_race(&run, status.code()) {
            break status;
        }
        retried = true;
        write_log(&log, &format!("\n[exit] {status}\n[retry] crashed while loading mods (random, see load_race): launching again\n"));
    };
    if let Some(w) = &win {
        let _ = w.show();
        let _ = w.set_focus();
    }
    let _ = app.emit("state", "idle");

    write_log(&log, &format!("\n[exit] {status}\n"));
    let text = String::from_utf8_lossy(&std::fs::read(&log).unwrap_or_default()).into_owned();
    // quitting from the menu exits 0; anything else is a crash
    if !status.success() || text.contains("Game crashed!") || text.contains("Crash report saved") {
        anyhow::bail!("เกมปิดตัวเองผิดปกติ ({status}) ดูรายละเอียดใน {}", log.display());
    }
    Ok(())
}

/// Native crashes (0xc0000374, 0xc0000005) leave no Java stack trace; Windows Error Reporting
/// still records which dll crashed (event 1000), which tells a GPU driver from a mod's native code.
#[cfg(windows)]
async fn faulting_module() -> String {
    tokio::time::sleep(std::time::Duration::from_secs(3)).await; // WER writes the event shortly after exit
    let out = tokio::process::Command::new("wevtutil")
        .args(["qe", "Application", "/q:*[System[(EventID=1000)]]", "/c:3", "/rd:true", "/f:text"])
        .creation_flags(0x0800_0000)
        .output()
        .await;
    let text = out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default();
    let event = text.split("Event[").find(|e| e.contains("javaw.exe")).unwrap_or_default();
    // only the crash lines: the event also names the Windows user and SID, and this log is sent to admins
    let keep = ["Date:", "Faulting module name:", "Exception code:", "Faulting module path:"];
    let lines: Vec<&str> = event.lines().map(str::trim).filter(|l| keep.iter().any(|k| l.starts_with(k))).collect();
    format!("\n[windows-event] {}\n", if lines.is_empty() { "not found".into() } else { lines.join(" | ") })
}

/// Mods that race each other during setup (it runs on Minecraft's worker threads) crash at random
/// and load fine on the next try. True when this run died that way before reaching the menu.
fn load_race(run: &str, code: Option<i32>) -> bool {
    // NeoForge reports setup failures only after the resource reload, i.e. after "Sound engine started"
    let (loaded, joined) = (run.contains("Sound engine started"), run.contains("Connecting to"));
    const RACES: &[&str] = &[
        "Key already registered",
        "duplicate packet channel",
        "ModList.get()\" is null",
        "not found in ModList",
        "FMLCommonSetupEvent event",
        "FMLClientSetupEvent event",
    ];
    // Windows reports native crashes (0xc0000374, 0xc0000005...) as negative codes, unix as a signal (None)
    let native = code.map_or(true, |c| c < 0);
    !joined && (RACES.iter().any(|m| run.contains(m)) || (native && !loaded))
}

#[test]
fn load_race_detection() {
    let setup = "[Worker-Main-8/INFO] Loading XaeroLib common 1/2!\n";
    assert!(load_race(&format!("{setup}RuntimeException: Key already registered creativecore"), Some(-1)));
    assert!(load_race(&format!("{setup}duplicate packet channel used: xaeroworldmap:main"), Some(1)));
    assert!(load_race(setup, Some(0xc0000374u32 as i32)));
    assert!(load_race(setup, None));
    // real order (ERR-FAC491): sound starts, then the setup failure is reported
    assert!(load_race("Sound engine started\nduplicate packet channel used: xaerolib:main", Some(0xc0000409u32 as i32)));
    // crashes after loading, or ordinary failures, are not retried
    assert!(!load_race("Sound engine started\nlater 0xc0000374", Some(0xc0000374u32 as i32)));
    assert!(!load_race("Connecting to 1.2.3.4\nKey already registered", Some(-1)));
    assert!(!load_race("Could not reserve enough space for object heap", Some(1)));
}

async fn launch_failed(app: &AppHandle, error: String) {
    let st = app.state::<Shared>();
    let log = st.log();
    write_log(&log, &format!("\n[error] {error}\n"));
    let _ = app.emit("state", "idle");
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
    }

    let api = st.api.lock().unwrap().clone();
    let log_text = String::from_utf8_lossy(&std::fs::read(&log).unwrap_or_default()).into_owned();

    // crash assistant: rules live on the server so new advice needs no launcher release
    let mut hints = Vec::new();
    if let Some(api) = &api {
        let rules = tokio::time::timeout(std::time::Duration::from_secs(5), net::get_json(&net::client(), &format!("{api}/launcher/crash_rules.json"))).await;
        if let Ok(Ok(rules)) = rules {
            hints = crash::hints(&rules, &log_text);
        }
    }
    let advice = if hints.is_empty() {
        "ลองกด \"ซ่อมแซม\" ในหน้าตั้งค่าแล้วเริ่มเล่นใหม่\n\nถ้ายังไม่ได้ กดส่ง error ให้แอดมิน".to_string()
    } else {
        format!("สาเหตุที่น่าจะเป็น:\n\n{}", hints.join("\n\n"))
    };

    let send = {
        let app = app.clone();
        let text = format!("ติดตั้งหรือเปิดเกมไม่สำเร็จ\n\n{advice}\n\n({})", error.chars().take(300).collect::<String>());
        tokio::task::spawn_blocking(move || {
            app.dialog()
                .message(text)
                .title("ผิดพลาด")
                .kind(MessageDialogKind::Error)
                .buttons(MessageDialogButtons::OkCancelCustom("ส่ง error ให้แอดมิน".into(), "ปิด".into()))
                .blocking_show()
        })
        .await
        .unwrap_or(false)
    };
    let Some(url) = api.filter(|_| send).map(|a| format!("{a}/report")) else { return };

    let tail: String = log_text.chars().rev().take(400_000).collect::<Vec<_>>().into_iter().rev().collect();
    let player = st.account.lock().unwrap().as_ref().map(|a| a.name.clone());
    let res = async {
        let v: Value = net::client().post(&url).json(&json!({ "player": player, "error": error, "log": tail })).send().await?.json().await?;
        v["id"].as_str().map(String::from).ok_or_else(|| anyhow::anyhow!("no report id"))
    }
    .await;
    let app = app.clone();
    let (kind, title, text) = match res {
        Ok(id) => (MessageDialogKind::Info, "ส่งแล้ว", format!("ส่ง error ให้แอดมินแล้ว\nกรุณาติดต่อแอดมินพร้อมแจ้งรหัสนี้\n\n{id}")),
        Err(_) => (MessageDialogKind::Error, "ผิดพลาด", format!("ส่ง error ไม่สำเร็จ กรุณาส่งไฟล์นี้ให้แอดมินเอง\n{}", log.display())),
    };
    let _ = tokio::task::spawn_blocking(move || app.dialog().message(text).title(title).kind(kind).blocking_show()).await;
}

#[tauri::command]
async fn ping(ip: String, port: u16, timeout: Option<u64>) -> Result<Value, String> {
    net::ping(&ip, port, timeout.unwrap_or(3000)).await.map_err(|e| e.to_string())
}

const OPENER: &str = if cfg!(windows) { "explorer" } else { "open" };

#[tauri::command]
fn open_url(url: String) -> Result<(), String> {
    // links come from the server: only ever hand http(s) to the shell
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("blocked".into());
    }
    std::process::Command::new(OPENER).arg(url).spawn().map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
fn open_path(app: AppHandle, path: String) -> Result<(), String> {
    let root = app.state::<Shared>().root.clone();
    let p = PathBuf::from(if cfg!(windows) { path.replace('/', "\\") } else { path });
    let _ = std::fs::create_dir_all(&p);
    let canon = p.canonicalize().map_err(|e| e.to_string())?;
    if !canon.starts_with(root.canonicalize().map_err(|e| e.to_string())?) {
        return Err("blocked".into());
    }
    std::process::Command::new(OPENER).arg(canon).spawn().map_err(|e| e.to_string())?;
    Ok(())
}

/// Forced self-update: if the server has a newer build, lock the UI, install it and restart.
/// Any failure (server down, bad signature) just leaves the current version running.
async fn self_update(app: &AppHandle) -> anyhow::Result<()> {
    use tauri_plugin_updater::UpdaterExt;
    let Some(update) = app.updater()?.check().await? else { return Ok(()) };
    let st = app.state::<Shared>();
    // the same lock "launch" takes: never kill a game install halfway, and block Play while updating
    if st.running.swap(true, SeqCst) {
        return Ok(());
    }
    let (mut got, mut last) = (0u64, u64::MAX);
    let res = update
        .download_and_install(
            |chunk, total| {
                got += chunk as u64;
                let pct = total.map_or(0, |t| got * 100 / t.max(1));
                if pct != last {
                    last = pct;
                    // re-sent with every step: the page may not have been listening yet when the update started
                    let _ = app.emit("state", "running");
                    let _ = app.emit("update-message", format!("กำลังอัปเดต launcher เป็น {}", update.version));
                    let _ = app.emit("update-progress", pct.to_string());
                }
            },
            || {},
        )
        .await;
    if res.is_err() {
        st.running.store(false, SeqCst);
        let _ = app.emit("state", "idle");
        let _ = app.emit("update-message", "");
    }
    res?;
    app.restart();
}

async fn proxy_get(url: &str) -> anyhow::Result<(u16, String, Vec<u8>)> {
    let res = net::client().get(url).send().await?;
    let ctype = res.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("application/octet-stream").to_string();
    Ok((res.status().as_u16(), ctype, res.bytes().await?.to_vec()))
}

fn main() {
    // Windows: same folder as the old Electron launcher, so players keep their files and login
    #[cfg(windows)]
    let root = PathBuf::from(std::env::var("APPDATA").expect("APPDATA")).join(".starlink_launcher");
    #[cfg(not(windows))]
    let root = PathBuf::from(std::env::var("HOME").expect("HOME")).join("Library/Application Support/.starlink_launcher");
    std::fs::create_dir_all(root.join("data")).expect("data dir");

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(Shared { root: root.clone(), account: Mutex::new(None), running: AtomicBool::new(false), api: Mutex::new(None) })
        .invoke_handler(tauri::generate_handler![ipc, ping, open_url, open_path])
        // macOS serves the UI from tauri://localhost, a secure origin, so WebKit blocks every http:// fetch and image
        // (mixed content) and the server list never loads. bridge.js sends http:// URLs through here instead.
        .register_asynchronous_uri_scheme_protocol("proxy", |_ctx, req, responder| {
            let target = reqwest::Url::parse(&req.uri().to_string())
                .ok()
                .and_then(|u| u.query_pairs().find(|(k, _)| k == "u").map(|(_, v)| v.into_owned()));
            tauri::async_runtime::spawn(async move {
                let res = match target.filter(|t| t.starts_with("http://")) {
                    Some(t) => proxy_get(&t).await,
                    None => Err(anyhow::anyhow!("only http:// urls")),
                };
                let (status, ctype, body) = res.unwrap_or_else(|e| (502, "text/plain".into(), format!("{e:#}").into_bytes()));
                responder.respond(
                    tauri::http::Response::builder()
                        .status(status)
                        .header("Content-Type", ctype)
                        .header("Access-Control-Allow-Origin", "*")
                        .body(body)
                        .unwrap(),
                );
            });
        })
        .setup(move |app| {
            let init = format!(
                "window.__STARLINK__ = {};",
                json!({ "launcherPath": root.display().to_string(), "totalMem": total_mem() })
            );
            WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
                .title("Starlink Launcher")
                .inner_size(1254.0, 720.0)
                .resizable(false)
                .decorations(false)
                .center()
                .initialization_script(&init)
                .build()?;
            if !cfg!(debug_assertions) {
                let app = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    if let Err(e) = self_update(&app).await {
                        eprintln!("[update] {e:#}");
                    }
                });
            }
            // dev builds only: STARLINK_TEST_LAUNCH=<launch json> runs the install + launch without clicking the UI
            if let (true, Ok(raw)) = (cfg!(debug_assertions), std::env::var("STARLINK_TEST_LAUNCH")) {
                let app = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    if let Err(e) = launch(&app, &raw).await {
                        launch_failed(&app, format!("{e:#}")).await;
                    }
                });
            }
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
