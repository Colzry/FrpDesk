//! Native process identity and lifecycle. Always validate creation time and image
//! on the same handle used to terminate a recovered process.
use crate::{
    config::{self, ConfigMeta},
    runtime, storage,
};
use anyhow::{ensure, Context, Result};
use std::{
    fs,
    os::windows::{ffi::OsStringExt, process::CommandExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use windows_sys::Win32::{Foundation::*, System::Threading::*};

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct ClientProcess {
    pub pid: u32,
    pub created: u64,
    pub exe_path: PathBuf,
}
struct Handle(HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}
impl Handle {
    fn open(pid: u32, terminate: bool) -> std::io::Result<Self> {
        let h = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION
                    | 0x100000
                    | if terminate { PROCESS_TERMINATE } else { 0 },
                0,
                pid,
            )
        };
        if h == 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(Self(h))
        }
    }
    fn identity(&self, pid: u32) -> Result<ClientProcess> {
        unsafe {
            let mut times: [FILETIME; 4] = std::mem::zeroed();
            if GetProcessTimes(
                self.0,
                &mut times[0],
                &mut times[1],
                &mut times[2],
                &mut times[3],
            ) == 0
            {
                return Err(std::io::Error::last_os_error().into());
            }
            let mut path = vec![0u16; 32768];
            let mut len = path.len() as u32;
            if QueryFullProcessImageNameW(self.0, 0, path.as_mut_ptr(), &mut len) == 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            Ok(ClientProcess {
                pid,
                created: (times[0].dwHighDateTime as u64) << 32 | times[0].dwLowDateTime as u64,
                exe_path: std::ffi::OsString::from_wide(&path[..len as usize]).into(),
            })
        }
    }
}
fn record(name: &str) -> Result<PathBuf> {
    storage::valid(name)?;
    Ok(config::conf_dir()?
        .join("runtime")
        .join(format!("{name}.json")))
}
pub fn same(a: &Path, b: &Path) -> bool {
    a.to_string_lossy()
        .eq_ignore_ascii_case(&b.to_string_lossy())
}
impl ClientProcess {
    pub fn uptime(&self) -> u64 {
        (chrono::Utc::now().timestamp() + 11644473600).max(0) as u64
            - (self.created / 10000000)
                .min((chrono::Utc::now().timestamp() + 11644473600).max(0) as u64)
    }
    pub fn remember(pid: u32, name: &str, exe: &Path) -> Result<Self> {
        let p = Handle::open(pid, false)?.identity(pid)?;
        ensure!(same(&p.exe_path, exe), "进程路径不匹配");
        storage::write(&record(name)?, serde_json::to_vec(&p)?)?;
        Ok(p)
    }
    pub fn lookup(meta: &ConfigMeta) -> Result<Option<Self>> {
        let file = record(&meta.name)?;
        if !file.try_exists()? {
            return Ok(None);
        }
        let p: Self = serde_json::from_slice(&fs::read(file)?)?;
        let handle = match Handle::open(p.pid, false) {
            Ok(h) => h,
            Err(e) if e.raw_os_error() == Some(87) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        if unsafe { WaitForSingleObject(handle.0, 0) } == WAIT_OBJECT_0 {
            return Ok(None);
        }
        if handle.identity(p.pid)? != p {
            return Ok(None);
        }
        ensure!(
            same(&meta.executable()?, &p.exe_path),
            "{} 正在使用另一个版本，请先停止",
            meta.name
        );
        Ok(Some(p))
    }
    pub fn start(meta: &ConfigMeta) -> Result<Self> {
        let exe = meta.executable()?;
        ensure!(exe.is_file(), "缺少 {}，请在设置中安装", exe.display());
        let path = config::config_toml_path(&meta.name)?;
        let text = fs::read_to_string(&path)?;
        ensure!(
            config::validate_toml(&text)?.1 == meta.client,
            "客户端类型已变化，请重新扫描"
        );
        let out = runtime::open_log(&meta.name)?;
        let mut child = Command::new(&exe)
            .arg(meta.client.flag())
            .arg(&path)
            .current_dir(config::conf_dir()?)
            .creation_flags(0x08000000)
            .stdin(Stdio::null())
            .stderr(out.try_clone()?)
            .stdout(out)
            .spawn()
            .context("启动客户端失败")?;
        let p = match Self::remember(child.id(), &meta.name, &exe) {
            Ok(p) => p,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }
        };
        log::info!("[{}] 已启动 PID {}", meta.name, p.pid);
        Ok(p)
    }
    pub fn stop(&self) -> Result<()> {
        let handle = Handle::open(self.pid, true).context("没有终止权限或进程已退出")?;
        ensure!(
            handle.identity(self.pid)? == *self,
            "进程身份已变化，已取消停止"
        );
        unsafe {
            if TerminateProcess(handle.0, 0) == 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            ensure!(
                WaitForSingleObject(handle.0, 5000) == WAIT_OBJECT_0,
                "等待进程退出超时"
            );
        }
        Ok(())
    }
}
