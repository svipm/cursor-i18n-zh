#[cfg(target_os = "macos")]
use super::resign_macos_app;
use super::{
    hidden_command, local_app_data, ActionRequest, AppStatus, BackupRecord, LocaleOption,
    NodeRuntimeStatus, OperationResult, ProgressSink,
};
use crate::cursor_compat::ENGINE_NAME;
use base64::{engine::general_purpose::STANDARD_NO_PAD, Engine as _};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc;
use std::sync::Mutex;
use std::thread;

const ADAPTER_VERSION: &str = "0.4.5";
const MIN_NODE_MAJOR: u32 = 18;
const BACKUP_ROOT_ENV: &str = "CURSOR_I18N_BACKUP_ROOT";
pub(crate) static CURSOR_ENGINE_OPERATION_LOCK: Mutex<()> = Mutex::new(());

struct BackupDetails {
    available: bool,
    path: Option<String>,
    files: usize,
    message: String,
}

struct CompatibilityDetails {
    compatible: bool,
    message: String,
}

#[derive(Clone)]
pub struct CursorIdentity {
    pub app_dir: PathBuf,
    pub version: Option<String>,
    pub product_commit: Option<String>,
}

const WORKBENCH_BUNDLE_MIN_SIZE: u64 = 64 * 1024;
const CURSOR_ANCHOR_TARGETS: [&str; 4] = [
    "out/vs/workbench/workbench.glass.main.js",
    "out/vs/workbench/workbench.desktop.main.js",
    "out/vs/workbench/workbench.anysphere-ui-automations.js",
    "out/main.js",
];

pub fn detect() -> AppStatus {
    let app_dir = cursor_app_dir();
    let cursor_identity = app_dir.as_deref().and_then(read_cursor_identity);
    let root = engine_root_for(cursor_identity.as_ref());
    let node_runtime = node_runtime_status();
    let node = node_runtime
        .compatible
        .then(|| node_runtime.version.clone())
        .flatten();
    let version = cursor_identity
        .as_ref()
        .and_then(|identity| identity.version.clone());
    let installed = app_dir.is_some();
    let compatibility = inspect_compatibility(app_dir.as_deref(), version.as_deref());
    let ready = installed && root.is_some() && node.is_some() && compatibility.compatible;
    let backup = match (&root, &version, &node, &cursor_identity) {
        (Some(root), Some(version), Some(_), Some(identity)) => {
            inspect_backup(root, version, identity)
        }
        (Some(root), Some(version), None, _) => {
            let path = operation_backup_root(root, version).join(version);
            BackupDetails {
                available: false,
                files: backup_file_count(&path),
                path: Some(path.to_string_lossy().into_owned()),
                message: format!("{}. Node.js 就绪后才能校验备份", node_runtime.message),
            }
        }
        _ => BackupDetails {
            available: false,
            path: None,
            files: 0,
            message: if installed {
                "Cursor 引擎或版本信息未就绪, 暂时无法创建备份".to_string()
            } else {
                "安装 Cursor 后才能创建版本备份".to_string()
            },
        },
    };
    let localized = match (&root, &version) {
        (Some(root), Some(version)) => operation_backup_root(root, version)
            .join(version)
            .join("install-state.json")
            .is_file(),
        _ => false,
    };

    let reason = if !installed {
        Some("未找到 Cursor 的 resources/app 目录".to_string())
    } else if !compatibility.compatible {
        Some(compatibility.message.clone())
    } else if root.is_none() {
        Some("未找到 cursor-i18n-zh 引擎文件".to_string())
    } else if node.is_none() {
        Some(node_runtime.message.clone())
    } else {
        None
    };

    AppStatus {
        id: "cursor",
        name: "Cursor",
        description: "AI 代码编辑器中文适配器",
        installed,
        ready,
        path: app_dir.map(|path| path.to_string_lossy().into_owned()),
        version,
        state: if !compatibility.compatible && installed {
            "结构待适配".to_string()
        } else if localized {
            "已汉化".to_string()
        } else if ready {
            "自动兼容".to_string()
        } else if installed {
            "环境未就绪".to_string()
        } else {
            "未安装".to_string()
        },
        state_tone: if compatibility.compatible && (localized || ready) {
            "success"
        } else {
            "warning"
        },
        adapter_version: ADAPTER_VERSION,
        backup_available: backup.available,
        backup_path: backup.path,
        backup_files: backup.files,
        backup_message: backup.message,
        localized,
        auto_compatible: compatibility.compatible,
        compatibility_message: compatibility.message,
        reason,
        locales: vec![
            LocaleOption {
                id: "zh-cn",
                label: "简体中文",
                tag: "zh-CN",
            },
            LocaleOption {
                id: "zh-tw",
                label: "繁體中文",
                tag: "zh-TW",
            },
        ],
    }
}

