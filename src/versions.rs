//! Install default versions transactionally. Pinned processes are never restarted.
use crate::{
    config::{self, Client},
    download,
    manager::{dispatch, Action},
};
use anyhow::{ensure, Context, Result};
use std::{fs, path::Path, time::Duration};

pub fn cache(client: Client, version: &str, source: &Path) -> Result<()> {
    let cache = client.cached(version)?;
    if !cache.exists() {
        fs::create_dir_all(cache.parent().unwrap())?;
        copy(source, &cache)?;
    }
    Ok(())
}
fn copy(source: &Path, target: &Path) -> Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(target.parent().context("路径错误")?)?;
    std::io::copy(&mut fs::File::open(source)?, &mut tmp)?;
    tmp.as_file().sync_all()?;
    download::replace(tmp.into_temp_path(), target)
}

pub fn switch(client: Client, version: &str) -> Result<()> {
    let target = client.executable()?;
    let source = client.cached(version)?;
    ensure!(source.is_file(), "未缓存该版本");
    let previous = target.with_extension("previous");
    let existed = target.try_exists()?;
    if existed {
        if let Ok(Some(old)) = download::installed(client) {
            cache(client, &old.to_string(), &target)?;
        }
        copy(&target, &previous)?;
    }
    let mut live = Vec::new();
    for m in config::load_configs()?
        .into_iter()
        .filter(|m| m.client == client && m.version.is_none())
    {
        if crate::manager::observed(&m)?.is_some() {
            live.push(m)
        }
    }
    let mut stopped = Vec::new();
    let mut changed = false;
    let mut restarted = Vec::new();
    let result = (|| -> Result<()> {
        for m in &live {
            dispatch(&m.name, Action::Stop)?;
            stopped.push(m);
        }
        copy(&source, &target)?;
        changed = true;
        ensure!(
            download::installed(client)?.is_some_and(|v| v.to_string() == version),
            "程序版本不匹配"
        );
        for m in &stopped {
            dispatch(&m.name, Action::Start)?;
            restarted.push(*m);
        }
        if !stopped.is_empty() {
            std::thread::sleep(Duration::from_millis(1500));
        }
        for m in &stopped {
            ensure!(
                crate::manager::observed(m)?.is_some(),
                "{} 启动后退出",
                m.name
            );
        }
        Ok(())
    })();
    if let Err(err) = result {
        if changed {
            for m in restarted {
                dispatch(&m.name, Action::Stop).context("回滚前无法停止实例，备份已保留")?;
            }
            if existed {
                copy(&previous, &target).context("回滚失败，请检查 .previous 备份")?;
            } else {
                fs::remove_file(&target)?;
            }
        }
        let failed: Vec<_> = stopped
            .iter()
            .filter(|m| dispatch(&m.name, Action::Start).is_err())
            .map(|m| m.name.clone())
            .collect();
        ensure!(
            failed.is_empty(),
            "切换失败：{err}，未恢复：{}",
            failed.join(",")
        );
        return Err(err.context("切换失败，已保留或恢复原版本"));
    }
    Ok(())
}

pub fn verify(content: &str, meta: Option<config::ConfigMeta>) -> Result<String> {
    use std::{io::Write, os::windows::process::CommandExt, process::Command};
    let (text, client, ..) = config::validate_toml(content)?;
    if client == Client::Rathole {
        return Ok("rathole 客户端字段校验通过".into());
    }
    let exe = match meta.filter(|m| m.client == client) {
        Some(m) => m.executable()?,
        None => client.executable()?,
    };
    if !exe.exists() {
        return Ok("基础校验通过，未安装 frpc，已跳过原生检查".into());
    }
    let dir = config::conf_dir()?;
    fs::create_dir_all(&dir)?;
    let mut file = tempfile::Builder::new().suffix(".toml").tempfile_in(&dir)?;
    file.write_all(text.as_bytes())?;
    let output = Command::new(exe)
        .current_dir(dir)
        .args(["verify", "-c"])
        .arg(file.path())
        .creation_flags(0x08000000)
        .output()?;
    let msg = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    if !output.status.success() && msg.to_lowercase().contains("unknown command") {
        return Ok("基础校验通过，当前版本不支持 verify".into());
    }
    ensure!(
        output.status.success(),
        "frpc verify：{}",
        crate::runtime::redact(&msg)
    );
    Ok("frpc 原生检查通过".into())
}

