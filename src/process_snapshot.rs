//! Read-only identity check for service-owned children after the service exits.
//! A snapshot never grants control of a process. Stop still verifies a live handle.
use crate::client_process::{same, ClientProcess};
use anyhow::{ensure, Context, Result};
use ntapi::ntexapi::{
    NtQuerySystemInformation, SystemProcessIdInformation, SystemProcessInformation,
    SYSTEM_PROCESS_ID_INFORMATION, SYSTEM_PROCESS_INFORMATION,
};
use std::{
    collections::HashMap,
    ffi::OsString,
    fs::File,
    mem::{offset_of, size_of},
    os::windows::{ffi::OsStringExt, io::AsRawHandle},
    path::{Path, PathBuf},
};
use windows_sys::Win32::{
    Foundation::{STATUS_INFO_LENGTH_MISMATCH, STATUS_INVALID_CID},
    Storage::FileSystem::{GetFinalPathNameByHandleW, VOLUME_NAME_NT},
};

// Lazily populated once per refresh, even with many service-owned clients.
#[derive(Default)]
pub struct ProcessSnapshot(Option<HashMap<u32, u64>>);

impl ProcessSnapshot {
    pub fn matches(&mut self, saved: &ClientProcess, expected: &Path) -> Result<bool> {
        if self.0.is_none() {
            self.0 = Some(creation_times()?);
        }
        if self.0.as_ref().and_then(|m| m.get(&saved.pid)) != Some(&saved.created) {
            return Ok(false);
        }
        let Some(image) = image_path(saved.pid)? else {
            return Ok(false);
        };
        ensure!(
            same(&saved.exe_path, expected),
            "运行记录与配置的客户端路径不一致"
        );
        ensure!(
            same(&image, &native_path(expected)?),
            "进程映像与配置的客户端路径不一致"
        );
        Ok(true)
    }
}

fn creation_times() -> Result<HashMap<u32, u64>> {
    let mut buf = vec![0u64; 128 * 1024];
    let mut used = 0;
    loop {
        let bytes = size_of_val(buf.as_slice());
        // SAFETY: the aligned, initialized buffer remains live throughout the query.
        let status = unsafe {
            NtQuerySystemInformation(
                SystemProcessInformation,
                buf.as_mut_ptr().cast(),
                bytes as u32,
                &mut used,
            )
        };
        if status == STATUS_INFO_LENGTH_MISMATCH {
            let next = (bytes * 2).max(used as usize);
            ensure!(next <= 64 * 1024 * 1024, "进程快照过大");
            buf.resize(next.div_ceil(8), 0);
            continue;
        }
        ensure!(
            status == 0 && used > 0 && used as usize <= bytes,
            "无法读取进程快照（{status:#x}）"
        );
        break;
    }
    // Only copy scalar fields. Do not follow variable-length names or thread arrays.
    let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), used as usize) };
    parse_times(bytes)
}

fn parse_times(mut bytes: &[u8]) -> Result<HashMap<u32, u64>> {
    type Entry = SYSTEM_PROCESS_INFORMATION;
    const HEADER: usize = offset_of!(Entry, Threads);
    const CREATED: usize = offset_of!(Entry, CreateTime);
    const PID: usize = offset_of!(Entry, UniqueProcessId);
    let mut times = HashMap::new();
    loop {
        ensure!(bytes.len() >= HEADER, "进程快照不完整");
        let next = u32::from_ne_bytes(bytes[..4].try_into()?) as usize;
        let pid = usize::from_ne_bytes(bytes[PID..PID + size_of::<usize>()].try_into()?);
        let time = u64::from_ne_bytes(bytes[CREATED..CREATED + 8].try_into()?);
        if pid != 0 && time != 0 {
            times.insert(pid.try_into()?, time);
        }
        if next == 0 {
            return Ok(times);
        }
        ensure!(next >= HEADER && next < bytes.len(), "进程快照偏移无效");
        bytes = &bytes[next..];
    }
}

fn image_path(pid: u32) -> Result<Option<PathBuf>> {
    let mut buf = vec![0u16; (u16::MAX / 2) as usize];
    // SAFETY: the structure contains only integers and pointers. ImageName points
    // to a writable UTF-16 buffer; MaximumLength and Length are byte counts.
    let mut info: SYSTEM_PROCESS_ID_INFORMATION = unsafe { std::mem::zeroed() };
    info.ProcessId = pid as usize as _;
    info.ImageName.Buffer = buf.as_mut_ptr();
    info.ImageName.MaximumLength = (buf.len() * 2) as u16;
    let status = unsafe {
        NtQuerySystemInformation(
            SystemProcessIdInformation,
            std::ptr::addr_of_mut!(info).cast(),
            size_of_val(&info) as u32,
            std::ptr::null_mut(),
        )
    };
    if status == STATUS_INVALID_CID {
        return Ok(None);
    }
    let len = info.ImageName.Length as usize;
    ensure!(
        status == 0 && len > 0 && len % 2 == 0 && len <= buf.len() * 2,
        "无法核对客户端映像路径（{status:#x}）"
    );
    Ok(Some(OsString::from_wide(&buf[..len / 2]).into()))
}

fn native_path(path: &Path) -> Result<PathBuf> {
    let file = File::open(path).context("无法读取客户端程序路径")?;
    let mut buf = vec![0u16; 32768];
    // SAFETY: file owns the handle; the length is in UTF-16 code units.
    let len = unsafe {
        GetFinalPathNameByHandleW(
            file.as_raw_handle() as _,
            buf.as_mut_ptr(),
            buf.len() as u32,
            VOLUME_NAME_NT,
        )
    } as usize;
    if len == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    ensure!(len < buf.len(), "客户端程序路径过长");
    Ok(OsString::from_wide(&buf[..len]).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_checks_creation_and_both_paths() -> Result<()> {
        let exe = std::env::current_exe()?;
        let pid = std::process::id();
        let mut ft = [windows_sys::Win32::Foundation::FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        }; 4];
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
        assert_ne!(
            unsafe {
                GetProcessTimes(
                    GetCurrentProcess(),
                    &mut ft[0],
                    &mut ft[1],
                    &mut ft[2],
                    &mut ft[3],
                )
            },
            0
        );
        let mut record = ClientProcess {
            pid,
            created: (u64::from(ft[0].dwHighDateTime) << 32) | u64::from(ft[0].dwLowDateTime),
            exe_path: exe.clone(),
        };
        let mut snapshot = ProcessSnapshot::default();
        assert!(snapshot.matches(&record, &exe)?);
        record.created += 1;
        assert!(!snapshot.matches(&record, &exe)?);
        record.created -= 1;
        let other = tempfile::NamedTempFile::new()?;
        assert!(snapshot.matches(&record, other.path()).is_err());
        record.exe_path = other.path().to_owned();
        assert!(snapshot.matches(&record, other.path()).is_err());
        Ok(())
    }

    #[test]
    fn rejects_truncated_entries_and_invalid_offsets() {
        assert!(parse_times(&[0; 10]).is_err());
        let mut bytes = vec![0; size_of::<SYSTEM_PROCESS_INFORMATION>()];
        for offset in [1u32, bytes.len() as u32, u32::MAX] {
            bytes[..4].copy_from_slice(&offset.to_ne_bytes());
            assert!(parse_times(&bytes).is_err());
        }
    }
}
