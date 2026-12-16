//! 管理 conf/ 目录下的客户端配置和列表元数据

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

/// 列表中的端口信息
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyInfo {
    pub proxy_type: String,
    pub local_port: Option<u16>,
    pub remote_port: Option<u16>,
}

#[derive(Debug, Default, Clone, Copy, Hash, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Client {
    #[default]
    Frpc,
    Rathole,
}

impl Client {
    pub fn label(self) -> &'static str {
        match self {
            Self::Frpc => "frpc",
            Self::Rathole => "rathole",
        }
    }

    pub fn executable(self) -> Result<PathBuf> {
        Ok(bin_dir()?.join(format!("{}.exe", self.label())))
    }

    pub fn flag(self) -> &'static str {
        match self {
            Self::Frpc => "-c",
            Self::Rathole => "--client",
        }
    }
}

pub fn find(name: &str) -> Result<ConfigMeta> {
    crate::storage::valid(name)?;
    load_configs()?
        .into_iter()
        .find(|m| m.name == name)
        .context("配置不存在")
}

impl Client {
    pub fn cached(self, v: &str) -> Result<PathBuf> {
        let version = semver::Version::parse(v)?;
        Ok(bin_dir()?
            .join(self.label())
            .join(format!("v{version}"))
            .join(format!("{}.exe", self.label())))
    }
    pub fn versions(self) -> Vec<String> {
        let mut list = Vec::new();
        if let Ok(dir) = bin_dir().and_then(|p| Ok(fs::read_dir(p.join(self.label()))?)) {
            for e in dir.flatten() {
                if let Some(v) = e
                    .file_name()
                    .to_str()
                    .and_then(|s| s.strip_prefix('v'))
                    .and_then(|s| semver::Version::parse(s).ok())
                {
                    if self.cached(&v.to_string()).is_ok_and(|p| p.is_file()) {
                        list.push(v)
                    }
                }
            }
        }
        list.sort_by(|a, b| b.cmp(a));
        list.into_iter().map(|v| v.to_string()).collect()
    }
}
impl ConfigMeta {
    pub fn executable(&self) -> Result<PathBuf> {
        match &self.version {
            Some(v) => self.client.cached(v),
            None => self.client.executable(),
        }
    }
}
pub const FRPC_TEMPLATE: &str = r#"serverAddr = "example.com"
serverPort = 7000

auth.method = "token"
auth.token = "replace-me"

[[proxies]]
name = "web"
type = "tcp"
localIP = "127.0.0.1"
localPort = 8080
remotePort = 18080
"#;

pub const RATHOLE_TEMPLATE: &str = r#"[client]
remote_addr = "example.com:2333"

[client.services.web]
type = "tcp"
token = "replace-me"
local_addr = "127.0.0.1:8080"
"#;

fn endpoint(value: &toml::Value, key: &str) -> Result<(String, u16)> {
    let addr = value
        .get(key)
        .and_then(|v| v.as_str())
        .with_context(|| format!("缺少 {key}"))?;
    let (host, port) = addr
        .rsplit_once(':')
        .with_context(|| format!("{key} 需要主机和端口"))?;
    let port = port
        .parse::<u16>()
        .with_context(|| format!("{key} 端口无效"))?;
    anyhow::ensure!(!host.trim().is_empty() && port != 0, "{key} 地址无效");
    Ok((addr.to_owned(), port))
}