#[test]
fn native_lifecycle_and_rollback() -> Result<()> {
    // Compile tiny local fixtures rather than contacting any tunnel endpoint.
    let home = tempfile::tempdir()?;
    config::TEST_HOME.with_borrow_mut(|v| *v = Some(home.path().into()));
    struct Cleanup;
    impl Drop for Cleanup {
        fn drop(&mut self) {
            for name in ["default", "fixed", "other", "manual"] {
                let _ = dispatch(name, Action::Stop);
            }
            config::TEST_HOME.with_borrow_mut(|v| *v = None);
        }
    }
    let _cleanup = Cleanup;
    fs::create_dir_all(config::bin_dir()?)?;
    let src = home.path().join("fixture.rs");
    fs::write(
        &src,
        r#"fn main(){
        let arg=std::env::args().nth(1).unwrap();
        if arg=="--version"{println!("{}",env!("MOCK_VERSION"));return}
        if arg=="verify"{return}
        assert!(arg=="-c"||arg=="--client");
        if env!("MOCK_VERSION")=="2.0.0"{std::process::exit(3)}
        std::thread::sleep(std::time::Duration::from_secs(45));
    }"#,
    )?;
    for version in ["1.0.0", "2.0.0", "3.0.0"] {
        let path = Client::Frpc.cached(version)?;
        fs::create_dir_all(path.parent().unwrap())?;
        crate::manager::build_fixture(&src, &path, Some(version))?;
    }
    for c in [Client::Frpc, Client::Rathole] {
        fs::copy(Client::Frpc.cached("1.0.0")?, c.executable()?)?;
    }
    for n in ["default", "fixed"] {
        config::save_config(n, config::FRPC_TEMPLATE, true)?;
    }
    config::save_config("other", config::RATHOLE_TEMPLATE, true)?;
    let mut fixed = config::find("fixed")?;
    fixed.version = Some("1.0.0".into());
    config::edit_meta(fixed)?;
    verify(config::FRPC_TEMPLATE, None)?;
    let start = |name| dispatch(name, Action::Start).map(|p| p.unwrap());
    // Exercise the actual service startup path with local test binaries and no SCM changes.
    config::save_config("manual", config::FRPC_TEMPLATE, false)?;
    for guard in [false, true] {
        let mut supervisor = crate::manager::Supervisor::default();
        supervisor.boot(guard)?;
        assert!(dispatch("manual", Action::Inspect)?.is_none());
        for name in ["default", "fixed", "other"] {
            let started = dispatch(name, Action::Inspect)?.expect("auto-start did not launch");
            assert_eq!(started, start(name)?);
            supervisor.apply(name, Action::Stop)?;
        }
        supervisor.tick();
        assert!(dispatch("default", Action::Inspect)?.is_none());
    }
    let fixed = start("fixed")?;
    let other = start("other")?;
    let original = start("default")?;
    assert_eq!(original, start("default")?);
    let mut stale = original.clone();
    stale.created += 1;
    assert!(stale.stop().is_err());
    use crate::client_process::stop_managed;
    assert!(stop_managed("default", original.pid, stale.created).is_err());
    assert!(stop_managed("default", other.pid, other.created).is_err());
    assert!(stop_managed("../default", original.pid, original.created).is_err());
    assert_eq!(original, start("default")?);
    let manual = start("manual")?;
    stop_managed("manual", manual.pid, manual.created)?;
    assert!(dispatch("manual", Action::Inspect)?.is_none());
    assert_eq!(original, start("default")?);
    assert!(switch(Client::Frpc, "2.0.0").is_err());
    assert_eq!(
        download::installed(Client::Frpc)?.unwrap().to_string(),
        "1.0.0"
    );
    assert!(crate::manager::observed(&config::find("default")?)?.is_some());
    switch(Client::Frpc, "3.0.0")?;
    assert_eq!(
        download::installed(Client::Frpc)?.unwrap().to_string(),
        "3.0.0"
    );
    assert_eq!(fixed, start("fixed")?);
    assert_eq!(other, start("other")?);
    assert_ne!(original, start("default")?);
    Ok(())
}
