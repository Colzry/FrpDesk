//! 从官方发布记录选择 Windows 稳定版，验证后在 bin 目录原子替换。
use crate::config::Client;
use anyhow::{ensure, Context, Result};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Cursor, Read, Write},
    os::windows::process::CommandExt,
    path::Path,
    process::Command,
    time::Duration,
};
use tempfile::TempPath;

/// GitHub 代理地址列表，按优先级排序
const PROXY_URLS: &[&str] = &[
    "https://gitpy.223327.xyz/",
    "https://gh-proxy.com/",
    "https://github.catvod.com/",
    "https://gh.xxooo.cf/",
    "https://gh.llkk.cc/",
    "https://github.ednovas.xyz/",
    "https://gitdl.cn/",
    "https://cf.ghproxy.cc/",
    "https://ghproxy.net/",
    "https://gh.aptv.app/",
    "https://gitpr.xmcom.us.kg/",
    "https://ghproxy.cn/",
];

impl Client {
    fn repo(self) -> &'static str {
        match self {
            Self::Frpc => "fatedier/frp",
            Self::Rathole => "rathole-org/rathole",
        }
    }
    fn package(self, version: &Version) -> String {
        match self {
            Self::Frpc => format!(
                "frp_{version}_windows_{}.zip",
                if cfg!(target_arch = "aarch64") {
                    "arm64"
                } else {
                    "amd64"
                }
            ),
            Self::Rathole => "rathole-x86_64-pc-windows-msvc.zip".into(),
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
    size: u64,
    digest: Option<String>,
}
#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    body: Option<String>,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}
#[derive(Clone, Debug)]
pub struct Package {
    pub client: Client,
    pub version: Version,
    pub notes: String,
    pub url: String,
    asset: Asset,
}

fn package(client: Client, release: Release) -> Option<Package> {
    let version = Version::parse(release.tag_name.trim_start_matches('v')).ok()?;
    if release.draft || release.prerelease || !version.pre.is_empty() {
        return None;
    }
    let name = client.package(&version);
    let url = format!(
        "https://github.com/{}/releases/download/{}/{}",
        client.repo(),
        release.tag_name,
        name
    );
    let asset = release
        .assets
        .into_iter()
        .find(|a| a.name == name && a.browser_download_url == url)?;
    Some(Package {
        client,
        notes: release.body.unwrap_or_default().chars().take(180).collect(),
        url: format!(
            "https://github.com/{}/releases/tag/{}",
            client.repo(),
            release.tag_name
        ),
        version,
        asset,
    })
}

fn http(timeout: u64) -> Result<reqwest::blocking::Client> {
    Ok(reqwest::blocking::Client::builder()
        .user_agent("FrpDesk")
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(timeout))
        .build()?)
}

pub fn catalog(client: Client) -> Result<Vec<Package>> {
    let http = http(25)?;
    let mut packages = Vec::new();
    for page in 1.. {
        let url = format!(
            "https://api.github.com/repos/{}/releases?per_page=100&page={page}",
            client.repo()
        );
        let items: Vec<Release> = http.get(url).send()?.error_for_status()?.json()?;
        let last = items.len() < 100;
        packages.extend(items.into_iter().filter_map(|r| package(client, r)));
        if last {
            break;
        }
    }
    packages.sort_by(|a, b| b.version.cmp(&a.version));
    packages.dedup_by(|a, b| a.version == b.version);
    ensure!(!packages.is_empty(), "未找到可用的 Windows 稳定版");
    Ok(packages)
}

fn parse_version(s: &str) -> Option<Version> {
    s.split_whitespace()
        .find_map(|v| Version::parse(v.trim_start_matches('v')).ok())
}

pub fn installed(client: Client) -> Result<Option<Version>> {
    let path = client.executable()?;
    if !path.is_file() {
        return Ok(None);
    }
    let output = Command::new(path)
        .arg("--version")
        .creation_flags(0x08000000)
        .output()?;
    ensure!(output.status.success(), "读取版本失败");
    parse_version(&String::from_utf8_lossy(&output.stdout))
        .or_else(|| parse_version(&String::from_utf8_lossy(&output.stderr)))
        .map(Some)
        .context("无法识别版本")
}

fn fetch(
    http: &reqwest::blocking::Client,
    url: &str,
    asset: &Asset,
    progress: &impl Fn(u64, u64) -> bool,
) -> Result<Vec<u8>> {
    ensure!(
        (1..=128 * 1024 * 1024).contains(&asset.size),
        "发布包大小异常"
    );
    let mut response = http
        .get(url)
        .send()?
        .error_for_status()?
        .take(asset.size + 1);
    let mut bytes = Vec::new();
    let mut buf = [0; 65536];
    loop {
        let n = response.read(&mut buf)?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&buf[..n]);
        ensure!(progress(bytes.len() as u64, asset.size), "已取消下载");
    }
    ensure!(bytes.len() as u64 == asset.size, "下载不完整");
    if let Some(digest) = &asset.digest {
        ensure!(
            format!(
                "sha256:{}",
                Sha256::digest(&bytes)
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>()
            ) == *digest,
            "SHA-256 校验失败"
        );
    }
    Ok(bytes)
}

