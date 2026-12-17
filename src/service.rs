//! Windows service lifecycle and supervisor.
use anyhow::{Context, Result};
use std::{
    env,
    ffi::OsString,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
static SERVICE_STOP_REQUESTED: AtomicBool = AtomicBool::new(false);
use windows_service::service::{
    ServiceAccess, ServiceControlAccept, ServiceErrorControl, ServiceExitCode, ServiceInfo,
    ServiceStartType, ServiceState, ServiceStatus, ServiceType,
};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
use windows_service::service_dispatcher;
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};

use crate::config;

pub const SERVICE_NAME: &str = "FrpcService";
pub const DISPLAY_NAME: &str = "FrpDesk Client Service";
pub const SERVICE_ARG: &str = "--service";

// =========================================================================
//  交互模式入口
// =========================================================================

/// 服务预检查结果
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PreCheckResult {
    Starting,
    Stopping,
    Pending,
    Unknown,
    Running,
    Stopped,
    DelayedStopped,
    StoppedUnverified,
    Manual,
    NotRegistered,
}

impl PreCheckResult {
    pub fn registered(self) -> bool {
        !matches!(self, Self::Unknown | Self::NotRegistered)
    }
    pub fn busy(self) -> bool {
        matches!(
            self,
            Self::Starting | Self::Stopping | Self::Pending | Self::Unknown
        )
    }

    pub fn display(self, guard: bool) -> ServiceDisplay {
        use ServiceDisplay as D;
        match self {
            Self::NotRegistered => D::Off,
            Self::Unknown => D::Unknown,
            Self::Starting => D::Starting,
            Self::Stopping => D::Stopping,
            Self::Pending => D::Changing,
            Self::Running if guard => D::Guarding,
            Self::Running => D::Launching,
            Self::DelayedStopped if guard => D::DelayedGuardStopped,
            Self::DelayedStopped => D::DelayedAutoStart,
            Self::Stopped | Self::Manual | Self::StoppedUnverified if guard => D::Interrupted,
            Self::StoppedUnverified => D::Unknown,
            Self::Stopped => D::AutoStart,
            Self::Manual => D::Manual,
        }
    }
}

/// 结合系统服务状态和守护设置，区分正常待机与守护中断。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceDisplay {
    Off,
    AutoStart,
    DelayedAutoStart,
    DelayedGuardStopped,
    Manual,
    Guarding,
    Interrupted,
    Starting,
    Stopping,
    Launching,
    Changing,
    Unknown,
}
impl ServiceDisplay {
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "未启用",
            Self::AutoStart => "已启用开机自启",
            Self::DelayedAutoStart => "已设延迟自启",
            Self::DelayedGuardStopped => "守护未运行",
            Self::Manual => "未启用自启",
            Self::Guarding => "守护运行中",
            Self::Interrupted => "守护异常",
            Self::Starting => "正在启动",
            Self::Stopping => "正在停止",
            Self::Launching => "执行自启中",
            Self::Changing => "状态切换中",
            Self::Unknown => "状态未知",
        }
    }
    pub fn hint(self) -> &'static str {
        match self {
            Self::Off => "尚未注册 Windows 服务。仍可在配置列表手动启动客户端。",
            Self::DelayedAutoStart => "已启用延迟自启。开机后可能需要等待几分钟，执行完成后服务会停止。可点击「立即执行自启」跳过等待。",
            Self::DelayedGuardStopped => "守护尚未运行。已启用延迟自启，刚开机时可能需要等待几分钟。若已手动停止或不想等待，请点击「立即启动守护」。",
            Self::AutoStart => {
                "开机时会启动勾选「开机自启动」的实例。任务完成后服务正常退出，客户端可继续运行。"
            }
            Self::Manual => {
                "服务已注册，但 Windows 未设为自动启动。可通过「修复服务」恢复开机自启。"
            }
            Self::Guarding => "服务正在监控启用了开机自启动的实例。手动停止的实例不会自动重启。",
            Self::Interrupted => {
                "进程守护已开启，但服务已停止。点击「恢复守护」重新启动服务，或关闭守护开关。"
            }
            Self::Starting => "正在启动 Windows 服务，请稍候。",
            Self::Stopping => "正在停止 Windows 服务，已启动的客户端将继续运行。",
            Self::Launching => "正在检查自启实例。启动后 30 秒内退出会自动重试，最多重试 5 次。检查完成后服务自动退出。",
            Self::Changing => "Windows 服务状态正在变化，请稍候。",
            Self::Unknown => "无法读取 Windows 服务状态，请检查服务访问权限。",
        }
    }
}