pub fn installed_identity() -> Option<CursorIdentity> {
    let app_dir = cursor_app_dir()?;
    read_cursor_identity(&app_dir)
}

fn read_cursor_identity(app_dir: &Path) -> Option<CursorIdentity> {
    let product = fs::read_to_string(app_dir.join("product.json")).ok()?;
    let product: Value = serde_json::from_str(&product).ok()?;
    Some(CursorIdentity {
        app_dir: app_dir.to_path_buf(),
        version: product
            .get("version")
            .and_then(Value::as_str)
            .map(str::to_string),
        product_commit: product
            .get("commit")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

fn inspect_compatibility(app_dir: Option<&Path>, version: Option<&str>) -> CompatibilityDetails {
    let Some(app_dir) = app_dir else {
        return CompatibilityDetails {
            compatible: false,
            message: "安装 Cursor 后自动检测资源结构".to_string(),
        };
    };
    let Some(version) = version else {
        return CompatibilityDetails {
            compatible: false,
            message: "Cursor product.json 缺少可识别版本, 已停止自动适配".to_string(),
        };
    };

    let mut targets = CURSOR_ANCHOR_TARGETS
        .iter()
        .filter(|relative| app_dir.join(relative).is_file())
        .map(|relative| relative.to_string())
        .collect::<std::collections::HashSet<_>>();
    let workbench = app_dir.join("out/vs/workbench");
    if let Ok(entries) = fs::read_dir(&workbench) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("workbench.")
                && name.ends_with(".js")
                && entry
                    .metadata()
                    .map(|metadata| {
                        metadata.is_file() && metadata.len() >= WORKBENCH_BUNDLE_MIN_SIZE
                    })
                    .unwrap_or(false)
            {
                targets.insert(format!("out/vs/workbench/{name}"));
            }
        }
    }

    if targets.is_empty() {
        CompatibilityDetails {
            compatible: false,
            message: format!(
                "Cursor {version} 未发现可补丁工作台入口, 资源结构可能已变化, 已停止自动适配"
            ),
        }
    } else {
        CompatibilityDetails {
            compatible: true,
            message: format!(
                "已按资源结构自动适配 Cursor {version}, 识别 {} 个入口包, 安装前仍会执行完整语法预检",
                targets.len()
            ),
        }
    }
}

pub fn run(request: &ActionRequest, sink: ProgressSink) -> Result<OperationResult, String> {
    if !matches!(request.locale.as_str(), "zh-cn" | "zh-tw") {
        return Err(format!("Cursor 不支持目标语言: {}", request.locale));
    }
    let command = match request.action.as_str() {
        "preview" => "check",
        "backup" => "backup",
        "install" => "install",
        "restore" => "restore",
        other => return Err(format!("Cursor 不支持操作: {other}")),
    };
    let _operation_guard = CURSOR_ENGINE_OPERATION_LOCK
        .try_lock()
        .map_err(|_| "已有 Cursor 汉化或引擎更新任务正在执行, 请稍后重试".to_string())?;
    let identity = installed_identity().ok_or_else(|| "未找到 Cursor 安装目录".to_string())?;
    let version = identity
        .version
        .as_deref()
        .filter(|value| is_version_directory(value))
        .ok_or_else(|| "无法读取可识别的 Cursor 版本".to_string())?;
    let root = engine_root_for(Some(&identity))
        .ok_or_else(|| "未找到 cursor-i18n-zh 引擎目录".to_string())?;
    let mut backup_root = operation_backup_root(&root, version);
    let node_executable =
        node_executable_path_buf().ok_or_else(|| "未找到 Node.js 18 或更高版本".to_string())?;
    let node = node_version_from_executable(&node_executable)
        .filter(|(_, major)| *major >= MIN_NODE_MAJOR)
        .map(|(version, _)| version)
        .ok_or_else(|| "未找到 Node.js 18 或更高版本".to_string())?;
    if request.action == "restore" {
        if let Some(selected_version) = request
            .backup_version
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            if selected_version != version {
                return Err(format!(
                    "备份版本 {selected_version} 与当前 Cursor {version} 不匹配, 已拒绝恢复"
                ));
            }
        }
    }
    sink.emit(8, "INFO", format!("Cursor 引擎已就绪, Node.js {node}."));

    if matches!(request.action.as_str(), "install" | "restore") {
        if request.action == "install" {
            sink.emit(12, "INFO", "正在执行安装前备份完整性门禁.");
        }
        backup_root = find_valid_backup_root(&root, &backup_root, version, &request.locale, &identity).map_err(|error| {
            let action = if request.action == "install" { "安装" } else { "恢复" };
            format!("{action}已停止: 当前 Cursor 版本的备份未通过完整校验. 请先创建并校验备份. 详情: {error}")
        })?;
        if request.action == "install" {
            sink.emit(16, "INFO", "当前版本备份已通过完整性门禁.");
        }
    }

    ensure_cursor_identity(&identity)?;

    let mut child = cursor_cli_command(
        &node_executable,
        &root,
        &backup_root,
        &identity,
        command,
        &request.locale,
    )
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .map_err(|error| format!("无法启动 Cursor 汉化引擎: {error}"))?;

    let (sender, receiver) = mpsc::channel::<(&'static str, String)>();
    if let Some(stdout) = child.stdout.take() {
        let sender = sender.clone();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                let _ = sender.send(("INFO", line));
            }
        });
    }
    if let Some(stderr) = child.stderr.take() {
        let sender = sender.clone();
        thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                let _ = sender.send(("WARN", line));
            }
        });
    }
    drop(sender);

    let mut progress = 15u8;
    let mut tail = Vec::new();
    for (level, line) in receiver {
        progress = progress.saturating_add(5).min(92);
        sink.emit(progress, level, &line);
        tail.push(line);
        if tail.len() > 8 {
            tail.remove(0);
        }
    }
    let status = child
        .wait()
        .map_err(|error| format!("等待 Cursor 汉化引擎失败: {error}"))?;
    if !status.success() {
        return Err(format!(
            "Cursor 操作失败, exit {:?}: {}",
            status.code(),
            tail.join("; ")
        ));
    }

    ensure_cursor_identity(&identity)?;

    if matches!(request.action.as_str(), "install" | "restore") {
        finalize_platform_install(&identity.app_dir)?;
    }

    sink.emit(100, "DONE", "Cursor 操作已完成.");
    let title = match request.action.as_str() {
        "preview" => "Cursor 预检通过",
        "backup" => "Cursor 备份已校验",
        "install" => "Cursor 汉化完成",
        _ => "Cursor 已恢复原版",
    };
    let backup_path = matches!(request.action.as_str(), "backup" | "install")
        .then(|| backup_root.join(version).to_string_lossy().into_owned());
    Ok(OperationResult {
        app_id: "cursor".to_string(),
        action: request.action.clone(),
        title: title.to_string(),
        message: tail.last().cloned().unwrap_or_else(|| title.to_string()),
        files_changed: 0,
        replacements: 0,
        backup_path,
    })
}

