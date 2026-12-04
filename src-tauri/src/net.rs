use anyhow::{bail, Context, Result};
use futures::{stream, StreamExt};
use serde_json::Value;
use sha1::{digest::DynDigest, Digest, Sha1};
use sha2::Sha256;
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed},
        Arc,
    },
    time::Duration,
};
use tauri::{AppHandle, Emitter};
use tokio::io::AsyncWriteExt;

const PARALLEL: usize = 32;

pub fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent("StarlinkLauncher/2.0")
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(60))
        .build()
        .expect("http client")
}

pub async fn get_json(c: &reqwest::Client, url: &str) -> Result<Value> {
    let once = || async { Ok::<Value, anyhow::Error>(c.get(url).send().await?.error_for_status()?.json().await?) };
    for wait in [1, 3] {
        if let Ok(v) = once().await {
            return Ok(v);
        }
        tokio::time::sleep(Duration::from_secs(wait)).await;
    }
    once().await.with_context(|| url.to_string())
}

/// One file to have on disk. `hash` is hex sha1 (40) or sha256 (64); `verify` forces the check even when the size matches.
pub struct Job {
    pub url: String,
    pub path: PathBuf,
    pub hash: Option<String>,
    pub size: u64,
    pub verify: bool,
}

fn hasher(want: &str) -> Box<dyn DynDigest + Send> {
    if want.len() == 64 {
        Box::new(Sha256::new())
    } else {
        Box::new(Sha1::new())
    }
}

pub fn hash_file(p: &Path, want: &str) -> std::io::Result<String> {
    use std::io::Read;
    let mut f = std::fs::File::open(p)?;
    let mut h = hasher(want);
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(hex::encode(h.finalize()))
}

async fn needs_download(job: &Job) -> bool {
    let Ok(meta) = tokio::fs::metadata(&job.path).await else { return true };
    if job.size > 0 && meta.len() != job.size {
        return true;
    }
    match (&job.hash, job.verify) {
        (Some(want), true) => {
            let (p, w) = (job.path.clone(), want.clone());
            let got = tokio::task::spawn_blocking(move || hash_file(&p, &w)).await;
            !matches!(got, Ok(Ok(h)) if h.eq_ignore_ascii_case(want))
        }
        _ => false,
    }
}

/// java.exe -> java.exe.part. Never with_extension: java.exe and java.dll would share java.part
/// while downloading in parallel and end up with each other's bytes.
fn part_path(p: &Path) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(".part");
    PathBuf::from(s)
}

#[test]
fn part_paths_are_unique() {
    assert_ne!(part_path(Path::new("bin/java.exe")), part_path(Path::new("bin/java.dll")));
    assert_eq!(part_path(Path::new("objects/8b0b49")), PathBuf::from("objects/8b0b49.part"));
}

async fn fetch(c: &reqwest::Client, job: &Job, bytes: &AtomicU64) -> Result<()> {
    if let Some(dir) = job.path.parent() {
        tokio::fs::create_dir_all(dir).await?;
    }
    let part = part_path(&job.path);
    let mut res = c.get(&job.url).send().await?.error_for_status()?;
    let mut out = tokio::io::BufWriter::new(tokio::fs::File::create(&part).await?);
    let mut h = hasher(job.hash.as_deref().unwrap_or_default());
    while let Some(chunk) = res.chunk().await? {
        h.update(&chunk);
        out.write_all(&chunk).await?;
        bytes.fetch_add(chunk.len() as u64, Relaxed);
    }
    out.flush().await?;
    drop(out);
    if let Some(want) = &job.hash {
        let got = hex::encode(h.finalize());
        if !got.eq_ignore_ascii_case(want) {
            let _ = tokio::fs::remove_file(&part).await;
            bail!("hash ไม่ตรง ({got} != {want})");
        }
    }
    if tokio::fs::rename(&part, &job.path).await.is_err() {
        // a running javaw.exe locks its dlls against overwrite (os error 5), but Windows still lets them be renamed away
        let mut old = job.path.as_os_str().to_owned();
        old.push(".old");
        let _ = tokio::fs::remove_file(&old).await; // left by an earlier swap, free once that game closed
        let _ = tokio::fs::rename(&job.path, &old).await;
        tokio::fs::rename(&part, &job.path).await?;
    }
    Ok(())
}