fn parse_rathole(client: &toml::Value) -> Result<(String, Vec<ProxyInfo>)> {
    let (addr, _) = endpoint(client, "remote_addr")?;
    let services = client
        .get("services")
        .and_then(|v| v.as_table())
        .context("缺少 [client.services.服务名]")?;
    anyhow::ensure!(!services.is_empty(), "至少需要一个客户端服务");
    let mut proxies = Vec::new();
    for (name, service) in services {
        let (_, port) = endpoint(service, "local_addr")
            .with_context(|| format!("服务 {name} 的 local_addr 无效"))?;
        let kind = service.get("type").map_or(Some("tcp"), |v| v.as_str());
        anyhow::ensure!(
            matches!(kind, Some("tcp" | "udp")),
            "服务 {name} 需要 tcp 或 udp"
        );
        anyhow::ensure!(
            service
                .get("token")
                .or_else(|| client.get("default_token"))
                .and_then(|t| t.as_str())
                .is_some_and(|s| !s.is_empty()),
            "服务 {name} 缺少 token 或 default_token"
        );
        proxies.push(ProxyInfo {
            proxy_type: kind.unwrap().into(),
            local_port: Some(port),
            remote_port: None,
        });
    }
    Ok((addr, proxies))
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct ConfigMeta {
    #[serde(default)]
    pub group: String,
    #[serde(default)]
    pub tags: String,
    #[serde(default)]
    pub favorite: bool,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub client: Client,
    /// 配置名称（也是文件名前缀）
    pub name: String,
    /// 是否开机自启
    #[serde(default)]
    pub auto_start: bool,
    /// 服务器地址
    #[serde(default)]
    pub server_addr: String,
    /// 代理列表
    #[serde(default)]
    pub proxies: Vec<ProxyInfo>,
}

/// 所有配置的元数据集合
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ConfigStore {
    pub configs: Vec<ConfigMeta>,
}

/// 全局应用设置
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    #[serde(default)]
    pub tray: bool,
    #[serde(default)]
    pub stop_on_exit: bool,
    #[serde(default)]
    pub update_check: u8,
    #[serde(default)]
    pub last_check: i64,
    #[serde(default)]
    pub delayed: bool,
    #[serde(default)]
    pub notifications: bool,
    /// 进程守护：开启后服务模式下进程异常退出会自动重启
    #[serde(default)]
    pub process_guard: bool,
    /// 日志级别: off / error / warn / info / debug / trace
    #[serde(default = "default_log_level")]
    pub log_level: String,
}

/// 默认日志级别
fn default_log_level() -> String {
    "info".to_string()
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            tray: false,
            stop_on_exit: false,
            update_check: 0,
            last_check: 0,
            delayed: false,
            notifications: false,
            process_guard: false,
            log_level: default_log_level(),
        }
    }
}

#[cfg(test)]
thread_local! {pub static TEST_HOME:std::cell::RefCell<Option<PathBuf>>=const{std::cell::RefCell::new(None)};}
/// 获取程序目录下的 conf/ 目录路径
pub fn conf_dir() -> Result<PathBuf> {
    #[cfg(test)]
    if let Some(root) = TEST_HOME.with_borrow(Clone::clone) {
        return Ok(root.join("conf"));
    }
    let exe_path = std::env::current_exe().context("无法获取可执行文件路径")?;
    let exe_dir = exe_path.parent().context("无法获取可执行文件目录")?;
    Ok(exe_dir.join("conf"))
}

/// 获取程序目录下的 bin/ 目录路径
pub fn bin_dir() -> Result<PathBuf> {
    #[cfg(test)]
    if let Some(root) = TEST_HOME.with_borrow(Clone::clone) {
        return Ok(root.join("bin"));
    }
    let exe_path = std::env::current_exe().context("无法获取可执行文件路径")?;
    let exe_dir = exe_path.parent().context("无法获取可执行文件目录")?;
    Ok(exe_dir.join("bin"))
}

/// 元数据文件路径: conf/metadata.json
fn metadata_path() -> Result<PathBuf> {
    Ok(conf_dir()?.join("metadata.json"))
}

/// 全局设置文件路径: conf/settings.json
fn settings_path() -> Result<PathBuf> {
    Ok(conf_dir()?.join("settings.json"))
}

