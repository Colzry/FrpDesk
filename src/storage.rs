//! Same-directory replacement and a recovery journal for the TOML/index pair.
use crate::config::*;
use anyhow::{ensure, Context, Result};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

pub fn write(path: &Path, bytes: impl AsRef<[u8]>) -> Result<()> {
    let dir = path.parent().context("缺少父目录")?;
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes.as_ref())?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)?;
    Ok(())
}

pub fn valid(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && name.len() <= 120
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-')),
        "名称仅允许 1–120 个英文字母、数字、下划线或连字符"
    );
    let n = name.to_uppercase();
    ensure!(
        !matches!(n.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            && !(n.len() == 4
                && (n.starts_with("COM") || n.starts_with("LPT"))
                && n.as_bytes()[3].is_ascii_digit()),
        "Windows 保留名称"
    );
    Ok(())
}

fn history(dir: &Path, name: &str) -> Result<Vec<PathBuf>> {
    valid(name)?;
    let base = dir.join("backups").join(name);
    if !base.exists() {
        return Ok(vec![]);
    }
    let mut paths = fs::read_dir(base)?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "toml"))
        .collect::<Vec<_>>();
    paths.sort_unstable_by(|a, b| b.cmp(a));
    Ok(paths)
}
pub fn backups(name: &str) -> Result<Vec<PathBuf>> {
    history(&conf_dir()?, name)
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Undo {
    name: String,
    old: Option<String>,
    index: Option<String>,
}

fn read_opt(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
fn apply(path: &Path, text: Option<&str>) -> Result<()> {
    if let Some(text) = text {
        write(path, text)?
    } else if path.try_exists()? {
        fs::remove_file(path)?
    }
    Ok(())
}
fn recover_at(dir: &Path) -> Result<()> {
    let journal = dir.join(".transaction");
    if let Some(s) = read_opt(&journal)? {
        let data: Undo = serde_json::from_str(&s)?;
        valid(&data.name)?;
        apply(
            &dir.join(format!("{}.toml", data.name)),
            data.old.as_deref(),
        )?;
        apply(&dir.join("metadata.json"), data.index.as_deref())?;
        fs::remove_file(journal)?;
    }
    Ok(())
}
pub fn recover() -> Result<()> {
    recover_at(&conf_dir()?)
}

pub fn commit(dir: &Path, name: &str, text: Option<&str>, configs: &[ConfigMeta]) -> Result<()> {
    valid(name)?;
    let path = dir.join(format!("{name}.toml"));
    let index = dir.join("metadata.json");
    let journal = dir.join(".transaction");
    ensure!(!journal.try_exists()?, "上次保存未完成，请重启后恢复");
    let data = Undo {
        name: name.into(),
        old: read_opt(&path)?,
        index: read_opt(&index)?,
    };
    let json = serde_json::to_vec_pretty(&ConfigStore {
        configs: configs.to_vec(),
    })?;
    if let Some(old) = &data.old {
        if Some(old.as_str()) != text {
            let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S-%f");
            write(
                &dir.join("backups").join(name).join(format!("{stamp}.toml")),
                old,
            )?;
            for old in history(dir, name)?.iter().skip(5) {
                fs::remove_file(old)?
            }
        }
    }
    write(&journal, serde_json::to_vec(&data)?)?;
    let result = apply(&path, text)
        .and_then(|_| write(&index, json))
        .and_then(|_| Ok(fs::remove_file(&journal)?));
    if result.is_err() {
        recover_at(dir).context("回滚失败，请保留 conf/.transaction 并重启")?;
    }
    result
}

pub fn rescan() -> Result<Vec<ConfigMeta>> {
    let dir = conf_dir()?;
    fs::create_dir_all(&dir)?;
    let mut all = match load_configs() {
        Ok(list) => list,
        Err(e) if e.downcast_ref::<serde_json::Error>().is_some() => Vec::new(),
        Err(e) => return Err(e),
    };
    let mut found = Vec::new();
    for entry in fs::read_dir(&dir)? {
        let path = entry?.path();
        if path.extension().is_none_or(|e| e != "toml") {
            continue;
        }
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .context("文件名无效")?;
        valid(name)?;
        let (_, client, server_addr, proxies) = validate_toml(&fs::read_to_string(&path)?)
            .with_context(|| format!("无法导入 {name}"))?;
        let mut meta = all
            .iter()
            .position(|m| m.name == name)
            .map(|i| all.swap_remove(i))
            .unwrap_or_default();
        if meta.client != client {
            meta.version = None;
            meta.auto_start = false
        }
        meta.name = name.into();
        meta.client = client;
        meta.server_addr = server_addr;
        meta.proxies = proxies;
        found.push(meta);
    }
    let index = dir.join("metadata.json");
    ensure!(
        !found.is_empty() || !index.exists() || load_configs().is_ok(),
        "索引损坏且没有可恢复的 TOML"
    );
    if index.exists() {
        write(&dir.join("metadata.previous.json"), fs::read(&index)?)?;
    }
    write(
        &index,
        serde_json::to_vec_pretty(&ConfigStore {
            configs: found.clone(),
        })?,
    )?;
    Ok(found)
}

#[test]
fn transaction_and_retention() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    for n in 0..8 {
        commit(dir, "demo", Some(&n.to_string()), &[]).unwrap();
    }
    assert_eq!(history(dir, "demo").unwrap().len(), 5);
    let journal = Undo {
        name: "demo".into(),
        old: Some("6".into()),
        index: None,
    };
    write(
        &dir.join(".transaction"),
        serde_json::to_vec(&journal).unwrap(),
    )
    .unwrap();
    recover_at(dir).unwrap();
    assert_eq!(fs::read_to_string(dir.join("demo.toml")).unwrap(), "6");
    assert!(!dir.join("metadata.json").exists());
    assert!(valid("..").is_err());
    assert!(valid("NUL").is_err());
}

#[test]
fn rescan_recovers_corrupt_index_without_enabling_new_autostarts() -> Result<()> {
    let home = tempfile::tempdir()?;
    TEST_HOME.with_borrow_mut(|v| *v = Some(home.path().into()));
    let dir = conf_dir()?;
    write(&dir.join("demo.toml"), RATHOLE_TEMPLATE)?;
    write(&dir.join("metadata.json"), "{broken")?;
    let list = rescan()?;
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].client, Client::Rathole);
    assert!(!list[0].auto_start);
    assert_eq!(
        fs::read_to_string(dir.join("metadata.previous.json"))?,
        "{broken"
    );
    let mut meta = list[0].clone();
    meta.group = "NAS".into();
    meta.favorite = true;
    edit_meta(meta)?;
    save_with_source("copy", RATHOLE_TEMPLATE, false, Some("demo"))?;
    assert_eq!(find("copy")?.group, "NAS");
    assert!(find("copy")?.favorite);
    TEST_HOME.with_borrow_mut(|v| *v = None);
    Ok(())
}