/// 检查服务状态并启动 GUI
pub fn check_and_run_app() -> Result<()> {
    let pre_check = read_status();
    crate::app::run_app(pre_check);
    Ok(())
}

pub fn read_status() -> PreCheckResult {
    check_service_status().unwrap_or_else(|e| {
        log::warn!("无法查询服务状态：{e:#}");
        PreCheckResult::Unknown
    })
}

// 以 SCM 的实际设置为准。服务停止时无法仅凭状态判断是否仍在等待开机调度。
fn stopped_status() -> Result<PreCheckResult> {
    use windows_sys::Win32::System::Services::{
        QueryServiceConfig2W, SERVICE_CONFIG_DELAYED_AUTO_START_INFO,
        SERVICE_DELAYED_AUTO_START_INFO,
    };
    let service = open(ServiceAccess::QUERY_CONFIG)?;
    if service.query_config()?.start_type != ServiceStartType::AutoStart {
        return Ok(PreCheckResult::Manual);
    }
    let mut info = SERVICE_DELAYED_AUTO_START_INFO {
        fDelayedAutostart: 0,
    };
    let mut needed = 0;
    // SAFETY: service owns the handle and info is the fixed-size output for this info level.
    let ok = unsafe {
        QueryServiceConfig2W(
            service.raw_handle() as _,
            SERVICE_CONFIG_DELAYED_AUTO_START_INFO,
            std::ptr::addr_of_mut!(info).cast(),
            std::mem::size_of_val(&info) as u32,
            &mut needed,
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(if info.fDelayedAutostart != 0 {
        PreCheckResult::DelayedStopped
    } else {
        PreCheckResult::Stopped
    })
}

fn check_service_status() -> Result<PreCheckResult> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
    let service = match manager.open_service(SERVICE_NAME, ServiceAccess::QUERY_STATUS) {
        Ok(service) => service,
        Err(windows_service::Error::Winapi(e)) if e.raw_os_error() == Some(1060) => {
            return Ok(PreCheckResult::NotRegistered)
        }
        Err(e) => return Err(e.into()),
    };
    Ok(match service.query_status()?.current_state {
        ServiceState::Running => PreCheckResult::Running,
        ServiceState::Stopped => stopped_status().unwrap_or(PreCheckResult::StoppedUnverified),
        ServiceState::StartPending => PreCheckResult::Starting,
        ServiceState::StopPending => PreCheckResult::Stopping,
        _ => PreCheckResult::Pending,
    })
}

/// 仅创建新服务，避免误删同名服务及其账户和恢复设置。
pub(crate) fn install_service() -> Result<()> {
    anyhow::ensure!(
        check_service_status()? == PreCheckResult::NotRegistered,
        "同名服务已存在，已保留原服务"
    );
    let manager =
        ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CREATE_SERVICE)
            .context("无法注册服务，请以管理员身份运行")?;
    prepare_account()?;
    let service = manager
        .create_service(
            &info()?,
            ServiceAccess::CHANGE_CONFIG | ServiceAccess::START | ServiceAccess::DELETE,
        )
        .context("无法创建服务")?;
    if let Err(e) = configure(&service) {
        service.delete()?;
        return Err(e);
    }
    if let Err(e) = service
        .set_description("启动 FrpDesk 中启用自启动的 frpc 和 rathole 客户端，并按设置守护进程。")
    {
        log::warn!("无法设置服务说明：{e}");
    }
    log::info!("服务 {} 已成功注册（重启电脑后生效）", SERVICE_NAME);

    Ok(())
}

/// 注销 Windows 服务（先停止再删除）
pub(crate) fn uninstall_service() -> Result<()> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
    let service = manager
        .open_service(
            SERVICE_NAME,
            ServiceAccess::QUERY_STATUS | ServiceAccess::STOP | ServiceAccess::DELETE,
        )
        .context("无法注销服务，请以管理员身份运行")?;
    stop_service_if_running(&service)?;
    service.delete().context("无法删除服务")?;
    log::info!("服务 {} 已删除", SERVICE_NAME);
    Ok(())
}