pub fn list_backups() -> Vec<BackupRecord> {
    let identity = installed_identity();
    let current_root = identity
        .as_ref()
        .and_then(|identity| engine_root_for(Some(identity)));
    let mut roots = vec![
        local_app_data().join("backups/cursor"),
        backup_root(&local_app_data().join(ENGINE_NAME)),
    ];
    if let Some(root) = current_root {
        let bundled = root.join("backup");
        if !roots.iter().any(|known| paths_equal(known, &bundled)) {
            roots.push(bundled);
        }
    }
    let mut engine_candidates = cursor_app_candidates();
    engine_candidates.push(local_app_data().join("cursor-i18n-zh"));
    engine_candidates.push(local_app_data());
    engine_candidates.extend(std::env::var_os("CURSOR_I18N_ROOT").map(PathBuf::from));
    if let Ok(executable) = std::env::current_exe() {
        engine_candidates.extend(executable.ancestors().map(Path::to_path_buf));
    }
    for engine in engine_candidates
        .into_iter()
        .filter(|path| is_engine_root(path))
    {
        for candidate in [engine.clone(), engine.join("backup")] {
            if !roots.iter().any(|known| paths_equal(known, &candidate)) {
                roots.push(candidate);
            }
        }
    }
    if let Some(override_root) = std::env::var_os(BACKUP_ROOT_ENV).map(PathBuf::from) {
        roots.insert(0, override_root);
    }
    let current_version = identity
        .as_ref()
        .and_then(|identity| identity.version.clone());
    let mut seen = std::collections::HashSet::new();
    let mut records = roots
        .into_iter()
        .filter_map(|root| fs::read_dir(root).ok())
        .flat_map(|entries| entries.filter_map(Result::ok))
        .filter(|entry| entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false))
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| seen.insert(name.to_string_lossy().to_lowercase()))
        })
        .map(|path| cursor_backup_record(&path, current_version.as_deref()))
        .collect::<Vec<_>>();
    records.sort_by(|left, right| right.version.cmp(&left.version));
    records
}

