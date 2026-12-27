//! Disposable Agora Redis RESP2 client (Masterplan v2 §0.1).
//!
//! Strictly for ephemeral caching (`PING`, `GET`, `SET EX`, `DEL`).
//! Never stores authoritative state, jobs, or event logs.
//! Every network/protocol error degrades cleanly to cache miss (`None` / `()`).

use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

#[derive(Clone, Debug)]
pub struct AgoraResp {
    addr: String,
    username: Option<String>,
    password: Option<String>,
    db: u8,
}

fn encode_cmd(args: &[&str]) -> Vec<u8> {
    let mut out = format!("*{}\r\n", args.len()).into_bytes();
    for arg in args {
        out.extend_from_slice(format!("${}\r\n", arg.len()).as_bytes());
        out.extend_from_slice(arg.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    out
}

async fn read_reply(reader: &mut BufReader<tokio::net::tcp::OwnedReadHalf>) -> Result<Option<String>, String> {
    let mut line = String::new();
    let n = reader.read_line(&mut line).await.map_err(|e| e.to_string())?;
    if n == 0 {
        return Err("EOF".into());
    }
    let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
    let (prefix, rest) = trimmed.split_at(1.min(trimmed.len()));
    match prefix {
        "+" | ":" => Ok(Some(rest.to_string())),
        "-" => Err(rest.to_string()),
        "$" => {
            let len: isize = rest.parse().map_err(|_| "invalid bulk length".to_string())?;
            if len < 0 {
                return Ok(None);
            }
            let mut buf = vec![0u8; len as usize];
            reader.read_exact(&mut buf).await.map_err(|e| e.to_string())?;
            let mut crlf = [0u8; 2];
            let _ = reader.read_exact(&mut crlf).await;
            Ok(Some(String::from_utf8_lossy(&buf).to_string()))
        }
        _ => Ok(Some(trimmed.to_string())),
    }
}

impl AgoraResp {
    pub fn from_url(url: &str) -> Result<Self, String> {
        let stripped = url
            .strip_prefix("redis://")
            .ok_or_else(|| format!("Invalid redis URL scheme: {url}"))?;
        let (auth_part, host_db) = match stripped.rsplit_once('@') {
            Some((a, h)) => (Some(a), h),
            None => (None, stripped),
        };
        let (username, password) = match auth_part {
            Some(a) => match a.split_once(':') {
                Some((u, pw)) => (
                    if u.is_empty() { None } else { Some(u.to_string()) },
                    if pw.is_empty() { None } else { Some(pw.to_string()) },
                ),
                None => (None, if a.is_empty() { None } else { Some(a.to_string()) }),
            },
            None => (None, None),
        };
        let (addr, db) = match host_db.split_once('/') {
            Some((h, d)) => (h.to_string(), d.parse::<u8>().unwrap_or(0)),
            None => (host_db.to_string(), 0),
        };
        Ok(Self { addr, username, password, db })
    }

    async fn exec(&self, args: &[&str]) -> Result<Option<String>, String> {
        let stream = tokio::time::timeout(
            Duration::from_millis(1200),
            TcpStream::connect(&self.addr),
        )
        .await
        .map_err(|_| "resp connect timeout".to_string())?
        .map_err(|e| format!("resp connect: {e}"))?;
        let (r, mut w) = stream.into_split();
        let mut reader = BufReader::new(r);

        if let Some(pw) = &self.password {
            if !pw.is_empty() {
                let auth_cmd = match self.username.as_deref() {
                    Some(u) if !u.is_empty() => encode_cmd(&["AUTH", u, pw]),
                    _ => encode_cmd(&["AUTH", pw]),
                };
                w.write_all(&auth_cmd).await.map_err(|e| e.to_string())?;
                read_reply(&mut reader).await?;
            }
        }
        if self.db != 0 {
            let db_s = self.db.to_string();
            w.write_all(&encode_cmd(&["SELECT", &db_s])).await.map_err(|e| e.to_string())?;
            read_reply(&mut reader).await?;
        }
        w.write_all(&encode_cmd(args)).await.map_err(|e| e.to_string())?;
        tokio::time::timeout(Duration::from_millis(1200), read_reply(&mut reader))
            .await
            .map_err(|_| "resp read timeout".to_string())?
    }

    pub async fn ping(&self) -> Result<String, String> {
        self.exec(&["PING"]).await?.ok_or_else(|| "empty PONG".into())
    }

    /// Cache lookup — returns `None` on miss OR any transport failure.
    pub async fn get(&self, key: &str) -> Option<String> {
        self.exec(&["GET", key]).await.ok().flatten()
    }

    /// Best-effort cache write — never errors callers.
    pub async fn set_ex(&self, key: &str, value: &str, ttl_secs: u64) {
        let ttl = ttl_secs.max(1).to_string();
        let _ = self.exec(&["SET", key, value, "EX", &ttl]).await;
    }

    /// Best-effort cache invalidation.
    pub async fn del(&self, key: &str) {
        let _ = self.exec(&["DEL", key]).await;
    }
}