/// 启动 Windows 服务
pub(crate) fn start_service() -> Result<()> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
    let service = manager.open_service(
        SERVICE_NAME,
        ServiceAccess::START | ServiceAccess::QUERY_STATUS,
    )?;
    let status = service.query_status()?;
    if status.current_state == ServiceState::Running {
        log::info!("服务 {} 已在运行", SERVICE_NAME);
        return Ok(());
    }
    if status.current_state != ServiceState::StartPending {
        service.start(&[] as &[&str]).context("无法启动服务")?;
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        match service.query_status()?.current_state {
            ServiceState::Running => break,
            ServiceState::Stopped if !config::load_settings().process_guard => break,
            ServiceState::StartPending if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(200))
            }
            state => anyhow::bail!("服务未进入运行状态：{state:?}"),
        }
    }
    log::info!("服务 {} 已启动", SERVICE_NAME);
    Ok(())
}

/// 停止 Windows 服务
pub(crate) fn stop_service() -> Result<()> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?;
    let service = manager.open_service(
        SERVICE_NAME,
        ServiceAccess::STOP | ServiceAccess::QUERY_STATUS,
    )?;
    stop_service_if_running(&service)
}

/// 重启 Windows 服务（先停止再启动，不影响已运行的客户端进程）
#[allow(dead_code)]
pub(crate) fn restart_service() -> Result<()> {
    stop_service()?;
    std::thread::sleep(Duration::from_millis(500));
    start_service()
}

/// 如果服务正在运行则停止它
fn stop_service_if_running(service: &windows_service::service::Service) -> Result<()> {
    let status = service.query_status()?;
    if status.current_state == ServiceState::Stopped {
        return Ok(());
    }
    if status.current_state != ServiceState::StopPending {
        service.stop().context("无法停止服务")?;
    }
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let status = service.query_status()?;
        if status.current_state == ServiceState::Stopped {
            return Ok(());
        }
        if std::time::Instant::now() > deadline {
            return Err(anyhow::anyhow!("服务停止超时"));
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}

// =========================================================================
//  服务模式（由 SCM 启动）
// =========================================================================

extern "system" fn service_main(_arguments: u32, _argv: *mut *mut u16) {
    if let Err(e) = run_service() {
        log::error!("服务运行失败: {:?}", e);
    }
}

pub fn run_service_dispatcher() -> Result<()> {
    service_dispatcher::start(SERVICE_NAME, service_main)?;
    Ok(())
}

fn run_service() -> Result<()> {
    SERVICE_STOP_REQUESTED.store(false, Ordering::SeqCst);
    let status_handle =
        service_control_handler::register(SERVICE_NAME, |control_event| match control_event {
            windows_service::service::ServiceControl::Stop
            | windows_service::service::ServiceControl::Shutdown => {
                SERVICE_STOP_REQUESTED.store(true, Ordering::SeqCst);
                ServiceControlHandlerResult::NoError
            }
            _ => ServiceControlHandlerResult::NotImplemented,
        })
        .context("无法注册服务控制处理程序")?;
    set_service_status(&status_handle, ServiceState::StartPending)?;

    let manager = Arc::new(Mutex::new(crate::manager::Supervisor::default()));
    let guard = config::load_settings().process_guard;
    // Manual Stop must also cancel pending retries during one-shot startup.
    crate::ipc::listen(manager.clone())?;
    manager.lock().unwrap().boot(guard)?;
    set_service_status(&status_handle, ServiceState::Running)?;
    while !SERVICE_STOP_REQUESTED.load(Ordering::SeqCst) && manager.lock().unwrap().needs_tick() {
        std::thread::sleep(Duration::from_secs(1));
        if !SERVICE_STOP_REQUESTED.load(Ordering::SeqCst) {
            manager.lock().unwrap().tick();
        }
    }
    set_service_status(&status_handle, ServiceState::Stopped)
}
fn set_service_status(
    handle: &windows_service::service_control_handler::ServiceStatusHandle,
    state: ServiceState,
) -> Result<()> {
    let mut controls = ServiceControlAccept::empty();
    if state == ServiceState::Running {
        controls = ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN;
    }
    handle.set_service_status(ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: state,
        controls_accepted: controls,
        exit_code: ServiceExitCode::Win32(0),
        checkpoint: u32::from(state == ServiceState::StartPending),
        wait_hint: if state == ServiceState::StartPending {
            Duration::from_secs(20)
        } else {
            Duration::ZERO
        },
        process_id: None,
    })?;
    Ok(())
}
fn info() -> Result<ServiceInfo> {
    Ok(ServiceInfo {
        name: OsString::from(SERVICE_NAME),
        display_name: OsString::from(DISPLAY_NAME),
        service_type: ServiceType::OWN_PROCESS,
        start_type: ServiceStartType::AutoStart,
        error_control: ServiceErrorControl::Normal,
        executable_path: env::current_exe()?,
        launch_arguments: vec![OsString::from(SERVICE_ARG)],
        dependencies: vec![],
        account_name: Some(OsString::from(r"NT AUTHORITY\LocalService")),
        account_password: None,
    })
}

