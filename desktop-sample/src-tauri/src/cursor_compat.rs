use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use ureq::Error;

use crate::adapters::{cursor, local_app_data};
use crate::network;
use crate::release::{
    download_bytes, download_file, github_error, sha256_file, PROJECT_RELEASES_URL,
};

const RELEASE_API: &str = "https://api.github.com/repos/svipm/cursor-i18n-zh/releases/tags/";
const TAG_PREFIX: &str = "cursor-compat-v";
const ASSET: &str = "cursor-i18n-zh-windows.zip";
const MANIFEST: &str = "cursor-compat.json";
const MAX_ASSET_SIZE: u64 = 32 * 1024 * 1024;
const MAX_METADATA_SIZE: usize = 64 * 1024;
pub(crate) const ENGINE_NAME: &str = "cursor-i18n-zh";
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CursorCompatibilityStatus {
    pub state: &'static str,
    pub version: Option<String>,
    pub product_commit: Option<String>,
    pub app_dir: Option<String>,
    pub engine_version: Option<String>,
    pub release_url: Option<String>,
    pub validated_at: Option<String>,
    pub locales: Option<CursorCompatibilityLocales>,
    pub managed_engine_installed: bool,
    pub managed_engine_path: Option<String>,
    pub managed_engine_current: bool,
    pub message: String,
}