fn cursor_backup_record(path: &Path, current_version: Option<&str>) -> BackupRecord {
    let directory_version = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "未知".to_string());
    let mut version = directory_version.clone();
    let mut created_at_iso = None;
    let mut files = 0usize;
    let validation = (|| {
        let raw = fs::read_to_string(path.join("meta.json"))
            .map_err(|error| format!("备份元数据不可读: {error}"))?;
        let meta: Value =
            serde_json::from_str(&raw).map_err(|error| format!("备份元数据格式错误: {error}"))?;
        version = meta
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or(&directory_version)
            .to_string();
        created_at_iso = meta
            .get("createdAt")
            .and_then(Value::as_str)
            .map(str::to_string);
        if version != directory_version {
            return Err("备份目录版本与元数据不一致".to_string());
        }
        let manifest_files = meta
            .get("files")
            .and_then(Value::as_object)
            .ok_or_else(|| "备份元数据缺少文件清单".to_string())?;
        files = manifest_files.len();
        if files == 0 {
            return Err("备份文件清单为空".to_string());
        }
        for (relative, expected) in manifest_files {
            let relative_path = Path::new(relative);
            if relative_path.is_absolute()
                || relative_path
                    .components()
                    .any(|part| !matches!(part, Component::Normal(_)))
            {
                return Err(format!("备份文件路径不安全: {relative}"));
            }
            let source = path.join("files").join(relative_path);
            let expected_size = expected
                .get("size")
                .and_then(Value::as_u64)
                .ok_or_else(|| format!("备份文件缺少大小记录: {relative}"))?;
            let expected_hash = expected
                .get("sha256")
                .and_then(Value::as_str)
                .ok_or_else(|| format!("备份文件缺少哈希记录: {relative}"))?;
            let actual_size = fs::metadata(&source)
                .map_err(|error| format!("备份文件不可读 {relative}: {error}"))?
                .len();
            if actual_size != expected_size {
                return Err(format!("备份文件大小不匹配: {relative}"));
            }
            if sha256_file_base64(&source)? != expected_hash {
                return Err(format!("备份文件 SHA256 不匹配: {relative}"));
            }
        }
        Ok(())
    })();
    let valid = validation.is_ok();
    let current = current_version == Some(version.as_str());
    let can_restore = valid && current;
    let (status, detail) = match validation {
        Ok(()) if current => (
            "可恢复".to_string(),
            "完整性校验通过, 与当前安装版本匹配".to_string(),
        ),
        Ok(()) => (
            "历史备份".to_string(),
            "完整性校验通过, 仅支持恢复到相同软件版本".to_string(),
        ),
        Err(error) => ("校验失败".to_string(), error),
    };
    BackupRecord {
        id: format!("cursor:{directory_version}"),
        app_id: "cursor".to_string(),
        app_name: "Cursor".to_string(),
        version,
        created_at_iso,
        created_at_unix: None,
        path: path.to_string_lossy().into_owned(),
        files,
        valid,
        current,
        can_restore,
        status,
        detail,
    }
}

fn sha256_file_base64(path: &Path) -> Result<String, String> {
    let mut file = fs::File::open(path)
        .map_err(|error| format!("读取备份文件失败 {}: {error}", path.display()))?;
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| format!("读取备份文件失败 {}: {error}", path.display()))?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
    }
    Ok(STANDARD_NO_PAD.encode(hash.finalize()))
}

fn inspect_backup(root: &Path, version: &str, identity: &CursorIdentity) -> BackupDetails {
    let preferred = operation_backup_root(root, version);
    let mut found_path = None;
    let mut first_error = None;
    for candidate in backup_root_candidates(root, &preferred) {
        let path = candidate.join(version);
        if !path.is_dir() {
            continue;
        }
        found_path.get_or_insert_with(|| path.clone());
        match run_backup_check(root, &candidate, "zh-cn", identity) {
            Ok(message) => {
                let files = backup_file_count(&path);
                return BackupDetails {
                    available: true,
                    path: Some(path.to_string_lossy().into_owned()),
                    files,
                    message: if message.is_empty() {
                        "备份身份, 版本, commit, 文件大小和 SHA256 校验通过".to_string()
                    } else {
                        message
                    },
                };
            }
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
    }
    let Some(path) = found_path else {
        return BackupDetails {
            available: false,
            path: Some(preferred.join(version).to_string_lossy().into_owned()),
            files: 0,
            message: "未创建当前 Cursor 版本的原始备份".to_string(),
        };
    };
    BackupDetails {
        available: false,
        files: backup_file_count(&path),
        path: Some(path.to_string_lossy().into_owned()),
        message: format!("备份校验失败: {}", first_error.unwrap_or_default()),
    }
}

fn backup_file_count(path: &Path) -> usize {
    fs::read_to_string(path.join("meta.json"))
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|meta| {
            meta.get("files")
                .and_then(Value::as_object)
                .map(|files| files.len())
        })
        .unwrap_or(0)
}