fn open(access: ServiceAccess) -> Result<windows_service::service::Service> {
    Ok(
        ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?
            .open_service(SERVICE_NAME, access)?,
    )
}
#[cfg(not(test))]
pub fn service_pid() -> Result<Option<u32>> {
    Ok(open(ServiceAccess::QUERY_STATUS)?
        .query_status()?
        .process_id)
}
pub fn path_changed() -> Result<bool> {
    let cfg = open(ServiceAccess::QUERY_CONFIG)?.query_config()?;
    anyhow::ensure!(
        matches!(
            cfg.display_name.to_str(),
            Some("FrpDesk Client Service" | "FRP Client Service")
        ),
        "同名服务不属于 FrpDesk"
    );
    let txt = cfg.executable_path.to_string_lossy();
    let command = txt
        .trim()
        .strip_suffix(SERVICE_ARG)
        .context("同名服务不属于 FrpDesk")?
        .trim()
        .trim_matches('"');
    Ok(!crate::client_process::same(
        std::path::Path::new(command),
        &env::current_exe()?,
    ))
}
fn prepare_account() -> Result<()> {
    use std::os::windows::fs::MetadataExt;
    use std::os::windows::process::CommandExt;
    let base = config::conf_dir()?.with_file_name("logs");
    let acl = std::path::PathBuf::from(env::var_os("SystemRoot").context("找不到系统目录")?)
        .join("System32/icacls.exe");
    let root = env::current_exe()?.parent().unwrap().to_owned();
    for (p, perm) in [
        (root, "RX"),
        (env::current_exe()?, "RX"),
        (config::bin_dir()?, "(OI)(CI)RX"),
        (config::conf_dir()?, "(OI)(CI)RX"),
        (base, "(OI)(CI)M"),
        (config::conf_dir()?.join("runtime"), "(OI)(CI)M"),
    ] {
        if !p.exists() {
            std::fs::create_dir_all(&p)?;
        }
        anyhow::ensure!(
            p.symlink_metadata()?.file_attributes() & 0x400 == 0,
            "不支持重解析目录"
        );
        let status = std::process::Command::new(&acl)
            .arg(&p)
            .arg("/grant")
            .arg(format!("*S-1-5-19:{perm}"))
            .creation_flags(0x08000000)
            .output()?;
        anyhow::ensure!(
            status.status.success(),
            "无法配置 LocalService 权限：{}",
            p.display()
        );
    }
    Ok(())
}
fn configure(s: &windows_service::service::Service) -> Result<()> {
    use windows_service::service::{
        ServiceAction, ServiceActionType, ServiceFailureActions, ServiceFailureResetPeriod,
    };
    s.set_delayed_auto_start(config::load_settings().delayed)?;
    s.update_failure_actions(ServiceFailureActions {
        reset_period: ServiceFailureResetPeriod::After(Duration::from_secs(86400)),
        reboot_msg: None,
        command: None,
        actions: Some(
            [10, 30, 120, 0]
                .into_iter()
                .map(|secs| ServiceAction {
                    action_type: if secs == 0 {
                        ServiceActionType::None
                    } else {
                        ServiceActionType::Restart
                    },
                    delay: Duration::from_secs(secs),
                })
                .collect(),
        ),
    })?;
    Ok(())
}
pub fn admin(action: &str) -> Result<()> {
    if action == "install" {
        return install_service();
    }
    let changed = path_changed()?;
    anyhow::ensure!(!changed || action == "repair", "服务路径不匹配，请先修复");
    match action {
        "uninstall" => uninstall_service(),
        "start" => start_service(),
        "stop" => stop_service(),
        "restart" => restart_service(),
        "repair" => {
            let s = open(
                ServiceAccess::CHANGE_CONFIG
                    | ServiceAccess::QUERY_STATUS
                    | ServiceAccess::STOP
                    | ServiceAccess::START,
            )?;
            let running = s.query_status()?.current_state == ServiceState::Running;
            prepare_account()?;
            stop_service_if_running(&s)?;
            s.change_config(&info()?)?;
            configure(&s)?;
            if running {
                start_service()?
            }
            Ok(())
        }
        "delay" => {
            open(ServiceAccess::CHANGE_CONFIG)?
                .set_delayed_auto_start(config::load_settings().delayed)?;
            Ok(())
        }
        _ => anyhow::bail!("未知服务操作"),
    }
}
pub fn manage(action: &'static str) -> Result<()> {
    if unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() } != 0 {
        return admin(action);
    }
    run_elevated(&format!("--scm {action}"))
}