fn extract(bytes: Vec<u8>, client: Client, dir: &Path) -> Result<TempPath> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
    let name = format!("{}.exe", client.label());
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        if entry
            .enclosed_name()
            .and_then(|p| p.file_name().map(|n| n == name.as_str()))
            != Some(true)
        {
            continue;
        }
        ensure!(
            (2..=256 * 1024 * 1024).contains(&entry.size()),
            "客户端文件大小异常"
        );
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        let mut header = [0; 2];
        entry.read_exact(&mut header)?;
        ensure!(&header == b"MZ", "不是 Windows 可执行文件");
        tmp.write_all(&header)?;
        let size = entry.size();
        ensure!(
            std::io::copy(&mut entry.take(size), &mut tmp)? + 2 == size,
            "可执行文件不完整"
        );
        tmp.as_file().sync_all()?;
        return Ok(tmp.into_temp_path());
    }
    anyhow::bail!("压缩包缺少 {name}")
}

pub fn prepare(pkg: &Package, progress: impl Fn(u64, u64) -> bool) -> Result<TempPath> {
    let http = http(120)?;
    let dir = crate::config::bin_dir()?;
    fs::create_dir_all(&dir)?;
    let a = &pkg.asset;
    // 仅在 GitHub 提供摘要时使用镜像，防止镜像替换二进制文件。
    let mut result = fetch(&http, &a.browser_download_url, a, &progress);
    if a.digest.is_some() {
        for proxy in PROXY_URLS {
            if result.is_ok() || !progress(0, a.size) {
                break;
            }
            result = fetch(
                &http,
                &format!("{proxy}{}", a.browser_download_url),
                a,
                &progress,
            );
        }
    }
    extract(result?, pkg.client, &dir)
}

pub fn replace(file: TempPath, target: &Path) -> Result<()> {
    let mut file = file;
    for attempt in 0..4 {
        match file.persist(target) {
            Ok(()) => return Ok(()),
            Err(e) if attempt == 3 => {
                return Err(e.error).context("无法替换客户端，请检查权限或文件占用")
            }
            Err(e) => {
                file = e.path;
                std::thread::sleep(Duration::from_millis(250));
            }
        }
    }
    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn client_version_outputs() {
        assert_eq!(parse_version("0.70.1"), Some(Version::new(0, 70, 1)));
        assert_eq!(parse_version("rathole 0.5.0"), Some(Version::new(0, 5, 0)));
        assert!(parse_version("rathole 0.10.0") > parse_version("rathole 0.9.9"));
        assert!(parse_version("unknown").is_none());
    }
    #[test]
    fn staged_install_preserves_other_client() {
        let dir = tempfile::tempdir().unwrap();
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for name in ["folder/rathole.exe", "folder/frpc.exe"] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            write!(zip, "MZ{name}").unwrap();
        }
        let bytes = zip.finish().unwrap().into_inner();
        for client in [Client::Frpc, Client::Rathole] {
            let file = extract(bytes.clone(), client, dir.path()).unwrap();
            let target = dir.path().join(format!("{}.exe", client.label()));
            fs::write(&target, "old").unwrap();
            replace(file, &target).unwrap();
        }
        for name in ["rathole.exe", "frpc.exe"] {
            assert_eq!(
                fs::read_to_string(dir.path().join(name)).unwrap(),
                format!("MZfolder/{name}")
            );
        }
    }

    #[test]
    #[ignore = "需要 GitHub 网络，仅下载并解压到临时文件，不执行或安装"]
    fn live_packages() {
        for client in [Client::Rathole, Client::Frpc] {
            let packages = catalog(client).unwrap();
            println!(
                "{} {} releases, latest {}",
                client.label(),
                packages.len(),
                packages[0].version
            );
            assert!(packages.len() > 1);
            let file = prepare(&packages[0], |_, _| true).unwrap();
            assert!(file.metadata().unwrap().len() > 100000);
            println!("{} extracted", client.label());
        }
    }

    #[test]
    fn selects_only_official_stable_windows_packages() {
        let make = |tag: &str, prerelease: bool, host: &str| {
            Release{
            tag_name:tag.into(),body:None,prerelease,draft:false,assets:vec![Asset{
                name:"rathole-x86_64-pc-windows-msvc.zip".into(),
                browser_download_url:format!("https://{host}/rathole-org/rathole/releases/download/{tag}/rathole-x86_64-pc-windows-msvc.zip"),
                size:3000,digest:None,
            }]
        }
        };
        let client = Client::Rathole;
        assert!(package(client, make("v0.5.0", false, "github.com")).is_some());
        assert!(package(client, make("v0.5.0", true, "github.com")).is_none());
        assert!(package(client, make("v0.5.0-rc.1", false, "github.com")).is_none());
        assert!(package(client, make("v0.5.0", false, "example.com")).is_none());
        assert!(package(Client::Frpc, make("v0.5.0", false, "github.com")).is_none());
    }

    #[test]
    fn missing_executable_does_not_replace_installed_file() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("frpc.exe");
        fs::write(&target, "installed").unwrap();
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file("frps.exe", zip::write::SimpleFileOptions::default())
            .unwrap();
        assert!(extract(zip.finish().unwrap().into_inner(), Client::Frpc, dir.path()).is_err());
        assert_eq!(fs::read_to_string(target).unwrap(), "installed");
    }
}