fn run_backup_check(
    root: &Path,
    backup_root: &Path,
    locale: &str,
    identity: &CursorIdentity,
) -> Result<String, String> {
    let node_executable =
        node_executable_path_buf().ok_or_else(|| "未找到 Node.js 18 或更高版本".to_string())?;
    let output = cursor_cli_command(
        &node_executable,
        root,
        backup_root,
        identity,
        "backup-check",
        locale,
    )
    .current_dir(root)
    .output()
    .map_err(|error| format!("无法启动 Cursor 汉化引擎: {error}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let detail = stdout
        .lines()
        .chain(stderr.lines())
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .rev()
        .take(6)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join("; ");
    if output.status.success() {
        Ok(detail)
    } else if detail.is_empty() {
        Err(format!("backup-check 退出码 {:?}", output.status.code()))
    } else {
        Err(detail)
    }
}

pub fn engine_root() -> Option<PathBuf> {
    engine_root_for(installed_identity().as_ref())
}

pub fn engine_root_for(identity: Option<&CursorIdentity>) -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("CURSOR_I18N_ROOT").map(PathBuf::from) {
        if is_engine_root(&path) {
            return Some(path);
        }
    }

    if let Some(identity) = identity {
        if let Some(engine) = crate::cursor_compat::managed_engine(identity) {
            if is_engine_root(&engine.path) {
                return Some(engine.path);
            }
        }
    }

    let mut starts = Vec::new();
    if let Ok(path) = std::env::current_exe() {
        #[cfg(target_os = "macos")]
        if let Some(macos_dir) = path.parent() {
            starts.push(macos_dir.join("../Resources/engine"));
        }
        starts.push(path);
    }
    if let Ok(path) = std::env::current_dir() {
        starts.push(path);
    }
    for start in starts {
        for ancestor in start.ancestors() {
            if is_engine_root(ancestor) {
                return Some(ancestor.to_path_buf());
            }
        }
    }
    None
}

fn backup_root(engine_root: &Path) -> PathBuf {
    if let Some(path) = std::env::var_os(BACKUP_ROOT_ENV).map(PathBuf::from) {
        return path;
    }
    #[cfg(target_os = "windows")]
    {
        engine_root.join("backup")
    }
    #[cfg(not(target_os = "windows"))]
    let _ = engine_root;
    #[cfg(target_os = "macos")]
    {
        local_app_data().join("backups/cursor")
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    engine_root.join("backup")
}

pub fn cursor_cli_command(
    node_executable: &Path,
    root: &Path,
    backup_root: &Path,
    identity: &CursorIdentity,
    operation: &str,
    locale: &str,
) -> std::process::Command {
    let mut command = hidden_command(&node_executable.to_string_lossy());
    command
        .arg(root.join("src").join("cli.js"))
        .arg(operation)
        .args(["--locale", locale])
        .env(BACKUP_ROOT_ENV, backup_root)
        .env("CURSOR_APP_DIR", &identity.app_dir)
        .env(
            "CURSOR_I18N_EXPECTED_VERSION",
            identity.version.as_deref().unwrap_or_default(),
        )
        .env(
            "CURSOR_I18N_EXPECTED_COMMIT",
            identity.product_commit.as_deref().unwrap_or_default(),
        )
        .env("CURSOR_I18N_PREFER_EMBEDDED_LANGUAGE_PACK", "1")
        .current_dir(root);
    command
}

fn operation_backup_root(engine_root: &Path, version: &str) -> PathBuf {
    let preferred = backup_root(engine_root);
    backup_root_candidates(engine_root, &preferred)
        .into_iter()
        .find(|candidate| candidate.join(version).is_dir())
        .unwrap_or(preferred)
}

fn backup_root_candidates(engine_root: &Path, preferred: &Path) -> Vec<PathBuf> {
    let mut candidates = vec![preferred.to_path_buf()];
    candidates.extend(legacy_backup_roots(engine_root));
    candidates.push(local_app_data().join("backups/cursor"));
    candidates.push(backup_root(engine_root));
    let mut seen = std::collections::HashSet::new();
    candidates
        .into_iter()
        .filter(|candidate| seen.insert(candidate.to_string_lossy().to_lowercase()))
        .collect()
}

fn find_valid_backup_root(
    engine_root: &Path,
    preferred: &Path,
    version: &str,
    locale: &str,
    identity: &CursorIdentity,
) -> Result<PathBuf, String> {
    let mut first_error = None;
    let mut found = false;
    for candidate in backup_root_candidates(engine_root, preferred) {
        if !candidate.join(version).is_dir() {
            continue;
        }
        found = true;
        match run_backup_check(engine_root, &candidate, locale, identity) {
            Ok(_) => return Ok(candidate),
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
    }
    if !found {
        return run_backup_check(engine_root, preferred, locale, identity)
            .map(|_| preferred.to_path_buf());
    }
    Err(first_error.unwrap_or_else(|| "未找到完整的 Cursor 版本备份".to_string()))
}

fn legacy_backup_roots(engine_root: &Path) -> Vec<PathBuf> {
    let mut engines = vec![engine_root.to_path_buf()];
    if let Some(engine) = engine_root
        .ancestors()
        .skip(1)
        .find(|path| is_engine_root(path))
    {
        engines.push(engine.to_path_buf());
    }
    engines.push(local_app_data().join("cursor-i18n-zh"));
    engines.extend(std::env::var_os("CURSOR_I18N_ROOT").map(PathBuf::from));
    engines.extend(cursor_app_candidates());
    if let Ok(executable) = std::env::current_exe() {
        engines.extend(executable.ancestors().map(Path::to_path_buf));
    }
    let mut roots: Vec<PathBuf> = Vec::new();
    for engine in engines.into_iter().filter(|path| is_engine_root(path)) {
        for root in [engine.clone(), engine.join("backup")] {
            if !roots.iter().any(|known| paths_equal(known, &root)) {
                roots.push(root);
            }
        }
    }
    roots
}

fn ensure_cursor_identity(expected: &CursorIdentity) -> Result<(), String> {
    let current =
        installed_identity().ok_or_else(|| "操作期间未找到 Cursor 安装目录".to_string())?;
    if current.app_dir != expected.app_dir
        || current.version != expected.version
        || current.product_commit != expected.product_commit
    {
        return Err("Cursor 在汉化操作期间改变了安装目录或构建版本, 请重新运行操作".to_string());
    }
    Ok(())
}

fn paths_equal(left: &Path, right: &Path) -> bool {
    left.to_string_lossy()
        .eq_ignore_ascii_case(&right.to_string_lossy())
}

fn is_version_directory(value: &str) -> bool {
    let parts = value.split('.').collect::<Vec<_>>();
    parts.len() == 3
        && parts.iter().all(|part| {
            !part.is_empty()
                && part.bytes().all(|byte| byte.is_ascii_digit())
                && (part == &"0" || !part.starts_with('0'))
                && part.parse::<u64>().is_ok()
        })
}

pub fn node_runtime_status() -> NodeRuntimeStatus {
    let Some(node_executable) = node_executable_path_buf() else {
        return NodeRuntimeStatus {
            installed: false,
            compatible: false,
            version: None,
            executable: None,
            required_version: ">=18",
            message: "未检测到 Node.js. Cursor 汉化需要 Node.js 18 或更高版本".to_string(),
        };
    };
    let executable = Some(node_executable.to_string_lossy().into_owned());
    let Some((version, major)) = node_version_from_executable(&node_executable) else {
        return NodeRuntimeStatus {
            installed: true,
            compatible: false,
            version: None,
            executable,
            required_version: ">=18",
            message: "已找到 Node.js, 但命令无法运行或版本无法识别. Cursor 汉化需要 Node.js 18 或更高版本".to_string(),
        };
    };
    let compatible = major >= MIN_NODE_MAJOR;
    NodeRuntimeStatus {
        installed: true,
        compatible,
        version: Some(version.clone()),
        executable,
        required_version: ">=18",
        message: if compatible {
            format!("Node.js {version} 已就绪, 可以使用 Cursor 汉化功能")
        } else {
            format!("Node.js {version} 版本过低, 请升级到 18 或更高版本")
        },
    }
}

fn parse_node_version(raw: &str) -> Option<(String, u32)> {
    let version = raw.trim().trim_start_matches('v').to_string();
    let major = version.split('.').next()?.parse::<u32>().ok()?;
    Some((version, major))
}

fn node_version_from_executable(executable: &Path) -> Option<(String, u32)> {
    let output = hidden_command(&executable.to_string_lossy())
        .arg("--version")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_node_version(&String::from_utf8_lossy(&output.stdout))
}

fn node_executable_path_buf() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(path) = std::env::var_os("NODE_BINARY").map(PathBuf::from) {
        candidates.push(path);
    }

    #[cfg(target_os = "windows")]
    let locator = hidden_command("where.exe").arg("node").output().ok();
    #[cfg(not(target_os = "windows"))]
    let locator = hidden_command("which").arg("node").output().ok();
    if let Some(output) = locator.filter(|output| output.status.success()) {
        candidates.extend(
            String::from_utf8_lossy(&output.stdout)
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(PathBuf::from),
        );
    }

    #[cfg(target_os = "macos")]
    candidates.extend(macos_node_candidates());

    let mut fallback = None;
    for path in candidates {
        if !path.is_file() {
            continue;
        }
        let Some((_, major)) = node_version_from_executable(&path) else {
            continue;
        };
        if major >= MIN_NODE_MAJOR {
            return Some(path);
        }
        if fallback.is_none() {
            fallback = Some(path);
        }
    }
    fallback
}

#[cfg(target_os = "macos")]
fn macos_node_candidates() -> Vec<PathBuf> {
    let mut candidates = vec![
        PathBuf::from("/opt/homebrew/bin/node"),
        PathBuf::from("/usr/local/bin/node"),
        PathBuf::from("/usr/local/opt/node/bin/node"),
    ];
    let Some(home) = std::env::var_os("I18N_WORKBENCH_USER_HOME")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
    else {
        return candidates;
    };
    candidates.extend([
        home.join(".volta/bin/node"),
        home.join(".asdf/shims/node"),
        home.join(".local/share/mise/shims/node"),
        home.join(".local/share/fnm/aliases/default/bin/node"),
    ]);
    let nvm_versions = home.join(".nvm/versions/node");
    if let Ok(entries) = fs::read_dir(nvm_versions) {
        let mut versions = entries
            .flatten()
            .map(|entry| entry.path().join("bin/node"))
            .filter(|path| path.is_file())
            .collect::<Vec<_>>();
        versions.sort();
        versions.reverse();
        candidates.extend(versions);
    }
    candidates
}

fn is_engine_root(path: &Path) -> bool {
    path.join("src").join("cli.js").is_file()
        && path.join("dict").is_dir()
        && path.join("package.json").is_file()
}

pub fn has_explicit_engine_root() -> bool {
    std::env::var_os("CURSOR_I18N_ROOT").is_some()
}

fn cursor_app_dir() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("CURSOR_APP_DIR").map(PathBuf::from) {
        if is_cursor_app_dir(&path) {
            return Some(path);
        }
    }

    if let Some(exe) = std::env::var_os("CURSOR_EXE").map(PathBuf::from) {
        if let Some(path) = app_dir_from_exe(&exe) {
            return Some(path);
        }
    }

    cursor_app_candidates()
        .into_iter()
        .find(|path| is_cursor_app_dir(path))
}

#[cfg(target_os = "windows")]
fn cursor_app_candidates() -> Vec<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let program = std::env::var_os("ProgramFiles").map(PathBuf::from);
    let program_x86 = std::env::var_os("ProgramFiles(x86)").map(PathBuf::from);
    [
        local.map(|path| path.join("Programs/Cursor/resources/app")),
        program.map(|path| path.join("Cursor/resources/app")),
        program_x86.map(|path| path.join("Cursor/resources/app")),
    ]
    .into_iter()
    .flatten()
    .collect()
}

