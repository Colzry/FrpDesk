//! Native process identity and lifecycle. Always validate creation time and image
//! on the same handle used to terminate a recovered process.
use crate::{
    config::{self, ConfigMeta},
    process_snapshot::ProcessSnapshot,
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
        Self::lookup_inner(meta, None)
    }

    pub fn observe(meta: &ConfigMeta, snapshot: &mut ProcessSnapshot) -> Result<Option<Self>> {
        Self::lookup_inner(meta, Some(snapshot))
    }

    fn lookup_inner(
        meta: &ConfigMeta,
        snapshot: Option<&mut ProcessSnapshot>,
    ) -> Result<Option<Self>> {
        let file = record(&meta.name)?;
        if !file.try_exists()? {
            return Ok(None);
        }
        let p: Self = serde_json::from_slice(&fs::read(file)?)?;
        let handle = match Handle::open(p.pid, false) {
            Ok(h) => h,
            Err(e) if e.raw_os_error() == Some(87) => return Ok(None),
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                let Some(snapshot) = snapshot else {
                    return Err(e.into());
                };
                return Ok(snapshot.matches(&p, &meta.executable()?)?.then_some(p));
            }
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
    pub fn stop_from_desktop(&self, name: &str) -> Result<()> {
        match Handle::open(self.pid, true) {
            Ok(handle) => self.stop_verified(handle),
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                storage::valid(name)?;
                log::info!("[{name}] 请求管理员授权以停止跨账户实例");
                crate::service::run_elevated(&format!(
                    "--stop-client {name} {} {}",
                    self.pid, self.created
                ))
            }
            Err(e) => Err(e.into()),
        }
    }

    pub fn stop(&self) -> Result<()> {
        self.stop_verified(Handle::open(self.pid, true).context("无法打开客户端进程")?)
    }

    fn stop_verified(&self, handle: Handle) -> Result<()> {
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

/// Entry point for the short-lived admin helper. No caller-provided program paths.
/// The desktop holds the instance lock, so do not recursively dispatch a stop.
pub(crate) fn stop_managed(name: &str, pid: u32, created: u64) -> Result<()> {
    let meta = config::find(name)?;
    let client = ClientProcess::observe(&meta, &mut ProcessSnapshot::default())?
        .context("找不到匹配的运行记录，已取消停止")?;
    ensure!(
        client.pid == pid && client.created == created,
        "实例已更换进程，已取消停止"
    );
    let handle = match Handle::open(client.pid, true) {
        Ok(h) => h,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => open_service_client(&client)?,
        Err(e) => return Err(e.into()),
    };
    client.stop_verified(handle)?;
    log::info!("[{name}] 已停止跨账户实例");
    Ok(())
}

/// Only the isolated UAC helper may use its existing administrator privilege.
/// Restore the token before verifying identity and stopping the client.
fn open_service_client(client: &ClientProcess) -> Result<Handle> {
    use windows_sys::Win32::{Security::*, UI::Shell::IsUserAnAdmin};
    unsafe {
        ensure!(IsUserAnAdmin() != 0, "需要管理员授权才能停止服务账户的实例");
        let mut raw = 0;
        if OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut raw,
        ) == 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        let token = Handle(raw);
        let mut privilege = std::mem::zeroed::<TOKEN_PRIVILEGES>();
        privilege.PrivilegeCount = 1;
        if LookupPrivilegeValueW(
            std::ptr::null(),
            SE_DEBUG_NAME,
            &mut privilege.Privileges[0].Luid,
        ) == 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        privilege.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
        let mut previous = std::mem::zeroed::<TOKEN_PRIVILEGES>();
        let mut len = 0;
        if AdjustTokenPrivileges(
            token.0,
            0,
            &privilege,
            std::mem::size_of_val(&previous) as u32,
            &mut previous,
            &mut len,
        ) == 0
            || GetLastError() == ERROR_NOT_ALL_ASSIGNED
        {
            return Err(std::io::Error::last_os_error())
                .context("管理员账户没有跨账户进程控制权限");
        }
        let result = Handle::open(client.pid, true);
        if AdjustTokenPrivileges(
            token.0,
            0,
            &previous,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        ) == 0
        {
            return Err(std::io::Error::last_os_error()).context("恢复权限失败，已取消停止");
        }
        result.context("无法打开服务账户的客户端")
    }
}