/// Checks every job and downloads the missing or changed ones, reporting progress to the UI.
pub async fn download_all(app: &AppHandle, c: &reqwest::Client, label: &str, jobs: Vec<Job>) -> Result<()> {
    let total = jobs.len().max(1);
    let done = Arc::new(AtomicUsize::new(0));
    let bytes = Arc::new(AtomicU64::new(0));

    let ticker = {
        let (app, label, done, bytes) = (app.clone(), label.to_string(), done.clone(), bytes.clone());
        tokio::spawn(async move {
            let mut last = 0u64;
            loop {
                tokio::time::sleep(Duration::from_millis(250)).await;
                let (d, b) = (done.load(Relaxed), bytes.load(Relaxed));
                let speed = (b - last) as f64 * 4.0 / 1_048_576.0;
                last = b;
                let _ = app.emit("update-message", format!("{label} {d}/{total} • {speed:.1} MB/s"));
                let _ = app.emit("update-progress", format!("{:.2}", d as f64 * 100.0 / total as f64));
            }
        })
    };

    let results: Vec<Result<()>> = stream::iter(jobs)
        .map(|job| {
            let (done, bytes) = (done.clone(), bytes.clone());
            async move {
                if needs_download(&job).await {
                    let mut tries = 0;
                    loop {
                        match fetch(c, &job, &bytes).await {
                            Ok(()) => break,
                            Err(e) if tries >= 4 => {
                                return Err(e.context(format!("โหลดไม่สำเร็จ: {}", job.url)));
                            }
                            Err(_) => tries += 1,
                        }
                        // 1, 2, 4, 8 s: rides out a short network drop instead of failing the launch
                        tokio::time::sleep(Duration::from_secs(1 << (tries - 1))).await;
                    }
                }
                done.fetch_add(1, Relaxed);
                Ok(())
            }
        })
        .buffer_unordered(PARALLEL)
        .collect()
        .await;
    ticker.abort();
    results.into_iter().collect()
}

// ---- Minecraft server list ping (replaces the minecraft-status npm package) ----

fn varint(mut v: u32, out: &mut Vec<u8>) {
    loop {
        if v & !0x7F == 0 {
            out.push(v as u8);
            return;
        }
        out.push((v as u8 & 0x7F) | 0x80);
        v >>= 7;
    }
}

async fn read_varint(s: &mut (impl tokio::io::AsyncRead + Unpin)) -> Result<u32> {
    use tokio::io::AsyncReadExt;
    let mut v = 0u32;
    for i in 0..5 {
        let b = s.read_u8().await?;
        v |= ((b & 0x7F) as u32) << (7 * i);
        if b & 0x80 == 0 {
            return Ok(v);
        }
    }
    bail!("bad varint")
}

pub async fn ping(host: &str, port: u16, timeout_ms: u64) -> Result<Value> {
    use tokio::io::AsyncReadExt;
    let work = async {
        let mut s = tokio::net::TcpStream::connect((host, port)).await?;
        let mut body = vec![0x00]; // handshake
        varint(767, &mut body); // protocol (1.21.1); status works with any value
        varint(host.len() as u32, &mut body);
        body.extend_from_slice(host.as_bytes());
        body.extend_from_slice(&port.to_be_bytes());
        varint(1, &mut body); // next state: status
        let mut pkt = Vec::new();
        varint(body.len() as u32, &mut pkt);
        pkt.extend(body);
        pkt.extend([0x01, 0x00]); // status request
        s.write_all(&pkt).await?;

        read_varint(&mut s).await?; // packet length
        read_varint(&mut s).await?; // packet id
        let len = read_varint(&mut s).await? as usize;
        if len > 1 << 20 {
            bail!("status too large");
        }
        let mut json = vec![0u8; len];
        s.read_exact(&mut json).await?;
        Ok::<Value, anyhow::Error>(serde_json::from_slice(&json)?)
    };
    tokio::time::timeout(Duration::from_millis(timeout_ms), work).await?
}