/// 加载全局设置
pub fn load_settings() -> AppSettings {
    let path = match settings_path() {
        Ok(p) => p,
        Err(_) => return AppSettings::default(),
    };
    if !path.exists() {
        return AppSettings::default();
    }
    fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// 保存全局设置
pub fn save_settings(settings: &AppSettings) -> Result<()> {
    let dir = conf_dir()?;
    fs::create_dir_all(&dir).context("无法创建 conf 目录")?;
    let path = settings_path()?;
    let content = serde_json::to_string_pretty(settings).context("无法序列化设置")?;
    crate::storage::write(&path, content).context("无法写入 settings.json")?;
    Ok(())
}

/// 获取指定配置的 toml 文件路径: conf/<name>.toml
pub fn config_toml_path(name: &str) -> Result<PathBuf> {
    crate::storage::valid(name)?;
    Ok(conf_dir()?.join(format!("{}.toml", name)))
}

/// 加载所有配置元数据
pub fn load_configs() -> Result<Vec<ConfigMeta>> {
    let path = metadata_path()?;
    if !path.exists() {
        return Ok(Vec::new());
    }
    let content = fs::read_to_string(&path).context("无法读取 metadata.json")?;
    let store: ConfigStore = serde_json::from_str(&content).context("无法解析 metadata.json")?;
    for m in &store.configs {
        crate::storage::valid(&m.name)?;
    }
    Ok(store.configs)
}

/// 零宽字符：肉眼不可见，也不属于 TOML 允许的空白
fn is_zero_width(c: char) -> bool {
    matches!(
        c,
        '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{2060}' | '\u{feff}'
    )
}

/// 统一换行符为 `\n`，并去掉文件开头的 UTF-8 BOM
fn normalize_newlines(content: &str) -> String {
    let content = content.strip_prefix('\u{feff}').unwrap_or(content);
    content.replace("\r\n", "\n").replace('\r', "\n")
}

/// 清理 TOML 不接受的不可见字符
///
/// TOML 只把空格(U+0020)、制表符(U+0009)和换行符当作空白，而中文输入法的空格键、
/// 从网页复制的内容常会带入全角空格(U+3000)、不间断空格(U+00A0)、零宽字符等，
/// 这些字符看起来就是一个空行或一个空格，却会让解析直接失败。
fn clean_invisible_chars(content: &str) -> String {
    content
        .chars()
        .filter_map(|c| {
            if is_zero_width(c) {
                None
            } else if matches!(c, ' ' | '\t' | '\n' | '\r') {
                Some(c)
            } else if c.is_whitespace() {
                Some(' ')
            } else {
                Some(c)
            }
        })
        .collect()
}

pub fn error_position(text: &str) -> Option<gpui::component::input::Position> {
    let err = toml::from_str::<toml::Value>(text).err()?;
    let prefix = text.get(..err.span()?.start)?;
    Some(gpui::component::input::Position::new(
        prefix.matches('\n').count() as u32,
        prefix.rsplit('\n').next()?.encode_utf16().count() as u32,
    ))
}
fn parse_toml(content: &str) -> Result<toml::Value> {
    toml::from_str(content).map_err(|e| {
        let pos = error_position(content).unwrap_or_default();
        anyhow::anyhow!(
            "TOML 第 {} 行第 {} 列：{}",
            pos.line + 1,
            pos.character + 1,
            e.message()
        )
    })
}

/// 验证 TOML 格式并提取 serverAddr 和 proxies 信息
///
/// 返回 `(用于保存的内容, serverAddr, proxies)`：
/// - 换行符会被统一为 `\n`；
/// - 若内容因为全角空格、零宽字符等不可见字符解析失败，会自动清理这些字符后重试，
///   避免用户仅因一个“看不见的空行”就无法保存。
/// - 内容本身（未清理时）能正常解析的情况下不会做任何字符替换。
pub fn validate_toml(content: &str) -> Result<(String, Client, String, Vec<ProxyInfo>)> {
    let normalized = normalize_newlines(content);
    let (text, value) = match parse_toml(&normalized) {
        Ok(value) => (normalized, value),
        Err(original_err) => {
            let cleaned = clean_invisible_chars(&normalized);
            if cleaned == normalized {
                return Err(original_err);
            }
            match parse_toml(&cleaned) {
                Ok(value) => {
                    log::warn!("配置内容包含不可见字符（如全角空格、零宽字符），已自动清理后保存");
                    (cleaned, value)
                }
                Err(cleaned_err) => return Err(cleaned_err),
            }
        }
    };

    if let Some(client) = value.get("client") {
        anyhow::ensure!(
            value.get("serverAddr").is_none() && value.get("proxies").is_none(),
            "不能混用两种客户端配置"
        );
        let (addr, proxies) = parse_rathole(client)?;
        return Ok((text, Client::Rathole, addr, proxies));
    }
    anyhow::ensure!(
        value.get("server").is_none(),
        "rathole 需要 [client] 客户端配置"
    );
    let server_addr = value
        .get("serverAddr")
        .or_else(|| value.get("server_addr"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    fn port(item: &toml::Value, key: &str, alt: &str, allow_zero: bool) -> Result<Option<u16>> {
        let Some(val) = item.get(key).or_else(|| item.get(alt)) else {
            return Ok(None);
        };
        let p = val
            .as_integer()
            .and_then(|v| u16::try_from(v).ok())
            .filter(|v| allow_zero || *v > 0)
            .with_context(|| format!("{key} 端口超出范围"))?;
        Ok(Some(p))
    }
    port(&value, "serverPort", "server_port", false)?;
    let mut names = std::collections::HashSet::new();
    let mut proxies = Vec::new();
    if let Some(items) = value.get("proxies") {
        for item in items.as_array().context("代理应使用 [[proxies]]")? {
            let name = item
                .get("name")
                .and_then(|s| s.as_str())
                .filter(|n| !n.trim().is_empty())
                .context("代理缺少 name")?;
            anyhow::ensure!(names.insert(name), "重复代理名 {name}");
            let kind = item.get("type").and_then(|s| s.as_str()).unwrap_or("tcp");
            anyhow::ensure!(
                matches!(
                    kind,
                    "tcp" | "udp" | "http" | "https" | "stcp" | "sudp" | "xtcp" | "tcpmux"
                ),
                "不支持的代理协议 {kind}"
            );
            proxies.push(ProxyInfo {
                proxy_type: kind.into(),
                local_port: port(item, "localPort", "local_port", false)?,
                remote_port: port(item, "remotePort", "remote_port", true)?,
            });
        }
    }
    Ok((text, Client::Frpc, server_addr, proxies))
}

/// 从同一份 TOML 生成文件和列表元数据，复制配置时也重新校验。
#[cfg(test)]
pub fn save_config(name: &str, content: &str, auto_start: bool) -> Result<()> {
    save_with_source(name, content, auto_start, None)
}
pub fn save_with_source(
    name: &str,
    content: &str,
    auto_start: bool,
    source: Option<&str>,
) -> Result<()> {
    let (toml_content, client, server_addr, proxies) = validate_toml(content)?;
    let mut configs = load_configs()?;
    if let Some(old) = source.filter(|n| *n != name) {
        let mut template = configs
            .iter()
            .find(|m| m.name == old)
            .context("原配置不存在")?
            .clone();
        anyhow::ensure!(
            !configs.iter().any(|m| m.name.eq_ignore_ascii_case(name)),
            "目标配置已存在"
        );
        template.name = name.to_owned();
        configs.push(template);
    }
    if let Some(existing) = configs.iter_mut().find(|c| c.name == name) {
        if existing.client != client {
            existing.version = None;
        }
        existing.client = client;
        existing.auto_start = auto_start;
        existing.server_addr = server_addr;
        existing.proxies = proxies;
    } else {
        configs.push(ConfigMeta {
            client,
            name: name.to_string(),
            auto_start,
            server_addr,
            proxies,
            ..Default::default()
        });
    }
    crate::storage::commit(&conf_dir()?, name, Some(&toml_content), &configs)?;
    log::info!("配置 '{}' 已保存", name);
    Ok(())
}

/// 删除一个配置
pub fn delete_config(name: &str) -> Result<()> {
    let mut configs = load_configs()?;
    configs.retain(|c| c.name != name);
    crate::storage::commit(&conf_dir()?, name, None, &configs)?;
    log::info!("配置 '{}' 已删除", name);
    Ok(())
}

/// 读取指定配置的 toml 内容
pub fn read_config_content(name: &str) -> Result<String> {
    let path = config_toml_path(name)?;
    fs::read_to_string(&path).context(format!("无法读取配置文件 '{}.toml'", name))
}

/// 获取所有标记为自启动的配置
pub fn get_auto_start_configs() -> Result<Vec<ConfigMeta>> {
    let configs = load_configs()?;
    Ok(configs.into_iter().filter(|c| c.auto_start).collect())
}

/// 检查指定名称的配置是否存在
pub fn config_exists(name: &str) -> bool {
    let configs = load_configs().unwrap_or_default();
    configs.iter().any(|c| c.name.eq_ignore_ascii_case(name))
        || config_toml_path(name).is_ok_and(|p| p.exists())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "serverAddr = \"1.2.3.4\"\nserverPort = 7000\n\n[[proxies]]\nname = \"ssh\"\ntype = \"tcp\"\nlocalPort = 22\nremotePort = 6000\n";

    fn validated(content: &str) -> String {
        validate_toml(content).expect("应当通过校验").0
    }

    #[test]
    fn validate_toml_accepts_blank_lines() {
        assert_eq!(validated(&format!("{}\n", SAMPLE)), format!("{}\n", SAMPLE));
        assert_eq!(validated(SAMPLE), SAMPLE);
    }

    #[test]
    fn validate_toml_cleans_invisible_whitespace() {
        // 全角空格（中文输入法空格）、不间断空格、零宽空格造成的“空行”
        for blank in ["\u{3000}", "\u{00a0}", "\u{200b}"] {
            let dirty = SAMPLE.replace("\n\n[[proxies]]", &format!("\n{}\n[[proxies]]", blank));
            let saved = validated(&dirty);
            assert!(parse_toml(&saved).is_ok());
            assert!(!saved.contains(blank));
        }

        // 等号后、行尾、行首的不可见空白
        let dirty = SAMPLE
            .replace("serverPort = 7000", "serverPort =\u{3000}7000")
            .replace("remotePort = 6000", "remotePort = 6000\u{00a0}")
            .replace("type = \"tcp\"", "\u{200b}type = \"tcp\"");
        let saved = validated(&dirty);
        assert!(parse_toml(&saved).is_ok());
    }

    #[test]
    fn validate_toml_keeps_valid_content_unchanged() {
        // 字符串里的全角空格是用户内容，能正常解析时不应被改动
        let content = SAMPLE.replace("name = \"ssh\"", "name = \"我的\u{3000}代理\"");
        assert_eq!(validated(&content), content);
    }

    #[test]
    fn validate_toml_normalizes_newlines() {
        let saved = validated(&SAMPLE.replace('\n', "\r\n"));
        assert_eq!(saved, SAMPLE);
    }

    #[test]
    fn validate_toml_rejects_invalid_content() {
        assert!(validate_toml("serverAddr = \n").is_err());
        assert!(validate_toml("serverAddr \"1.2.3.4\"\n").is_err());
    }

    #[test]
    fn legacy_client_defaults_to_frpc() {
        let meta: ConfigMeta = serde_json::from_str(r#"{"name":"demo"}"#).unwrap();
        assert_eq!(meta.client, Client::Frpc);
        assert_eq!(validate_toml(SAMPLE).unwrap().1.flag(), "-c");
    }

    #[test]
    fn rathole_services() {
        let content = r#"[client]
remote_addr = "example.com:2333"
default_token = "test"
[client.services.a]
local_addr = "localhost:80"
[client.services.b]
local_addr = "[::1]:53"
type = "udp"
"#;
        let (_, client, addr, services) = validate_toml(content).unwrap();
        assert_eq!(client.flag(), "--client");
        assert_eq!(addr, "example.com:2333");
        assert_eq!(services.len(), 2);
        assert!(services
            .iter()
            .any(|p| p.proxy_type == "udp" && p.local_port == Some(53) && p.remote_port.is_none()));
        assert!(validate_toml(RATHOLE_TEMPLATE).is_ok());
    }

    #[test]
    fn reject_invalid_clients() {
        for bad in [
            "[server]",
            "[client]",
            &RATHOLE_TEMPLATE.replace("8080", "65536"),
            &RATHOLE_TEMPLATE.replace("token =", "other ="),
            &RATHOLE_TEMPLATE.replace("tcp", "http"),
        ] {
            assert!(validate_toml(bad).is_err());
        }
    }

    #[test]
    fn frpc_template_is_ready_to_edit() {
        let (_, client, host, ports) = validate_toml(FRPC_TEMPLATE).unwrap();
        assert_eq!(client, Client::Frpc);
        assert_eq!(host, "example.com");
        assert_eq!(ports[0].local_port, Some(8080));
        assert_eq!(ports[0].remote_port, Some(18080));
    }
}

pub fn edit_meta(meta: ConfigMeta) -> Result<()> {
    let mut all = load_configs()?;
    let old = all
        .iter_mut()
        .find(|m| m.name == meta.name)
        .context("配置不存在")?;
    anyhow::ensure!(old.client == meta.client, "配置已变更，请刷新");
    if meta.version.is_some() {
        anyhow::ensure!(meta.executable()?.exists(), "未缓存该版本");
    }
    *old = meta;
    crate::storage::write(
        &metadata_path()?,
        serde_json::to_vec_pretty(&ConfigStore { configs: all })?,
    )
}
#[test]
fn bad_proxy_fields() {
    for input in [
        FRPC_TEMPLATE.replace("8080", "65536"),
        FRPC_TEMPLATE.replace("tcp", "oops"),
        format!("{}\n[[proxies]]\nname='web'", FRPC_TEMPLATE),
    ] {
        assert!(validate_toml(&input).is_err());
    }
}