// Only launch this executable. Instance names are validated before interpolation.
pub(crate) fn run_elevated(parameters: &str) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::{Foundation::*, System::Threading::*, UI::Shell::*};
    let exe: Vec<u16> = env::current_exe()?
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect();
    let verb: Vec<u16> = "runas".encode_utf16().chain([0]).collect();
    let args: Vec<u16> = parameters.encode_utf16().chain([0]).collect();
    unsafe {
        let mut sh: SHELLEXECUTEINFOW = std::mem::zeroed();
        sh.cbSize = std::mem::size_of_val(&sh) as u32;
        sh.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
        sh.lpVerb = verb.as_ptr();
        sh.lpFile = exe.as_ptr();
        sh.lpParameters = args.as_ptr();
        if ShellExecuteExW(&mut sh) == 0 {
            let err = std::io::Error::last_os_error();
            anyhow::ensure!(
                err.raw_os_error() != Some(ERROR_CANCELLED as i32),
                "已取消管理员授权"
            );
            return Err(err.into());
        }
        anyhow::ensure!(sh.hProcess != 0, "未获取到授权进程");
        let mut code = 1;
        let wait = WaitForSingleObject(sh.hProcess, 60000);
        let exited = wait == WAIT_OBJECT_0 && GetExitCodeProcess(sh.hProcess, &mut code) != 0;
        CloseHandle(sh.hProcess);
        anyhow::ensure!(exited, "等待授权操作超时或失败，请刷新状态");
        anyhow::ensure!(code == 0, "授权操作失败，请查看管理器日志");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{PreCheckResult as S, ServiceDisplay as D};
    #[test]
    fn stopped_service_depends_on_mode() {
        assert_eq!(S::Stopped.display(false), D::AutoStart);
        assert_eq!(S::Stopped.display(true), D::Interrupted);
        assert_eq!(S::Manual.display(false), D::Manual);
        assert_eq!(S::Manual.display(true), D::Interrupted);
        assert_eq!(S::StoppedUnverified.display(false), D::Unknown);
        assert_eq!(S::StoppedUnverified.display(true), D::Interrupted);
        assert_eq!(S::Running.display(true), D::Guarding);
        assert_eq!(S::Running.display(false), D::Launching);
    }
    #[test]
    fn delayed_start_does_not_imply_guard_failure_or_success() {
        assert_eq!(S::DelayedStopped.display(false), D::DelayedAutoStart);
        assert_eq!(S::DelayedStopped.display(true), D::DelayedGuardStopped);
        assert!(S::DelayedStopped.registered());
        assert!(!S::DelayedStopped.busy());
    }

    #[test]
    fn transitions_and_unknown_are_not_guard_failures() {
        for enabled in [false, true] {
            for (raw, expected) in [
                (S::Starting, D::Starting),
                (S::Stopping, D::Stopping),
                (S::Pending, D::Changing),
                (S::Unknown, D::Unknown),
            ] {
                assert_eq!(raw.display(enabled), expected);
                assert!(raw.busy());
            }
            assert_eq!(S::NotRegistered.display(enabled), D::Off);
        }
    }
}