#[derive(Deserialize, Serialize)]
pub struct CursorCompatibilityLocales {
    #[serde(rename = "zh-cn")]
    pub zh_cn: CursorLocaleCompatibility,
    #[serde(rename = "zh-tw")]
    pub zh_tw: CursorLocaleCompatibility,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CursorLocaleCompatibility {
    pub account_usage_embedded: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CursorCompatibilityUpdate {
    pub version: String,
    pub path: String,
    pub sha256: String,
    pub cached: bool,
    pub managed_engine_path: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CursorCompatibilityRequest {
    pub expected_version: String,
    pub expected_product_commit: String,
    pub expected_app_dir: String,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<ReleaseAsset>,
}

#[derive(Deserialize)]
struct ReleaseAsset {
    name: String,
    size: u64,
    browser_download_url: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CompatibilityManifest {
    schema: u64,
    channel: String,
    platform: String,
    version: String,
    product_commit: String,
    release_commit: String,
    source_commit: String,
    engine_version: String,
    validated_at: String,
    locales: CursorCompatibilityLocales,
    assets: ManifestAssets,
}

#[derive(Deserialize)]
struct ManifestAssets {
    #[serde(rename = "cursor-i18n-zh-windows.zip")]
    package: PackageFile,
}

#[derive(Deserialize)]
struct PackageFile {
    sha256: String,
    size: u64,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct ActiveEngine {
    schema: u64,
    version: String,
    product_commit: String,
    engine_version: String,
    sha256: String,
}

pub struct ManagedEngine {
    pub path: PathBuf,
    sha256: String,
}

pub fn check_cursor_compatibility() -> Result<CursorCompatibilityStatus, String> {
    let identity = cursor::installed_identity();
    let mut status = CursorCompatibilityStatus {
        state: "unsupported",
        version: identity.as_ref().and_then(|app| app.version.clone()),
        product_commit: identity.as_ref().and_then(|app| app.product_commit.clone()),
        app_dir: identity
            .as_ref()
            .map(|app| app.app_dir.display().to_string()),
        engine_version: None,
        release_url: None,
        validated_at: None,
        locales: None,
        managed_engine_installed: false,
        managed_engine_path: None,
        managed_engine_current: false,
        message: String::new(),
    };
    if !supported_platform() {
        status.message = "自动兼容包目前适用于 Windows x64".to_string();
        return Ok(status);
    }
    let Some(identity) = identity else {
        status.state = "missing";
        status.message = "安装 Cursor 后即可检查中文兼容包".to_string();
        return Ok(status);
    };
    let Some((version, product_commit)) = validated_identity(&identity) else {
        status.message = "本机 Cursor 版本号或构建提交无法识别".to_string();
        return Ok(status);
    };
    if cursor::has_explicit_engine_root() {
        status.message = "已指定 CURSOR_I18N_ROOT, 当前使用指定的汉化引擎".to_string();
        return Ok(status);
    }

    let active = managed_engine(&identity);
    status.managed_engine_installed = active.is_some();
    status.managed_engine_path = active
        .as_ref()
        .map(|engine| engine.path.display().to_string());
    let agent = network::platform_agent(Duration::from_secs(15));
    let Some(package) = fetch_package(&agent, version, product_commit)? else {
        status.state = "waiting";
        status.message = "此 Cursor 构建的兼容包尚未发布".to_string();
        return Ok(status);
    };
    status.state = "available";
    status.release_url = Some(release_url(version, product_commit));
    status.managed_engine_current =
        active.is_some_and(|engine| engine.sha256 == package.assets.package.sha256);
    status.message = if status.managed_engine_current {
        format!("已启用 Cursor {version} 的中文兼容引擎")
    } else {
        format!("Cursor {version} 的中文兼容包已通过验证, 可以更新引擎")
    };
    status.engine_version = Some(package.engine_version);
    status.validated_at = Some(package.validated_at);
    status.locales = Some(package.locales);
    Ok(status)
}

pub fn update_cursor_compatibility(
    request: CursorCompatibilityRequest,
    mut progress: impl FnMut(u8, String),
) -> Result<CursorCompatibilityUpdate, String> {
    let _guard = cursor::CURSOR_ENGINE_OPERATION_LOCK
        .try_lock()
        .map_err(|_| "Cursor 正在执行汉化操作, 请稍后更新兼容引擎".to_string())?;
    if !supported_platform() {
        return Err("自动兼容包目前适用于 Windows x64".to_string());
    }
    if cursor::has_explicit_engine_root() {
        return Err("已指定 CURSOR_I18N_ROOT, 请使用指定的汉化引擎".to_string());
    }
    let identity =
        cursor::installed_identity().ok_or_else(|| "未找到 Cursor 安装目录".to_string())?;
    validate_expected_identity(&request, &identity)?;
    let (version, product_commit) = validated_identity(&identity)
        .ok_or_else(|| "本机 Cursor 版本号或构建提交无法识别".to_string())?;

    progress(3, "正在查找对应 Cursor 构建的兼容包".to_string());
    let agent = network::platform_agent(Duration::from_secs(60));
    let package = fetch_package(&agent, version, product_commit)?
        .ok_or_else(|| "此 Cursor 构建的兼容包尚未发布".to_string())?;
    let (archive, cached) = download_package(&agent, &package, &mut progress)?;
    validate_expected_identity(
        &request,
        &cursor::installed_identity()
            .ok_or_else(|| "更新期间未找到 Cursor 安装目录".to_string())?,
    )?;
    progress(80, "正在验证并解包兼容引擎".to_string());
    let engine = install_engine(&identity, &package, &archive)?;
    progress(100, "Cursor 中文兼容引擎已启用".to_string());
    Ok(CursorCompatibilityUpdate {
        version: version.to_string(),
        path: archive.display().to_string(),
        sha256: package.assets.package.sha256,
        cached,
        managed_engine_path: engine.display().to_string(),
    })
}

fn validate_expected_identity(
    request: &CursorCompatibilityRequest,
    identity: &cursor::CursorIdentity,
) -> Result<(), String> {
    if !valid_version(&request.expected_version)
        || !valid_hex(&request.expected_product_commit, 40)
        || !Path::new(&request.expected_app_dir).is_absolute()
    {
        return Err("Cursor 更新请求缺少有效的版本、构建提交或安装目录".to_string());
    }
    let (version, product_commit) = validated_identity(identity)
        .ok_or_else(|| "本机 Cursor 版本号或构建提交无法识别".to_string())?;
    if request.expected_version != version
        || request.expected_product_commit != product_commit
        || !same_windows_path(Path::new(&request.expected_app_dir), &identity.app_dir)
    {
        return Err("Cursor 安装目录或构建已改变, 请重新检查兼容包后重试".to_string());
    }
    Ok(())
}

fn same_windows_path(left: &Path, right: &Path) -> bool {
    left.to_string_lossy()
        .replace('/', "\\")
        .eq_ignore_ascii_case(&right.to_string_lossy().replace('/', "\\"))
}

pub fn validate_cursor_compat_release_url(url: &str) -> Result<(), String> {
    let prefix = format!("{PROJECT_RELEASES_URL}/tag/{TAG_PREFIX}");
    let valid = url
        .strip_prefix(&prefix)
        .and_then(|tag| tag.split_once('-'))
        .is_some_and(|(version, commit)| valid_version(version) && valid_hex(commit, 40));
    if valid {
        Ok(())
    } else {
        Err("Cursor 兼容包页面地址无效".to_string())
    }
}

fn release_url(version: &str, product_commit: &str) -> String {
    format!("{PROJECT_RELEASES_URL}/tag/{TAG_PREFIX}{version}-{product_commit}")
}

fn supported_platform() -> bool {
    cfg!(all(target_os = "windows", target_arch = "x86_64"))
}

fn validated_identity(identity: &cursor::CursorIdentity) -> Option<(&str, &str)> {
    Some((
        identity
            .version
            .as_deref()
            .filter(|value| valid_version(value))?,
        identity
            .product_commit
            .as_deref()
            .filter(|value| valid_hex(value, 40))?,
    ))
}

fn valid_version(value: &str) -> bool {
    value.split('.').count() == 3
        && value.split('.').all(|part| {
            part.bytes().all(|byte| byte.is_ascii_digit())
                && (part == "0" || !part.starts_with('0'))
                && part.parse::<u64>().is_ok()
        })
}

fn valid_hex(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn fetch_package(
    agent: &ureq::Agent,
    version: &str,
    product_commit: &str,
) -> Result<Option<CompatibilityManifest>, String> {
    let tag = format!("{TAG_PREFIX}{version}-{product_commit}");
    let url = format!("{RELEASE_API}{tag}");
    let mut response = match network::with_retry(|| {
        agent
            .get(&url)
            .header("Accept", "application/vnd.github+json")
            .header("User-Agent", "cursor-i18n-zh-workbench")
            .call()
    }) {
        Ok(response) => response,
        Err(Error::StatusCode(404)) => return Ok(None),
        Err(error) => return Err(github_error(error)),
    };
    let release = response
        .body_mut()
        .with_config()
        .limit(512 * 1024)
        .read_json::<Release>()
        .map_err(|error| format!("Cursor 兼容 Release 响应无效: {error}"))?;
    if release.tag_name != tag || release.draft || !release.prerelease {
        return Err("Cursor 兼容 Release 的标签或发布状态无效".to_string());
    }
    let manifest_url = release_asset_url(&release, MANIFEST, None, MAX_METADATA_SIZE as u64)?;
    let data = download_bytes(agent, &manifest_url, MAX_METADATA_SIZE)?;
    let package: CompatibilityManifest = serde_json::from_slice(&data)
        .map_err(|error| format!("Cursor 兼容清单格式无效: {error}"))?;
    validate_manifest(&package, version, product_commit)?;
    release_asset_url(
        &release,
        ASSET,
        Some(package.assets.package.size),
        MAX_ASSET_SIZE,
    )?;
    Ok(Some(package))
}

fn validate_manifest(
    manifest: &CompatibilityManifest,
    version: &str,
    product_commit: &str,
) -> Result<(), String> {
    let asset = &manifest.assets.package;
    if manifest.schema != 1
        || manifest.channel != "stable"
        || manifest.platform != "win32-x64-user"
        || manifest.version != version
        || manifest.product_commit != product_commit
        || !valid_hex(&manifest.release_commit, 40)
        || !valid_hex(&manifest.source_commit, 40)
        || !valid_version(&manifest.engine_version)
        || manifest.validated_at.is_empty()
        || manifest.validated_at.len() > 64
        || manifest.validated_at.chars().any(char::is_control)
        || !valid_hex(&asset.sha256, 64)
        || !(1..=MAX_ASSET_SIZE).contains(&asset.size)
    {
        return Err("Cursor 兼容清单的构建、平台或文件信息不匹配".to_string());
    }
    Ok(())
}

fn release_asset_url(
    release: &Release,
    name: &str,
    expected_size: Option<u64>,
    size_limit: u64,
) -> Result<String, String> {
    let mut assets = release.assets.iter().filter(|asset| asset.name == name);
    let expected_url = format!(
        "{PROJECT_RELEASES_URL}/download/{}/{name}",
        release.tag_name
    );
    let asset = assets
        .next()
        .filter(|asset| {
            asset.browser_download_url == expected_url
                && (1..=size_limit).contains(&asset.size)
                && expected_size.is_none_or(|size| size == asset.size)
        })
        .ok_or_else(|| format!("Cursor 兼容 Release 资源缺失或信息不匹配: {name}"))?;
    if assets.next().is_some() {
        return Err(format!("Cursor 兼容 Release 资源重复: {name}"));
    }
    Ok(asset.browser_download_url.clone())
}

fn download_package(
    agent: &ureq::Agent,
    package: &CompatibilityManifest,
    progress: &mut impl FnMut(u8, String),
) -> Result<(PathBuf, bool), String> {
    let asset = &package.assets.package;
    let tag = format!("{TAG_PREFIX}{}-{}", package.version, package.product_commit);
    let url = format!("{PROJECT_RELEASES_URL}/download/{tag}/{ASSET}");
    let root = local_app_data()
        .join("updates")
        .join(tag)
        .join(&asset.sha256);
    make_plain_directory(&root)?;
    let path = root.join(ASSET);
    if verify_archive(&path, asset).is_ok() {
        progress(75, "已缓存兼容包通过 SHA256 校验".to_string());
        return Ok((path, true));
    }

    progress(12, "正在下载 Cursor 中文兼容包".to_string());
    let temp = root.join(format!(".download-{}.zip", unique_suffix()));
    let result = (|| {
        let hash = download_file(agent, &url, &temp, asset.size, |downloaded, _| {
            let percent = 12 + (downloaded.min(asset.size) * 57 / asset.size) as u8;
            progress(
                percent,
                format!("已下载 {:.1} MB", downloaded as f64 / 1_048_576.0),
            );
        })?;
        if hash != asset.sha256
            || fs::metadata(&temp)
                .map_err(|error| error.to_string())?
                .len()
                != asset.size
        {
            return Err("Cursor 兼容包的 SHA256 或文件大小校验失败".to_string());
        }
        replace_file(&temp, &path).map_err(|error| format!("无法保存 Cursor 兼容包: {error}"))?;
        progress(75, "兼容包已通过 SHA256 校验".to_string());
        Ok((path, false))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn verify_archive(path: &Path, asset: &PackageFile) -> Result<(), String> {
    let metadata = plain_metadata(path, false)?;
    if metadata.len() != asset.size || sha256_file(path, asset.size)? != asset.sha256 {
        return Err("Cursor 兼容包的 SHA256 或文件大小校验失败".to_string());
    }
    Ok(())
}

pub(crate) fn engine_base() -> PathBuf {
    local_app_data().join(ENGINE_NAME).join("engines")
}

fn managed_engine_directory(base: &Path, version: &str, product_commit: &str) -> PathBuf {
    base.join(format!("{version}-{product_commit}"))
}

pub fn managed_engine(identity: &cursor::CursorIdentity) -> Option<ManagedEngine> {
    supported_platform().then_some(())?;
    let (version, product_commit) = validated_identity(identity)?;
    read_managed_engine(&engine_base(), version, product_commit).ok()
}

fn read_managed_engine(
    base: &Path,
    version: &str,
    product_commit: &str,
) -> Result<ManagedEngine, String> {
    let directory = managed_engine_directory(base, version, product_commit);
    check_directory_chain(&directory)?;
    let marker: ActiveEngine = read_json(&directory.join("active.json"))?;
    if marker.schema != 1
        || marker.version != version
        || marker.product_commit != product_commit
        || !valid_version(&marker.engine_version)
        || !valid_hex(&marker.sha256, 64)
    {
        return Err("已安装的 Cursor 兼容引擎与当前构建不匹配".to_string());
    }
    let path = directory.join(&marker.sha256);
    validate_engine(&path, &marker.engine_version)?;
    Ok(ManagedEngine {
        path,
        sha256: marker.sha256,
    })
}

fn install_engine(
    identity: &cursor::CursorIdentity,
    package: &CompatibilityManifest,
    archive: &Path,
) -> Result<PathBuf, String> {
    let base = engine_base();
    let directory = managed_engine_directory(&base, &package.version, &package.product_commit);
    make_plain_directory(&directory)?;
    let engine = directory.join(&package.assets.package.sha256);
    if validate_engine(&engine, &package.engine_version).is_err() {
        make_plain_directory(&directory)?;
        let stage = directory.join(format!(".stage-{}", unique_suffix()));
        fs::create_dir(&stage).map_err(|error| format!("无法创建引擎暂存目录: {error}"))?;
        let result = (|| {
            extract_engine(archive, &stage, &package.assets.package.sha256)?;
            validate_engine(&stage, &package.engine_version)?;
            publish_staged_engine(&base, &stage, &engine)
        })();
        // This path was created by this invocation below the checked engine directory.
        if stage.exists() {
            let _ = remove_managed_directory(&base, &stage);
        }
        result?;
    }

    if !cursor::installed_identity().is_some_and(|current| {
        current.app_dir == identity.app_dir
            && current.version.as_deref() == Some(package.version.as_str())
            && current.product_commit.as_deref() == Some(package.product_commit.as_str())
    }) {
        return Err("Cursor 在更新期间改变了安装目录或构建, 请重新检查兼容包".to_string());
    }
    write_active_marker(&directory, package)?;
    Ok(engine)
}

fn publish_staged_engine(base: &Path, stage: &Path, engine: &Path) -> Result<(), String> {
    let stage_parent = stage
        .parent()
        .ok_or_else(|| "引擎暂存目录缺少父目录".to_string())?;
    if engine.parent() != Some(stage_parent) {
        return Err("引擎暂存目录与目标目录必须位于同一父目录".to_string());
    }
    plain_metadata(stage_parent, true)?;
    plain_metadata(stage, true)?;

    let previous = match fs::symlink_metadata(engine) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() || !metadata.is_dir() || reparse_point(&metadata) {
                return Err("已有兼容引擎目录不是安全的普通目录".to_string());
            }
            Some(stage_parent.join(format!(".damaged-{}", unique_suffix())))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(format!("无法读取已有兼容引擎目录: {error}")),
    };
    if let Some(previous) = &previous {
        fs::rename(engine, previous)
            .map_err(|error| format!("无法暂存损坏的兼容引擎目录: {error}"))?;
    }
    if let Err(error) = fs::rename(stage, engine) {
        let rollback = previous
            .as_ref()
            .map_or(Ok(()), |previous| fs::rename(previous, engine));
        return match rollback {
            Ok(()) => Err(format!("无法保存 Cursor 兼容引擎: {error}")),
            Err(rollback_error) => Err(format!(
                "无法保存 Cursor 兼容引擎: {error}; 恢复原目录失败: {rollback_error}"
            )),
        };
    }
    if let Some(previous) = previous {
        let _ = remove_managed_directory(base, &previous);
    }
    Ok(())
}

fn remove_managed_directory(base: &Path, directory: &Path) -> Result<(), String> {
    let metadata = fs::symlink_metadata(directory)
        .map_err(|error| format!("无法读取待清理的兼容引擎目录: {error}"))?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() || reparse_point(&metadata) {
        return Err("待清理的兼容引擎路径不是安全的普通目录".to_string());
    }
    let base = fs::canonicalize(base).map_err(|error| format!("无法验证兼容引擎目录: {error}"))?;
    let directory = fs::canonicalize(directory)
        .map_err(|error| format!("无法验证待清理的兼容引擎目录: {error}"))?;
    if !directory.starts_with(&base) || directory == base {
        return Err("待清理的兼容引擎目录超出管理范围".to_string());
    }
    fs::remove_dir_all(directory).map_err(|error| format!("无法清理旧兼容引擎目录: {error}"))
}

fn validate_engine(path: &Path, version: &str) -> Result<(), String> {
    #[derive(Deserialize)]
    struct EnginePackage {
        name: String,
        version: String,
    }

    check_directory_chain(path)?;
    let manifest: EnginePackage = read_json(&path.join("package.json"))?;
    if manifest.name != ENGINE_NAME || manifest.version != version {
        return Err("解包的引擎名称或版本与兼容清单不一致".to_string());
    }
    for parent in [
        "src",
        "dict",
        "node_modules/acorn",
        "node_modules/opencc-js",
    ] {
        check_directory_chain(&path.join(parent))?;
    }
    for file in [
        "src/cli.js",
        "dict/nls.json",
        "node_modules/acorn/package.json",
        "node_modules/opencc-js/package.json",
    ] {
        plain_metadata(&path.join(file), false)?;
    }
    Ok(())
}

fn write_active_marker(directory: &Path, package: &CompatibilityManifest) -> Result<(), String> {
    let marker = ActiveEngine {
        schema: 1,
        version: package.version.clone(),
        product_commit: package.product_commit.clone(),
        engine_version: package.engine_version.clone(),
        sha256: package.assets.package.sha256.clone(),
    };
    let path = directory.join("active.json");
    let temp = directory.join(format!(".active-{}.tmp", unique_suffix()));
    let data = serde_json::to_vec(&marker).map_err(|error| error.to_string())?;
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(&data)?;
        file.sync_all()?;
        drop(file);
        replace_file(&temp, &path)
    })();
    if let Err(error) = result {
        let _ = fs::remove_file(&temp);
        return Err(format!("无法启用 Cursor 兼容引擎: {error}"));
    }
    Ok(())
}

#[cfg(windows)]
fn replace_file(source: &Path, destination: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };

    let source = source
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    let destination = destination
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    let result = unsafe {
        MoveFileExW(
            source.as_ptr(),
            destination.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if result == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
fn replace_file(source: &Path, destination: &Path) -> std::io::Result<()> {
    if destination.exists() {
        fs::remove_file(destination)?;
    }
    fs::rename(source, destination)
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, String> {
    let metadata = plain_metadata(path, false)?;
    if metadata.len() > MAX_METADATA_SIZE as u64 {
        return Err(format!("引擎清单超过大小限制: {}", path.display()));
    }
    let mut data = Vec::new();
    fs::File::open(path)
        .and_then(|file| {
            file.take(MAX_METADATA_SIZE as u64 + 1)
                .read_to_end(&mut data)
        })
        .map_err(|error| format!("无法读取引擎清单 {}: {error}", path.display()))?;
    if data.len() > MAX_METADATA_SIZE {
        return Err(format!("引擎清单超过大小限制: {}", path.display()));
    }
    serde_json::from_slice(&data).map_err(|error| format!("引擎清单无效: {error}"))
}

fn make_plain_directory(path: &Path) -> Result<(), String> {
    if !path.is_absolute() {
        return Err("兼容包目录必须是绝对路径".to_string());
    }
    let mut ancestors = path.ancestors().collect::<Vec<_>>();
    ancestors.reverse();
    for parent in ancestors {
        if parent.as_os_str().is_empty() {
            continue;
        }
        match fs::create_dir(parent) {
            Ok(()) => {}
            Err(error) if parent.is_dir() => {
                let _ = error;
            }
            Err(error) => return Err(format!("无法创建兼容包目录 {}: {error}", parent.display())),
        }
        plain_metadata(parent, true)?;
    }
    Ok(())
}

fn check_directory_chain(path: &Path) -> Result<(), String> {
    for parent in path.ancestors() {
        if !parent.as_os_str().is_empty() {
            plain_metadata(parent, true)?;
        }
    }
    Ok(())
}

fn plain_metadata(path: &Path, directory: bool) -> Result<fs::Metadata, String> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| format!("无法读取兼容引擎路径 {}: {error}", path.display()))?;
    let expected_type = if directory {
        metadata.is_dir()
    } else {
        metadata.is_file()
    };
    if metadata.file_type().is_symlink() || reparse_point(&metadata) || !expected_type {
        return Err(format!("兼容引擎路径的文件类型无效: {}", path.display()));
    }
    Ok(metadata)
}

#[cfg(windows)]
fn reparse_point(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt as _;
    metadata.file_attributes() & 0x400 != 0
}

#[cfg(not(windows))]
fn reparse_point(_metadata: &fs::Metadata) -> bool {
    false
}

fn unique_suffix() -> String {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    format!("{:x}-{timestamp:x}-{sequence:x}", std::process::id())
}

#[cfg(windows)]
fn extract_engine(archive: &Path, stage: &Path, sha256: &str) -> Result<(), String> {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    const SCRIPT: &str = include_str!("../../resources/windows/extract-cursor-engine.ps1");
    let script_utf16 = SCRIPT
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();
    let windows = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let powershell = windows.join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let output = crate::adapters::hidden_command(&powershell.to_string_lossy())
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-EncodedCommand",
        ])
        .arg(STANDARD.encode(script_utf16))
        .env("I18N_CURSOR_ENGINE_ZIP", archive)
        .env("I18N_CURSOR_ENGINE_STAGING", stage)
        .env("I18N_CURSOR_ENGINE_SHA256", sha256)
        .output()
        .map_err(|error| format!("无法启动 Windows 兼容包解压: {error}"))?;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr);
        return Err(format!("Cursor 兼容包解压失败: {}", detail.trim()));
    }
    Ok(())
}

#[cfg(not(windows))]
fn extract_engine(_archive: &Path, _stage: &Path, _sha256: &str) -> Result<(), String> {
    Err("自动兼容包目前适用于 Windows x64".to_string())
}
