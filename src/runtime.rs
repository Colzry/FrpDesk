//! Bounded per-instance log views. Clients inherit file handles, not GUI pipes.
use crate::{config, storage};
use anyhow::Result;
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::PathBuf,
};
pub fn path(name: &str) -> Result<PathBuf> {
    storage::valid(name)?;
    Ok(config::conf_dir()?
        .with_file_name("logs")
        .join("instances")
        .join(format!("{name}.log")))
}
pub fn open_log(name: &str) -> Result<File> {
    let p = path(name)?;
    fs::create_dir_all(p.parent().unwrap())?;
    if p.metadata().is_ok_and(|m| m.len() > 4 * 1024 * 1024) {
        fs::rename(&p, p.with_extension("previous"))?
    }
    let mut file = OpenOptions::new().create(true).append(true).open(p)?;
    writeln!(
        file,
        "\n--- FrpDesk {} ---",
        chrono::Local::now().format("%F %T")
    )?;
    Ok(file)
}
pub fn clear(name: &str) -> Result<()> {
    OpenOptions::new()
        .write(true)
        .open(path(name)?)?
        .set_len(0)?;
    Ok(())
}
pub fn redact(line: &str) -> String {
    let lower = line.to_lowercase();
    if [
        "token",
        "secret",
        "password",
        "authorization",
        "private_key",
        "privatekey",
        "passwd",
        "bearer ",
        "auth.key",
        "psk",
    ]
    .iter()
    .any(|s| lower.contains(s))
    {
        return "[敏感日志已隐藏]".into();
    }
    line.chars().take(1600).collect()
}
pub fn tail(name: &str, limit: u64) -> Result<Vec<String>> {
    let mut f = File::open(path(name)?)?;
    let len = f.metadata()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(limit)))?;
    let mut buf = Vec::new();
    f.take(limit).read_to_end(&mut buf)?;
    let buf = strip_ansi_escapes::strip(buf);
    Ok(String::from_utf8_lossy(&buf)
        .lines()
        .skip(usize::from(len > limit))
        .map(redact)
        .collect())
}
pub fn connection(name: &str) -> String {
    let Ok(lines) = tail(name, 8192) else {
        return "运行中".into();
    };
    for line in lines.iter().rev() {
        let l = line.to_lowercase();
        if l.starts_with("--- frpdesk") {
            break;
        }
        if l.contains("login to server success")
            || l.contains("control channel established")
            || l.contains("start proxy success")
        {
            return "已连接".into();
        }
        if [
            "connection refused",
            "login to server failed",
            "connection closed",
            "connect to server error",
            "failed to connect",
            "reconnecting",
            "control channel closed",
            "control channel shutdown",
            "retry in ",
        ]
        .iter()
        .any(|e| l.contains(e))
        {
            return "连接异常".into();
        }
    }
    "运行中".into()
}
#[test]
fn masking() {
    assert!(!redact("TOKEN = abc").contains("abc"));
    assert_eq!(redact("running"), "running");
}
