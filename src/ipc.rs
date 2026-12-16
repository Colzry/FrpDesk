//! Local, authenticated service commands. No caller-supplied paths or PIDs.
use crate::{
    client_process::ClientProcess,
    manager::{Action, Supervisor},
};
use anyhow::{ensure, Context, Result};
use std::{
    fs::File,
    io::{Read, Write},
    os::windows::io::FromRawHandle,
    sync::{Arc, Mutex},
    time::Duration,
};
use windows_sys::Win32::{
    Foundation::*,
    Security::{Authorization::*, SECURITY_ATTRIBUTES},
    Storage::FileSystem::*,
    System::Pipes::*,
};
type Reply = std::result::Result<Option<ClientProcess>, String>;
fn endpoint() -> String {
    #[cfg(test)]
    return format!(r"\\.\pipe\FrpDesk.test.{}", std::process::id());
    #[cfg(not(test))]
    r"\\.\pipe\FrpDesk.Manager.v2".into()
}
fn address() -> Vec<u16> {
    endpoint().encode_utf16().chain([0]).collect()
}
fn expected_server() -> Result<Option<u32>> {
    #[cfg(test)]
    return Ok(Some(std::process::id()));
    #[cfg(not(test))]
    crate::service::service_pid()
}

pub fn request(name: &str, action: Action) -> Result<Option<ClientProcess>> {
    use std::os::windows::fs::OpenOptionsExt;
    let bytes = serde_json::to_vec(&(name, action))?;
    let mut stream = None;
    for _ in 0..100 {
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION)
            .open(endpoint())
        {
            Ok(f) => {
                stream = Some(f);
                break;
            }
            Err(e) if matches!(e.raw_os_error(), Some(231 | 2)) => {
                std::thread::sleep(Duration::from_millis(60))
            }
            Err(e) => return Err(e).context("服务控制需要管理员权限"),
        }
    }
    let mut f = stream.context("服务未响应，请检查服务路径和版本")?;
    use std::os::windows::io::AsRawHandle;
    let mut pid = 0;
    ensure!(
        unsafe { GetNamedPipeServerProcessId(f.as_raw_handle() as _, &mut pid) } != 0
            && expected_server()? == Some(pid),
        "服务身份校验失败"
    );
    f.write_all(&bytes)?;
    let deadline = std::time::Instant::now() + Duration::from_secs(12);
    loop {
        let mut available = 0;
        if unsafe {
            PeekNamedPipe(
                f.as_raw_handle() as _,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                &mut available,
                std::ptr::null_mut(),
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        if available > 0 {
            break;
        }
        ensure!(
            std::time::Instant::now() < deadline,
            "等待服务回执超时，请刷新实例状态"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut reply = vec![0; 16384];
    let n = f.read(&mut reply)?;
    serde_json::from_slice::<Reply>(&reply[..n])?.map_err(anyhow::Error::msg)
}
// Resolve the owner from the installed executable, never from a client request.
fn owner_rule() -> String {
    use std::{os::windows::ffi::OsStrExt, ptr::null_mut};
    let Ok(exe) = std::env::current_exe() else {
        return String::new();
    };
    let path: Vec<u16> = exe.as_os_str().encode_wide().chain([0]).collect();
    unsafe {
        let mut sd = null_mut();
        let mut owner = null_mut();
        if GetNamedSecurityInfoW(
            path.as_ptr(),
            SE_FILE_OBJECT,
            windows_sys::Win32::Security::OWNER_SECURITY_INFORMATION,
            &mut owner,
            null_mut(),
            null_mut(),
            null_mut(),
            &mut sd,
        ) != 0
        {
            return String::new();
        }
        let mut ptr = null_mut();
        let ok = ConvertSidToStringSidW(owner, &mut ptr);
        LocalFree(sd);
        if ok == 0 {
            return String::new();
        }
        let mut len = 0;
        while *ptr.add(len) != 0 {
            len += 1;
        }
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
        LocalFree(ptr as _);
        if sid.starts_with("S-1-5-21-") || sid.starts_with("S-1-12-1-") {
            format!("(A;;GRGW;;;{sid})")
        } else {
            String::new()
        }
    }
}
fn pipe() -> Result<File> {
    let sddl: Vec<u16> = format!("D:P(A;;GA;;;SY)(A;;GA;;;LS)(A;;GA;;;BA){}", owner_rule())
        .encode_utf16()
        .chain([0])
        .collect();
    unsafe {
        let mut sd = std::ptr::null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            1,
            &mut sd,
            std::ptr::null_mut(),
        ) == 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd,
            bInheritHandle: 0,
        };
        let h = CreateNamedPipeW(
            address().as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            16384,
            2048,
            0,
            &sa,
        );
        let error = std::io::Error::last_os_error();
        LocalFree(sd);
        if h == INVALID_HANDLE_VALUE {
            return Err(error.into());
        }
        Ok(File::from_raw_handle(h as _))
    }
}
pub fn listen(manager: Arc<Mutex<Supervisor>>) -> Result<()> {
    use std::os::windows::io::AsRawHandle;
    let mut file = pipe()?;
    std::thread::spawn(move || {
        let h = file.as_raw_handle() as HANDLE;
        loop {
            if unsafe { ConnectNamedPipe(h, std::ptr::null_mut()) } == 0
                && unsafe { GetLastError() } != ERROR_PIPE_CONNECTED
            {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            let result = (|| -> Result<()> {
                let mut buf = [0; 2048];
                let n = file.read(&mut buf)?;
                let (name, action): (String, Action) = serde_json::from_slice(&buf[..n])?;
                let reply: Reply = manager
                    .lock()
                    .map_err(|_| anyhow::anyhow!("守护异常"))?
                    .apply(&name, action)
                    .map_err(|e| format!("{e:#}"));
                file.write_all(&serde_json::to_vec(&reply)?)?;
                if unsafe { FlushFileBuffers(h) } == 0 {
                    return Err(std::io::Error::last_os_error().into());
                }
                Ok(())
            })();
            if let Err(e) = result {
                log::warn!("服务通信失败：{e}");
            }
            unsafe {
                DisconnectNamedPipe(h);
            }
        }
    });
    Ok(())
}

#[test]
fn local_pipe_acknowledges_rejected_request() -> Result<()> {
    let manager = Arc::new(Mutex::new(Supervisor::default()));
    listen(manager)?;
    let failure = request("never-created", Action::Inspect).unwrap_err();
    ensure!(failure.to_string().contains("配置不存在"), "{failure:#}");
    Ok(())
}
