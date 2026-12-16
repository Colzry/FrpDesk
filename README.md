# FrpDesk

在 Windows 上用一个窗口管理多个 [frpc](https://github.com/fatedier/frp) 和 [rathole](https://github.com/rathole-org/rathole) 客户端实例。FrpDesk 使用 Rust 和 [GPUI Kit](https://github.com/longbridge/gpui-kit) 构建，提供配置编辑、版本管理、实时日志和可选的 Windows 服务。

[下载 Windows x64 版](https://github.com/Colzry/FrpDesk/releases/latest) · [v1.5.0 更新说明](releases/v1.5.0.md) · [首次使用](#首次使用) · [从旧版升级](#从旧版升级) · [Windows 服务](#windows-服务) · [源码编译](#编译)

![FrpDesk v1.5.0 配置列表，展示 frpc 和 rathole 的运行状态、地址及端口](image/config.png)

> 截图中的地址、进程、日志、版本和服务状态均为演示数据。FrpDesk 管理本机客户端，使用前需准备好对应的 frps 或 rathole 服务端。

## 首次使用

1. 在 [Releases](https://github.com/Colzry/FrpDesk/releases/latest) 的 **Assets** 中下载 `frpdesk.exe`。放入当前用户可写、其他普通用户无法修改的独立目录，双击运行。程序会在同级目录保存配置、客户端和日志。
2. 打开 **设置 → 客户端与更新**，在 frpc 或 rathole 一栏点击「获取版本」，选择版本后点击「下载安装」并确认。只需安装你要使用的客户端。
3. 回到 **配置**，点击「+ frpc」或「+ rathole」。填写唯一的配置名称，按下方示例修改参数。已有 TOML 文件可直接点击「导入 TOML」。
4. 点击「校验配置」，确认通过后保存。在配置卡片上点击 ▶ 启动，进入「详情 / 日志」查看连接情况，再从实际访问端验证服务是否可用。

手动启动无需注册 Windows 服务。需要开机运行时，请勾选配置中的「开机自启动」，再按 [Windows 服务](#windows-服务) 一节完成注册。

## 配置示例

两种客户端共用配置名称。保存时，FrpDesk 根据 `[client]` 识别 rathole 配置，其余按 frpc 处理。请替换示例地址和令牌，并确认本地服务已在对应端口监听。

### frpc

将本机 `127.0.0.1:8080` 映射到 frps 所在主机的 TCP 端口 `18080`。`serverPort` 用于连接 frps，`remotePort` 是访问映射服务的端口。

```toml
serverAddr = "example.com"
serverPort = 7000

auth.method = "token"
auth.token = "replace-me"

[[proxies]]
name = "web"
type = "tcp"
localIP = "127.0.0.1"
localPort = 8080
remotePort = 18080
```

### rathole

`remote_addr` 是 rathole 服务端的连接地址。`web` 和 `token` 须与服务端配置匹配。对外监听端口由服务端指定，因此客户端卡片显示本地端口。

```toml
[client]
remote_addr = "example.com:2333"

[client.services.web]
type = "tcp"
token = "replace-me"
local_addr = "127.0.0.1:8080"
```

<details>
<summary>查看 TOML 编辑器截图</summary>

![添加配置时自动填入 frpc 示例](image/editor.png)

</details>

## 从旧版升级

**已下载早期 v1.5.0 的用户请重新下载。** 本次沿用版本号，修复了注册、修复或注销 Windows 服务以及清空实例日志时，确认弹窗可能导致程序闪退的问题。修复版在 FrpDesk 窗口内显示确认框。请退出旧程序后替换 `frpdesk.exe`，保留原有配置和客户端目录。

### 从 1.4.x 迁移

- 先停止旧版服务和所有客户端实例，退出管理器。备份程序、`conf/` 和 `bin/` 后，在原目录替换 `frpdesk.exe`。新版使用带进程创建时间的运行记录，不会接管旧版或手动启动、没有记录的进程。
- 保留原有 `conf/` 和 `bin/`。旧元数据默认为 frpc，未指定版本的配置继续使用 `bin/frpc.exe` 或 `bin/rathole.exe`。
- 如已注册旧服务，在「设置 → Windows 服务」中确认安装位置后使用「修复服务」，使原服务使用新的运行账户、启动参数和故障恢复策略。修复会改变原服务账户。先记录手动配置的服务参数。

## 设置导航

| 页签 | 可用操作 |
| --- | --- |
| 常规 | 切换主题、关闭到托盘、退出时停止实例、异常通知、调整日志级别和打开日志目录 |
| 客户端与更新 | 分别管理 frpc 和 rathole 的默认版本及本地缓存，选择仅手动、启动时或每天检查更新 |
| Windows 服务 | 查看服务状态、注册或启停服务、设置进程守护和延迟自启，已注册时可修复或注销服务 |

本次运行期间，重新进入设置会回到上次打开的页签。点击侧边栏底部的服务状态可直接进入「Windows 服务」。

<details>
<summary>常规设置</summary>

![常规设置](image/settings.png)

</details>

## 客户端版本管理

首次安装时点击「获取版本」，默认选择可用的最新稳定版。已安装时点击「检查更新」，如有更高版本会弹窗询问。取消后保留当前程序和运行状态。选择列表中的其他版本并点击「切换版本」可以升级或降级。旧版本可能不支持当前 TOML 格式，切换前请确认兼容性。

frpc 与 rathole 分别使用 `bin/frpc.exe` 和 `bin/rathole.exe`。默认版本用于所有未固定版本的配置。下载和解压先在临时文件中完成。若 GitHub 提供 SHA-256 摘要，程序会校验摘要，并在直连失败时允许镜像重试。无摘要时仅从 GitHub 下载。离线安装可将官方程序放入对应路径。

### 缓存与更新

- 在「设置 → 客户端与更新」中获取版本后，可点击「仅缓存」。已安装或下载的版本保存在 `bin/<客户端>/v<版本>/<客户端>.exe`。点击缓存版本并确认可切换默认版本。
- 点击实例「详情 / 日志」，先停止实例，再点击版本按钮循环选择本地版本或跟随默认版本，点击「保存属性」生效。固定版本不受默认版本更新影响。
- 检查频率可以在手动、启动时和每天之间切换。自动检查只提示已安装客户端的新版本，更新和降级均需确认。下载阶段可取消，正在等待响应的网络请求可能需要等到超时。
- 切换前保存原程序为 `.previous`。仅停止原本运行且跟随该客户端默认版本的实例。替换后检查程序版本并观察重启实例 1.5 秒，版本错误、启动失败或立即退出时尝试回滚。远端连接失败和稍后发生的故障不触发回滚。若系统拒绝停止或替换，按提示检查文件占用、权限及备份。

<details>
<summary>客户端与更新</summary>

![客户端与更新](image/settings-clients.png)

</details>

## 实例管理与恢复

- 通过顶部筛选运行中、已停止、异常及收藏实例。可以搜索名称、地址、分组、标签，按名称或分组排序。选择按钮作用于全部筛选结果，批量操作只处理当前筛选范围内的选中项。
- 点击卡片上的星标切换收藏。「详情 / 日志」可编辑分组、标签和固定版本。导入 TOML 后先在编辑器检查并保存。导出配置包含明文令牌。
- 保存时验证端口、协议和代理名称。安装了支持 `verify` 的 frpc 时同时执行原生检查。rathole 使用内置客户端字段检查。请先停止实例再修改或删除配置。
- 每次改写或删除前，在 `conf/backups/<配置名>/` 保留最近 5 份历史 TOML。在详情页切换历史版本，点击「在编辑器恢复」检查并保存。已删除配置可从备份目录重新导入。
- 文件有外部变化时，点击「重新扫描」。索引损坏时先复制整个 conf 目录，再扫描有效 TOML。扫描前的索引保留在 `conf/metadata.previous.json`，无法从 TOML 推断的分组、固定版本和开机自启需要重新核对。遇到损坏的 TOML，修正后再扫描。
- TOML 和元数据通过同目录临时文件替换，意外中断时桌面端下次启动会读取 `conf/.transaction` 恢复。运行记录在 `conf/runtime/`，请勿手工修改。

## 日志与托盘

实例的标准输出和错误输出写入 `logs/instances/`。详情页可以暂停滚动、筛选级别、搜索、复制、清空或导出。界面读取最近 128 KiB，最多显示 500 行，复制和导出使用读取范围内的全部匹配行。单个日志超过 4 MiB 时，下次启动该客户端会轮换一次。界面和日志导出会隐藏常见敏感字段，原始日志及配置备份可能包含秘密，请限制目录访问并在分享前复核。

「已连接」和「连接异常」根据最近的客户端日志推断。缺少明确连接信号时显示「运行中」，不保证每条隧道可访问。可在设置中启用异常通知。

默认关闭窗口退出管理器，保留已启动的实例。开启「关闭到托盘」后，关闭或最小化窗口会隐藏到托盘，左键恢复，右键可控制单个实例或退出。开启「退出时停止实例」后，真正退出前会尝试停止所有已跟踪实例。

<details>
<summary>实例详情与实时日志</summary>

![实例详情与实时日志](image/detail.png)

</details>

## Windows 服务

**只需开机自启时，服务完成任务后停止是正常的。** 如果还需要客户端异常退出后自动重启，在「设置 → Windows 服务」中打开「进程守护」。单个客户端是否运行、是否已连接，请在配置列表中查看。

| 侧边栏与设置页状态 | 含义 | 建议操作 |
| --- | --- | --- |
| 🔴 未启用 | 尚未注册 Windows 服务 | 需要开机启动时点击「注册服务」 |
| 🟡 已启用开机自启 | 服务设为自动启动，未开启守护，当前已停止 | 正常待机。需要立即启动勾选的实例时点击「立即执行自启」 |
| 🟢 守护运行中 | 已开启守护，Windows 服务正在运行 | 无需操作 |
| 🔴 守护异常 | 守护开关已打开，但服务已停止，包括手动停止服务的情况 | 点击「恢复守护」。如果不再需要守护，关闭开关 |
| 🔵 正在启动 / 执行自启中 / 正在停止 / 状态切换中 | 服务正在执行操作或切换状态 | 等待状态自动刷新 |
| 🟡 未启用自启 | 服务已注册，但 Windows 启动类型不是自动 | 核对 Windows 服务设置，需要时点击「修复服务」 |
| ⚪ 状态未知 | 无法确认服务状态或启动类型 | 检查 Windows 服务查询权限 |

「停止服务」保留守护设置。若希望今后只在开机时运行一次，请关闭「进程守护」。关闭守护不会停止已运行的客户端。

### 注册与排查

1. 在需要开机运行的配置中勾选「开机自启动」，保存后进入「设置 → Windows 服务」。
2. 点击「注册服务」，核对窗口内的账户与目录权限说明。点击「取消」不会提交注册请求。确认后，Windows 可能会另外弹出 UAC 授权提示。
3. 注册完成后，若要立刻启动勾选的实例，点击「立即执行自启」。若需要持续监控，打开「进程守护」。
4. 如果操作失败，请在「设置 → 常规 → 打开日志目录」查看当天的管理器日志，搜索「Windows 服务操作」并核对操作时间和错误信息。

服务名为 `FrpcService`，程序不会自动覆盖同名服务。移动安装目录后，请核对程序路径并使用「修复服务」。

新注册或修复使用 LocalService，授予该账户程序、客户端和配置的读取/执行权限，以及日志、运行记录的修改权限。注销服务不会移除目录权限。务必使用专用安装目录。服务控制管道只接受本机连接，授权系统、LocalService、管理员和符合条件的程序文件用户所有者。普通账户遇到跨账户进程权限错误时，使用管理员权限打开管理器。

- 未开启守护时，服务启动自启动实例后退出。停止或注销服务不会终止已启动的客户端。
- 开启守护时，服务管理自启动实例，手动停止不触发重启。连续异常按 3、5、10、30、60 秒等待，超限后暂停，手动启动恢复。稳定运行 120 秒后重置失败计数。
- 新注册和修复后的服务进程本身由 Windows 负责故障恢复，依次等待 10、30、120 秒，之后停止重试。

<details>
<summary>守护中断时的恢复入口</summary>

![守护中断时的恢复入口](image/settings-service.png)

</details>

## 文件与备份

| 相对程序目录的路径 | 用途 |
| --- | --- |
| `conf/*.toml`、`conf/metadata.json` | 实例配置、分组、标签、固定版本和开机自启信息 |
| `conf/settings.json`、`conf/theme.json` | 应用偏好与当前主题 |
| `conf/backups/` | 按配置名保存的历史 TOML |
| `conf/runtime/` | 本机进程记录，请勿复制到其他机器继续使用 |
| `bin/` | 默认客户端和按版本缓存的程序 |
| `logs/`、`logs/instances/` | 管理器日志与各实例的输出 |

配置、备份和导出的 TOML 可能包含明文令牌。分享诊断信息前请移除令牌和私人地址。

## 项目结构

| 模块 | 用途 |
| --- | --- |
| `app.rs`、`dashboard.rs`、`pages/` | 窗口、概览、实例详情、编辑器、设置 |
| `manager.rs`、`client_process.rs` | 启停、实例锁、进程身份与退避重试 |
| `service.rs`、`ipc.rs` | Windows 服务与双向命名管道 |
| `config.rs`、`storage.rs` | 校验、事务恢复和备份 |
| `download.rs`、`updates.rs`、`versions.rs` | 下载校验、更新确认、缓存和回滚 |
| `runtime.rs`、`logger.rs`、`tray.rs` | 实例日志、管理器日志和托盘 |

## 主题系统

内置 5 套主题，通过设置页面的下拉列表切换：

| 主题名称 | 模式 | 说明 |
|----------|------|------|
| Default Light | 亮色 | 默认亮色主题 |
| Default Dark | 暗色 | 默认暗色主题 |
| Custom Dark | 暗色 | 深色侧边栏变体 |
| Ocean Blue | 暗色 | 蓝色调暗色主题 |
| Warm Sunset | 暗色 | 暖橙色调暗色主题 |

主题偏好保存在 `conf/theme.json` 中，重启后自动恢复。

## 编译

在 Windows x64 上安装 rustup、Visual Studio 的「使用 C++ 的桌面开发」组件和 Windows SDK。rustup 会根据 `rust-toolchain.toml` 选择 Rust 1.100.0。

```powershell
# 开发构建及本地测试
cargo fmt --check
cargo build --locked
cargo test --locked

# 可选的 GitHub 下载测试，不安装或运行下载的客户端
cargo test --locked live_packages -- --ignored --nocapture

# 发布构建
cargo build --release --locked
```

输出文件：`target/release/frpdesk.exe`

### 依赖

- [GPUI Kit](https://github.com/longbridge/gpui-kit) — 原生窗口、组件、资源和 TOML 编辑器
- [toml](https://crates.io/crates/toml) — TOML 解析（配置校验与信息提取）
- [windows-service](https://crates.io/crates/windows-service) — Windows 服务 API 绑定
- [reqwest](https://crates.io/crates/reqwest) — HTTP 客户端（客户端下载）
- [zip](https://crates.io/crates/zip) — ZIP 解压
- [log4rs](https://crates.io/crates/log4rs) — 日志框架

## 许可证

[GNU GPL v3.0](LICENSE)