#[cfg(target_os = "macos")]
fn cursor_app_candidates() -> Vec<PathBuf> {
    let mut candidates = vec![PathBuf::from(
        "/Applications/Cursor.app/Contents/Resources/app",
    )];
    if let Some(home) = std::env::var_os("I18N_WORKBENCH_USER_HOME")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
    {
        candidates.push(home.join("Applications/Cursor.app/Contents/Resources/app"));
    }
    candidates
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn cursor_app_candidates() -> Vec<PathBuf> {
    vec![
        PathBuf::from("/usr/share/cursor/resources/app"),
        PathBuf::from("/opt/Cursor/resources/app"),
    ]
}

fn app_dir_from_exe(exe: &Path) -> Option<PathBuf> {
    let parent = exe.parent()?;
    let candidates = [
        parent.join("resources").join("app"),
        parent.join("../Resources/app"),
        parent.join("../resources/app"),
    ];
    candidates.into_iter().find(|path| is_cursor_app_dir(path))
}

fn is_cursor_app_dir(path: &Path) -> bool {
    path.join("product.json").is_file() && path.join("out").is_dir()
}

fn read_version(app_dir: &Path) -> Option<String> {
    let raw = fs::read_to_string(app_dir.join("product.json")).ok()?;
    let product: Value = serde_json::from_str(&raw).ok()?;
    product.get("version")?.as_str().map(str::to_string)
}

#[cfg(target_os = "macos")]
fn finalize_platform_install(app_dir: &Path) -> Result<(), String> {
    let app = app_dir
        .ancestors()
        .find(|path| path.extension().and_then(|value| value.to_str()) == Some("app"))
        .ok_or_else(|| format!("无法从 {} 定位 Cursor.app", app_dir.display()))?;
    resign_macos_app(app, "Cursor.app", false)
}

#[cfg(not(target_os = "macos"))]
fn finalize_platform_install(_app_dir: &Path) -> Result<(), String> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SANDBOX_SEQUENCE: AtomicU64 = AtomicU64::new(0);

    fn sandbox() -> PathBuf {
        std::env::temp_dir().join(format!(
            "i18n-workbench-cursor-test-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos(),
            SANDBOX_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ))
    }

    #[test]
    fn reads_cursor_product_version_and_commit_for_compatibility_updates() {
        let app_dir = sandbox();
        fs::create_dir_all(&app_dir).unwrap();
        fs::write(
            app_dir.join("product.json"),
            r#"{"version":"3.32.10","commit":"0123456789012345678901234567890123456789"}"#,
        )
        .unwrap();

        let identity = read_cursor_identity(&app_dir).unwrap();
        assert_eq!(identity.version.as_deref(), Some("3.32.10"));
        assert_eq!(
            identity.product_commit.as_deref(),
            Some("0123456789012345678901234567890123456789")
        );
    }

    #[test]
    fn managed_engine_still_prefers_existing_legacy_backup() {
        let root = sandbox();
        let legacy = root.join("legacy-engine");
        let managed = legacy.join("engines/3.32.10-commit/sha");
        fs::create_dir_all(managed.join("src")).unwrap();
        fs::create_dir_all(managed.join("dict")).unwrap();
        fs::write(managed.join("src/cli.js"), "").unwrap();
        fs::write(managed.join("dict/nls.json"), "{}").unwrap();
        fs::write(managed.join("package.json"), "{}").unwrap();
        fs::create_dir_all(legacy.join("src")).unwrap();
        fs::create_dir_all(legacy.join("dict")).unwrap();
        fs::write(legacy.join("src/cli.js"), "").unwrap();
        fs::write(legacy.join("dict/nls.json"), "{}").unwrap();
        fs::write(legacy.join("package.json"), "{}").unwrap();
        fs::create_dir_all(legacy.join("backup/3.32.10")).unwrap();

        assert_eq!(
            operation_backup_root(&managed, "3.32.10"),
            legacy.join("backup")
        );
        let _ = fs::remove_dir_all(root);
    }

    fn write_backup(path: &Path, version: &str) {
        let relative = "out/test.js";
        let source = path.join("files").join(relative);
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::write(&source, b"console.log('original');\n").unwrap();
        let size = fs::metadata(&source).unwrap().len();
        let sha256 = sha256_file_base64(&source).unwrap();
        let meta = serde_json::json!({
            "version": version,
            "commit": "test-commit",
            "createdAt": "2026-07-15T12:00:00.000Z",
            "files": {
                (relative): { "size": size, "sha256": sha256 }
            }
        });
        fs::write(
            path.join("meta.json"),
            serde_json::to_vec_pretty(&meta).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn hashes_cursor_backups_with_node_compatible_base64() {
        let root = sandbox();
        fs::create_dir_all(&root).unwrap();
        let source = root.join("original.txt");
        fs::write(&source, b"original").unwrap();

        assert_eq!(
            sha256_file_base64(&source).unwrap(),
            "BoLF8gdvCZw0z90VqeBjhJ7UN6SWd+b8xbQZjHZXW+U"
        );
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn backup_record_validates_sha256_and_current_version() {
        let root = sandbox();
        let backup = root.join("3.11.19");
        write_backup(&backup, "3.11.19");

        let record = cursor_backup_record(&backup, Some("3.11.19"));
        assert!(record.valid);
        assert!(record.current);
        assert!(record.can_restore);
        assert_eq!(record.files, 1);
        assert_eq!(
            record.created_at_iso.as_deref(),
            Some("2026-07-15T12:00:00.000Z")
        );

        fs::write(backup.join("files/out/test.js"), b"damaged").unwrap();
        let damaged = cursor_backup_record(&backup, Some("3.11.19"));
        assert!(!damaged.valid);
        assert!(!damaged.can_restore);
        assert_eq!(damaged.status, "校验失败");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn backup_record_rejects_restore_to_different_version() {
        let root = sandbox();
        let backup = root.join("3.10.0");
        write_backup(&backup, "3.10.0");

        let record = cursor_backup_record(&backup, Some("3.11.19"));
        assert!(record.valid);
        assert!(!record.current);
        assert!(!record.can_restore);
        assert_eq!(record.status, "历史备份");
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn detects_unknown_future_workbench_bundle_by_structure() {
        let root = sandbox();
        let workbench = root.join("out/vs/workbench");
        fs::create_dir_all(&workbench).unwrap();
        fs::write(
            workbench.join("workbench.future-shell.main.js"),
            vec![b'x'; WORKBENCH_BUNDLE_MIN_SIZE as usize + 1],
        )
        .unwrap();

        let compatibility = inspect_compatibility(Some(&root), Some("99.0.0"));
        assert!(compatibility.compatible);
        assert!(compatibility.message.contains("自动适配 Cursor 99.0.0"));

        fs::remove_file(workbench.join("workbench.future-shell.main.js")).unwrap();
        let incompatible = inspect_compatibility(Some(&root), Some("99.0.0"));
        assert!(!incompatible.compatible);
        assert!(incompatible.message.contains("已停止自动适配"));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn parses_supported_node_versions() {
        assert_eq!(
            parse_node_version("v24.18.0\r\n"),
            Some(("24.18.0".to_string(), 24))
        );
        assert_eq!(
            parse_node_version("18.20.8"),
            Some(("18.20.8".to_string(), 18))
        );
    }

    #[test]
    fn rejects_unrecognizable_node_versions() {
        assert_eq!(parse_node_version("node-current"), None);
        assert_eq!(parse_node_version(""), None);
    }
}
