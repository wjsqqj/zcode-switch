
use crate::i18n::{tr, trf};
use crate::quota;
use crate::zcrypto;
use chrono::Local;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use uuid::Uuid;

#[cfg(windows)]
fn no_window(prog: &str) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    let mut c = std::process::Command::new(prog);
    c.creation_flags(0x0800_0000);
    c
}
#[cfg(not(windows))]
fn no_window(prog: &str) -> std::process::Command {
    std::process::Command::new(prog)
}

#[cfg(windows)]
fn detached(mut c: std::process::Command) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    c.creation_flags(0x0000_0008 | 0x0000_0200);
    c
}
#[cfg(not(windows))]
fn detached(mut c: std::process::Command) -> std::process::Command {
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;
    c.process_group(0);
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    c
}

pub struct Paths {
    pub home: PathBuf,
    pub data_root: PathBuf,
}

pub(crate) fn pick_home(zswitch: Option<PathBuf>, userprofile: Option<PathBuf>, home_env: Option<PathBuf>) -> PathBuf {
    zswitch
        .or(userprofile)
        .or(home_env)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn abs_env_path(name: &str) -> Option<PathBuf> {
    let raw = std::env::var(name).ok()?;
    let t = raw.trim();
    if t.is_empty() {
        return None;
    }
    let p = PathBuf::from(t);
    p.is_absolute().then_some(p)
}

fn bootstrap_data_base_dir(home: &Path) -> Option<PathBuf> {
    fs::read_to_string(home.join(".zcode").join("v2").join("setting.json"))
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|v| v.get("dataBaseDir").and_then(|d| d.as_str()).map(|s| s.trim().to_string()))
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .filter(|d| d.is_absolute())
}

pub(crate) fn resolve_data_root(home: &Path) -> PathBuf {
    if let Some(d) = abs_env_path("ZCODE_SWITCH_DATA_ROOT") {
        return d;
    }
    if let Some(d) = bootstrap_data_base_dir(home) {
        return d;
    }
    if let Some(d) = abs_env_path("ZCODE_DATA_BASE_DIR") {
        return d;
    }
    home.to_path_buf()
}

impl Paths {
    pub fn detect() -> Paths {
        let home = pick_home(
            std::env::var("ZCODE_SWITCH_HOME").ok().map(PathBuf::from),
            std::env::var("USERPROFILE").ok().map(PathBuf::from),
            std::env::var("HOME").ok().map(PathBuf::from),
        );
        let data_root = resolve_data_root(&home);
        Paths { home, data_root }
    }

    pub fn store_dir(&self) -> PathBuf { self.home.join(".zcode-switch") }
    pub fn accounts_dir(&self) -> PathBuf { self.store_dir().join("accounts") }
    pub fn settings_file(&self) -> PathBuf { self.store_dir().join("settings.json") }
    pub fn zcode_dir(&self) -> PathBuf { self.data_root.join(".zcode") }
    pub fn live_file(&self) -> PathBuf { self.zcode_dir().join("v2").join("credentials.json") }
    pub fn live_config(&self) -> PathBuf { self.zcode_dir().join("v2").join("config.json") }
    pub fn live_telemetry(&self) -> PathBuf { self.zcode_dir().join("v2").join("telemetry-state.json") }
    pub fn live_setting(&self) -> PathBuf { self.home.join(".zcode").join("v2").join("setting.json") }
    pub fn live_plan_cache(&self) -> PathBuf { self.zcode_dir().join("v2").join("coding-plan-cache.json") }

    pub fn ensure_dirs(&self) -> Result<(), String> {
        fs::create_dir_all(self.accounts_dir()).map_err(|e| trf("err.store.mk_accounts_dir", &[("e", &e.to_string())]))?;
        Ok(())
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Account {
    pub id: String,
    pub name: String,
    pub created_at: String,
    pub updated_at: String,
    pub hash: String,
    pub credentials: Value,
    #[serde(default)]
    pub config: Option<Value>,
    #[serde(default)]
    pub virtual_device_mid: Option<String>,
    #[serde(default)]
    pub virtual_arms_uid: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct Settings {
    pub zcode_path: Option<String>,
    pub launch_after_switch: Option<bool>,
    pub close_to_tray: Option<bool>,
    #[serde(default)]
    pub hot_switch: Option<bool>,
    #[serde(default)]
    pub auth_proxy_on: Option<bool>,
    #[serde(default)]
    pub auth_proxy_url: Option<String>,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub auto_claim: Option<bool>,
    /// 活动探测（默认关）：开启后按抖动节奏只读探测 marketing/touch，发现新活动提醒。
    #[serde(default)]
    pub activity_probe: Option<bool>,
    /// 到点自动领取（默认关，依赖 auto_claim）：活动开始后触发一次自动领取。
    #[serde(default)]
    pub claim_at_effective: Option<bool>,
}

impl Settings {
    pub fn launch_after_switch(&self) -> bool { self.launch_after_switch.unwrap_or(true) }
    pub fn close_to_tray(&self) -> bool { self.close_to_tray.unwrap_or(true) }
    pub fn hot_switch(&self) -> bool { self.hot_switch.unwrap_or(false) }
    pub fn auto_claim(&self) -> bool { self.auto_claim.unwrap_or(false) }
    pub fn activity_probe(&self) -> bool { self.activity_probe.unwrap_or(false) }
    pub fn claim_at_effective(&self) -> bool { self.claim_at_effective.unwrap_or(false) }
    pub fn auth_proxy(&self) -> Option<&str> {
        if self.auth_proxy_on.unwrap_or(false) {
            self.auth_proxy_url.as_deref().map(str::trim).filter(|s| !s.is_empty())
        } else {
            None
        }
    }
}

#[derive(Serialize, Clone, Debug)]
pub struct AccountSummary {
    pub id: String,
    pub name: String,
    pub created_at: String,
    pub updated_at: String,
    pub is_active: bool,
    pub has_config: bool,
    pub has_user_info: bool,
    pub jwt_expired: bool,
    pub identity: zcrypto::Identity,
}

#[derive(Serialize, Clone, Debug)]
pub struct AppState {
    pub zcode_running: bool,
    pub live_exists: bool,
    pub live_logged_in: bool,
    pub live_hash: Option<String>,
    pub active_account_id: Option<String>,
    pub live_identity: Option<zcrypto::Identity>,
    pub accounts: Vec<AccountSummary>,
    pub zcode_path: String,
    pub zcode_path_ok: bool,
    pub store_dir: String,
    pub launch_after_switch: bool,
    pub close_to_tray: bool,
    pub hot_switch: bool,
    pub auto_claim: bool,
    pub activity_probe: bool,
    pub claim_at_effective: bool,
    pub auth_proxy_on: bool,
    pub auth_proxy_url: Option<String>,
    pub language: String,
}

#[derive(Serialize, Clone, Debug)]
pub struct SwitchResult {
    pub switched: bool,
    pub already_active: bool,
    pub name: String,
    pub preserved_as: Option<String>,
    pub killed: bool,
    pub launched: bool,
    pub hot: bool,
    #[serde(default)]
    pub config_stale: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub probe: Option<crate::probe::ProbeOutcome>,
}

#[derive(Serialize, Clone, Debug, Default)]
pub struct ImportReport {
    pub picked: bool,
    pub added: Vec<String>,
    pub skipped: Vec<String>,
    pub errors: Vec<String>,
}

pub fn now_ts() -> String {
    Local::now().format("%Y-%m-%d %H:%M").to_string()
}

const DEVICE_KEY_PREFIX: &str = "web-remote-control:";

pub fn canonical_hash(v: &Value) -> String {
    let filtered = match v.as_object() {
        Some(map) if map.keys().any(|k| k.starts_with(DEVICE_KEY_PREFIX)) => {
            let kept: serde_json::Map<String, Value> = map
                .iter()
                .filter(|(k, _)| !k.starts_with(DEVICE_KEY_PREFIX))
                .map(|(k, val)| (k.clone(), val.clone()))
                .collect();
            Value::Object(kept)
        }
        _ => v.clone(),
    };
    let bytes = serde_json::to_vec(&filtered).unwrap_or_default();
    let d = Sha256::digest(&bytes);
    format!("{d:x}")
}

pub fn is_logged_in(v: &Value) -> bool {
    let Some(map) = v.as_object() else { return false };
    if map.keys().any(|k| k.starts_with("oauth:") && k.ends_with(":access_token")) {
        return true;
    }
    map.get("zcodejwttoken")
        .and_then(|t| t.as_str())
        .map(|t| !t.trim().is_empty())
        .unwrap_or(false)
}

pub fn atomic_write(path: &Path, data: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| trf("err.mkdir", &[("e", &e.to_string())]))?;
    }
    let tmp = path.with_extension(format!("tmp-{}", Uuid::new_v4().simple()));
    fs::write(&tmp, data).map_err(|e| trf("err.write_file", &[("path", &path.display().to_string()), ("e", &e.to_string())]))?;
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(trf("err.rename_fail", &[("path", &path.display().to_string()), ("e", &e.to_string())]));
    }
    Ok(())
}

pub(crate) fn claim_history_file(paths: &Paths) -> PathBuf {
    paths.store_dir().join("claim-history.json")
}

/// 领取成功后追加一条历史（仅套餐元数据，不含凭证）。失败静默（best-effort）。
///
/// `starts_at` / `ends_at` / `effective_at` 单位均为毫秒。`effective_at` 是权益真实生效时刻
/// （`entitlements[].effective_at`，0 = 立即生效），**不是** `starts_at`；缺一不可地用 `Option`
/// 落成 `null`，老版本前端读到 `null` 会退化为「时间未记录」。
pub(crate) fn record_claim_history(
    paths: &Paths,
    account_id: &str,
    user_id: Option<&str>,
    plan_id: &str,
    plan_name: &str,
    starts_at: Option<i64>,
    ends_at: Option<i64>,
    effective_at: Option<i64>,
) {
    let file = claim_history_file(paths);
    let mut items: Vec<Value> = fs::read_to_string(&file)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();
    let now_ms = Local::now().timestamp_millis();
    items.push(serde_json::json!({
        "accountId": account_id,
        "userId": user_id,
        "planId": plan_id,
        "planName": plan_name,
        "claimedAt": now_ms,
        "startsAt": starts_at,
        "endsAt": ends_at,
        "effectiveAt": effective_at,
    }));
    // 只保留最近 200 条，防无限增长
    if items.len() > 200 {
        let drop = items.len() - 200;
        items.drain(0..drop);
    }
    let _ = atomic_write(&file, &serde_json::to_string(&items).unwrap_or_default());
}

/// 读取某账号的领取历史（文件损坏/缺失视为空）。
///
/// 匹配规则：`accountId` 命中，**或** `userId` 命中。
/// 后者用于「退出后重新登录」——重登会生成新的 accountId，只按 accountId 查会让已领取记录凭空消失。
pub(crate) fn claim_history_for(paths: &Paths, account_id: &str, user_id: Option<&str>) -> Vec<Value> {
    let items: Vec<Value> = fs::read_to_string(claim_history_file(paths))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();
    let uid = user_id.map(str::trim).filter(|s| !s.is_empty());
    items
        .into_iter()
        .filter(|it| {
            if it.get("accountId").and_then(|v| v.as_str()) == Some(account_id) {
                return true;
            }
            match (it.get("userId").and_then(|v| v.as_str()), uid) {
                (Some(a), Some(b)) => !a.is_empty() && a == b,
                _ => false,
            }
        })
        .collect()
}

pub fn read_live(paths: &Paths) -> Result<Option<Value>, String> {
    if !paths.live_file().exists() {
        return Ok(None);
    }    let raw = fs::read_to_string(paths.live_file())
        .map_err(|e| trf("err.read", &[("path", &paths.live_file().display().to_string()), ("e", &e.to_string())]))?;
    let v: Value = serde_json::from_str(&raw)
        .map_err(|e| trf("err.bad_json", &[("path", &paths.live_file().display().to_string()), ("e", &e.to_string())]))?;
    if !v.is_object() {
        return Err(tr("err.store.not_object"));
    }
    Ok(Some(v))
}

pub fn read_live_config(paths: &Paths) -> Option<Value> {
    let raw = fs::read_to_string(paths.live_config()).ok()?;
    serde_json::from_str(&raw).ok()
}

pub(crate) fn new_gen_provider_config(data_root: &Path) -> bool {
    data_root.join(".zcode").join("v2").join("provider_config.json").exists()
}

fn snapshot_config_from_live(paths: &Paths) -> Option<Value> {
    if new_gen_provider_config(&paths.data_root) { None } else { read_live_config(paths) }
}

pub fn write_live(paths: &Paths, v: &Value) -> Result<(), String> {
    if let Some(parent) = paths.live_file().parent() {
        fs::create_dir_all(parent).map_err(|e| trf("err.mkdir", &[("e", &e.to_string())]))?;
    }
    let body = serde_json::to_string_pretty(v).unwrap_or_default() + "\n";
    atomic_write(&paths.live_file(), &body)
}

pub fn write_live_config(paths: &Paths, v: &Value) -> Result<(), String> {
    let body = serde_json::to_string_pretty(v).unwrap_or_default() + "\n";
    atomic_write(&paths.live_config(), &body)
}

pub(crate) fn in_sandbox() -> bool {
    std::env::var("ZCODE_SWITCH_HOME").is_ok()
}

#[cfg(windows)]
const ZCODE_IMAGE: &str = "ZCode.exe";

/// Electron 的主进程和子进程使用同一个映像名。
#[cfg(windows)]
fn zcode_pids() -> std::io::Result<Vec<u32>> {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_NO_MORE_FILES, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(std::io::Error::last_os_error());
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut pids = Vec::new();
        let mut found = Process32FirstW(snapshot, &mut entry);
        while found != 0 {
            let end = entry.szExeFile.iter().position(|unit| *unit == 0).unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..end]);
            if name.eq_ignore_ascii_case(ZCODE_IMAGE) {
                pids.push(entry.th32ProcessID);
            }
            found = Process32NextW(snapshot, &mut entry);
        }
        let error = std::io::Error::last_os_error();
        CloseHandle(snapshot);
        if error.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) {
            Ok(pids)
        } else {
            Err(error)
        }
    }
}

#[cfg(windows)]
pub fn zcode_running() -> bool {
    if in_sandbox() {
        return false;
    }
    zcode_pids().is_ok_and(|pids| !pids.is_empty())
}

#[cfg(not(windows))]
pub fn zcode_running() -> bool {
    if in_sandbox() {
        return false;
    }
    ["zcode", "ZCode"].iter().any(|name| {
        no_window("pgrep")
            .args(["-x", name])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    })
}

/// 非 Windows 的优雅退出等待上限：SIGTERM 后给 ZCode 走正常退出链路（销毁托盘图标）的时间。
#[cfg(not(windows))]
const GRACEFUL_EXIT_TIMEOUT: Duration = Duration::from_secs(5);
/// 强杀后的硬等待上限：结束不了就只能回报失败。
const FORCED_EXIT_TIMEOUT: Duration = Duration::from_secs(8);
/// 进程存活轮询间隔。
const EXIT_POLL_INTERVAL: Duration = Duration::from_millis(200);

/// 轮询等待 ZCode 退出，返回是否已退出。
fn wait_zcode_exit(timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        #[cfg(windows)]
        let exited = zcode_pids().is_ok_and(|pids| pids.is_empty());
        #[cfg(not(windows))]
        let exited = !zcode_running();
        if exited {
            return true;
        }
        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        std::thread::sleep(EXIT_POLL_INTERVAL.min(deadline - now));
    }
}

/// Windows 托盘图标归属枚举的上下文。
#[cfg(windows)]
struct TrayCleanup<'a> {
    pids: &'a [u32],
    removed: usize,
}

#[cfg(windows)]
unsafe extern "system" fn tray_cleanup_proc(hwnd: isize, lparam: isize) -> i32 {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

    let ctx = &mut *(lparam as *mut TrayCleanup<'_>);
    let mut pid: u32 = 0;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if ctx.pids.contains(&pid) {
        // 不看窗口类名（实测 ZCode/Electron 的窗口类是单字符，且托盘宿主类名无稳定契约），
        // 直接按 uID 探测：GetRect 成功 = 该 (hwnd,uID) 注册过托盘图标。
        ctx.removed += remove_tray_icons_of(hwnd);
    }
    1
}

/// 摘掉某个窗口名下已注册的通知区图标（`Shell_NotifyIconGetRect` 用来确认 uID 是否存在）。
#[cfg(windows)]
unsafe fn remove_tray_icons_of(hwnd: isize) -> usize {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::Shell::{
        Shell_NotifyIconGetRect, Shell_NotifyIconW, NIM_DELETE, NOTIFYICONDATAW,
        NOTIFYICONIDENTIFIER,
    };

    let mut removed = 0usize;
    // Electron 的常见 uID 直接删除：图标在折叠区时不依赖屏幕坐标。
    // 其他 uID 仍按范围探测，避免改变其他进程的托盘项。
    const ELECTRON_TRAY_UID: u32 = 3;
    for uid in std::iter::once(ELECTRON_TRAY_UID).chain((0u32..64).filter(|uid| *uid != ELECTRON_TRAY_UID)) {
        let mut ident: NOTIFYICONIDENTIFIER = std::mem::zeroed();
        ident.cbSize = std::mem::size_of::<NOTIFYICONIDENTIFIER>() as u32;
        ident.hWnd = hwnd;
        ident.uID = uid;
        let mut rect: RECT = std::mem::zeroed();
        if uid != ELECTRON_TRAY_UID && Shell_NotifyIconGetRect(&ident, &mut rect) != 0 {
            continue; // 该 uID 没有图标
        }
        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = uid;
        if Shell_NotifyIconW(NIM_DELETE, &nid) != 0 {
            removed += 1;
        }
    }
    removed
}

/// 强杀前先摘掉目标 PID 的托盘图标。EnumWindows 不包含 message-only 窗口。
#[cfg(windows)]
fn remove_zcode_tray_icons(pids: &[u32]) -> usize {
    use windows_sys::Win32::UI::WindowsAndMessaging::{EnumWindows, FindWindowExW, HWND_MESSAGE};
    let mut ctx = TrayCleanup { pids, removed: 0 };
    let state = &mut ctx as *mut TrayCleanup<'_> as isize;
    unsafe {
        EnumWindows(Some(tray_cleanup_proc), state);
        let mut hwnd = 0;
        loop {
            hwnd = FindWindowExW(HWND_MESSAGE, hwnd, std::ptr::null(), std::ptr::null());
            if hwnd == 0 {
                break;
            }
            tray_cleanup_proc(hwnd, state);
        }
    }
    ctx.removed
}

#[cfg(windows)]
pub fn kill_zcode() -> Result<bool, String> {
    if in_sandbox() {
        return Ok(true);
    }
    let pids = zcode_pids().map_err(|err| err.to_string())?;
    if pids.is_empty() {
        return Ok(true);
    }
    // ZCode 将关闭窗口解释成最小化。先注销托盘图标，再结束同一批 PID，
    // 避免用映像名匹配并结束扫描后才出现、还未注销图标的实例。
    let removed = remove_zcode_tray_icons(&pids);
    crate::flowlog::log("zcode", "tray-cleanup", &format!("pids={} removed={removed}", pids.len()));
    let mut args = vec!["/F".to_string()];
    for pid in pids {
        args.extend(["/PID".to_string(), pid.to_string()]);
    }
    no_window("taskkill").args(args).output().map_err(|err| err.to_string())?;
    Ok(wait_zcode_exit(FORCED_EXIT_TIMEOUT))
}

#[cfg(not(windows))]
pub fn kill_zcode() -> Result<bool, String> {
    if in_sandbox() {
        return Ok(true);
    }
    if !zcode_running() {
        return Ok(true);
    }
    // ① 优雅关闭：SIGTERM 让 Electron 正常退出并摘除托盘图标，避免幽灵图标。
    for name in ["zcode", "ZCode"] {
        let _ = no_window("pkill").args(["-x", name]).output();
    }
    if wait_zcode_exit(GRACEFUL_EXIT_TIMEOUT) {
        return Ok(true);
    }
    // ② 兜底强杀。
    eprintln!(
        "[zsw] ZCode 优雅关闭超时 {}s，回退 SIGKILL（本次可能残留托盘幽灵图标）",
        GRACEFUL_EXIT_TIMEOUT.as_secs()
    );
    for name in ["zcode", "ZCode"] {
        let _ = no_window("pkill").args(["-9", "-x", name]).output();
    }
    Ok(wait_zcode_exit(FORCED_EXIT_TIMEOUT))
}

pub fn launch_zcode(path: &str) -> Result<(), String> {
    if in_sandbox() {
        return Ok(());
    }
    let p = PathBuf::from(path);
    if !p.exists() {
        return Err(trf("err.zcode.missing", &[("path", path)]));
    }
    detached(Command::new(&p))
        .spawn()
        .map_err(|e| trf("err.zcode.launch", &[("e", &e.to_string())]))?;
    Ok(())
}

pub fn open_url(url: &str) -> Result<(), String> {
    if !url.starts_with("https://") {
        return Err("仅支持 https 链接".into());
    }
    if in_sandbox() {
        return Ok(());
    }
    #[cfg(windows)]
    let cmd = {
        let mut c = no_window("cmd");
        c.args(["/c", "start", "", url]);
        c
    };
    #[cfg(target_os = "macos")]
    let cmd = {
        let mut c = no_window("open");
        c.arg(url);
        c
    };
    #[cfg(all(not(windows), not(target_os = "macos")))]
    let cmd = {
        let mut c = no_window("xdg-open");
        c.arg(url);
        c
    };
    let _ = detached(cmd).spawn();
    Ok(())
}

pub fn load_settings(paths: &Paths) -> Settings {
    match fs::read_to_string(paths.settings_file()) {
        Ok(s) => serde_json::from_str(&s).unwrap_or_else(|e| {
            eprintln!("settings.json 损坏，已回退默认值：{e}");
            Settings::default()
        }),
        Err(_) => Settings::default(),
    }
}

pub fn save_settings(paths: &Paths, s: &Settings) -> Result<(), String> {
    paths.ensure_dirs()?;
    let body = serde_json::to_string_pretty(s).unwrap_or_default() + "\n";
    atomic_write(&paths.settings_file(), &body)
}

pub fn client_path_candidates(os: &str) -> Vec<String> {
    match os {
        "macos" => vec![
            "/Applications/ZCode.app/Contents/MacOS/ZCode".to_string(),
            format!("{}/Applications/ZCode.app/Contents/MacOS/ZCode", std::env::var("HOME").unwrap_or_default()),
            "/usr/local/bin/zcode".to_string(),
        ],
        "windows" => vec![
            r"C:\Program Files\ZCode\ZCode.exe".to_string(),
            std::env::var("LOCALAPPDATA")
                .map(|l| format!(r"{}\Programs\ZCode\ZCode.exe", l))
                .unwrap_or_default(),
        ],
        _ => vec![
            "/usr/local/bin/zcode".to_string(),
            "/usr/bin/zcode".to_string(),
            "/opt/ZCode/zcode".to_string(),
            format!("{}/.local/bin/zcode", std::env::var("HOME").unwrap_or_default()),
        ],
    }
}

pub fn normalize_zcode_path(raw: &str) -> Option<String> {
    let mut t = raw.trim();
    if t.len() >= 2 {
        let b = t.as_bytes();
        let quoted = (b[0] == b'"' && b[t.len() - 1] == b'"') || (b[0] == b'\'' && b[t.len() - 1] == b'\'');
        if quoted {
            t = t[1..t.len() - 1].trim();
        }
    }
    (!t.is_empty()).then(|| t.to_string())
}

pub fn effective_zcode_path(paths: &Paths) -> (String, bool) {
    effective_zcode_path_in(paths, &client_path_candidates(std::env::consts::OS))
}

fn effective_zcode_path_in(paths: &Paths, candidates: &[String]) -> (String, bool) {
    let s = load_settings(paths);
    if let Some(p) = s.zcode_path.as_ref().filter(|p| PathBuf::from(p).exists()) {
        return (p.clone(), true);
    }
    for c in candidates {
        if !c.is_empty() && PathBuf::from(c).exists() {
            return (c.clone(), true);
        }
    }
    if let Some(p) = s.zcode_path {
        return (p, false);
    }
    (candidates.first().cloned().unwrap_or_default(), false)
}

pub fn list_accounts(paths: &Paths) -> Result<Vec<Account>, String> {
    let dir = paths.accounts_dir();
    if !dir.exists() {
        return Ok(vec![]);
    }
    let mut out = vec![];
    for entry in fs::read_dir(&dir).map_err(|e| trf("err.store.list_fail", &[("e", &e.to_string())]))? {
        let entry = entry.map_err(|e| trf("err.store.list_fail", &[("e", &e.to_string())]))?;
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        if let Ok(raw) = fs::read_to_string(&path) {
            if let Ok(mut a) = serde_json::from_str::<Account>(&raw) {
                migrate_account_hash_inplace(&mut a);
                out.push(a);
            }
        }
    }
    out.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.name.cmp(&b.name)));
    Ok(out)
}

pub fn save_account(paths: &Paths, acc: &Account) -> Result<(), String> {
    paths.ensure_dirs()?;
    let path = paths.accounts_dir().join(format!("{}.json", acc.id));
    let body = serde_json::to_string_pretty(acc).unwrap_or_default() + "\n";
    atomic_write(&path, &body)
}

pub fn load_account(paths: &Paths, id: &str) -> Result<Account, String> {
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err(tr("err.store.bad_id"));
    }
    let path = paths.accounts_dir().join(format!("{id}.json"));
    let raw = fs::read_to_string(&path).map_err(|_| trf("err.store.no_account_id", &[("id", id)]))?;
    let mut a: Account = serde_json::from_str(&raw).map_err(|e| trf("err.store.corrupt", &[("e", &e.to_string())]))?;
    migrate_account_hash_inplace(&mut a);
    Ok(a)
}

fn migrate_account_hash_inplace(acc: &mut Account) {
    let want = canonical_hash(&acc.credentials);
    if want != acc.hash {
        acc.hash = want;
    }
}

fn name_exists(accounts: &[Account], name: &str) -> bool {
    accounts.iter().any(|a| a.name.eq_ignore_ascii_case(name))
}

pub fn unique_name(accounts: &[Account], base: &str) -> String {
    if !name_exists(accounts, base) {
        return base.to_string();
    }
    for n in 2..1000 {
        let cand = format!("{base} {n}");
        if !name_exists(accounts, &cand) {
            return cand;
        }
    }
    format!("{base} {}", Uuid::new_v4().simple())
}

#[derive(Serialize)]
pub struct CaptureCheck {
    pub exists: bool,
    /// true 表示凭证与已存账号完全一致（无需更新），false 表示同一账号但快照已过期
    pub same: bool,
    pub id: Option<String>,
    pub name: Option<String>,
}

/// 检查当前登录是否已存在已保存的同账号（hash 或身份匹配），供前端在保存前询问是否更新凭证
pub fn capture_check(paths: &Paths) -> Result<CaptureCheck, String> {
    let none = CaptureCheck { exists: false, same: false, id: None, name: None };
    let Some(live) = read_live(paths)? else { return Ok(none) };
    if !is_logged_in(&live) {
        return Ok(none);
    }
    let hash = canonical_hash(&live);
    let accounts = list_accounts(paths)?;
    if let Some(i) = accounts.iter().position(|a| a.hash == hash) {
        return Ok(CaptureCheck {
            exists: true,
            same: true,
            id: Some(accounts[i].id.clone()),
            name: Some(accounts[i].name.clone()),
        });
    }
    let live_id = zcrypto::account_identity(&live, &paths.home);
    if identity_has_signal(&live_id) {
        if let Some(i) = accounts.iter().position(|a| {
            identity_matches(&live_id, &zcrypto::account_identity(&a.credentials, &paths.home))
        }) {
            return Ok(CaptureCheck {
                exists: true,
                same: false,
                id: Some(accounts[i].id.clone()),
                name: Some(accounts[i].name.clone()),
            });
        }
    }
    Ok(none)
}

pub fn capture_current(paths: &Paths, name: Option<String>, update_existing: bool) -> Result<Account, String> {
    let live = read_live(paths)?.ok_or(tr("err.live.no_creds_file"))?;
    if !is_logged_in(&live) {
        return Err(tr("err.live.no_credentials"));
    }
    let hash = canonical_hash(&live);
    let accounts = list_accounts(paths)?;
    if let Some(i) = find_same_login(&live, &hash, &accounts, &paths.home) {
        if update_existing {
            return update_account_from_live(paths, &accounts[i].id);
        }
        return Err(trf("err.live.dup_saved", &[("name", &accounts[i].name)]));
    }
    let config = snapshot_config_from_live(paths);
    let name = match name {
        Some(n) => unique_name(&accounts, &n),
        None => {
            let id = zcrypto::account_identity(&live, &paths.home);
            unique_name(&accounts, &id.label().unwrap_or_else(|| "Account 1".into()))
        }
    };
    let ts = now_ts();
    let mut acc = Account {
        id: Uuid::new_v4().to_string(),
        name,
        created_at: ts.clone(),
        updated_at: ts,
        hash,
        credentials: live,
        config,
        virtual_device_mid: None,
        virtual_arms_uid: None,
    };
    adopt_virtual_device_mid(paths, &mut acc)?;
    adopt_virtual_arms_uid(paths, &mut acc)?;
    Ok(acc)
}

pub(crate) fn find_same_login(live: &Value, live_hash: &str, accounts: &[Account], home: &Path) -> Option<usize> {
    if let Some(i) = accounts.iter().position(|a| a.hash == live_hash) {
        return Some(i);
    }
    let live_id = zcrypto::account_identity(live, home);
    if !identity_has_signal(&live_id) {
        return None;
    }
    accounts.iter().position(|a| {
        identity_matches(&live_id, &zcrypto::account_identity(&a.credentials, home))
    })
}

fn auto_preserve(paths: &Paths, accounts: &[Account], target_hash: &str) -> Result<Option<String>, String> {
    let live = match read_live(paths)? {
        Some(v) if is_logged_in(&v) => v,
        _ => return Ok(None),
    };
    let hash = canonical_hash(&live);
    if hash == target_hash {
        return Ok(None);
    }
    if find_same_login(&live, &hash, accounts, &paths.home).is_some() {
        return Ok(None);
    }
    let name = unique_name(accounts, &format!("Auto {}", Local::now().format("%m-%d %H%M")));
    let ts = now_ts();
    let mut acc = Account {
        id: Uuid::new_v4().to_string(),
        name: name.clone(),
        created_at: ts.clone(),
        updated_at: ts,
        hash,
        credentials: live,
        config: snapshot_config_from_live(paths),
        virtual_device_mid: None,
        virtual_arms_uid: None,
    };
    adopt_virtual_device_mid(paths, &mut acc)?;
    adopt_virtual_arms_uid(paths, &mut acc)?;
    Ok(Some(name))
}

fn cred_plain(creds: &Value, key: &str, home: &std::path::Path) -> Option<String> {
    let v = creds.get(key)?.as_str()?;
    if zcrypto::is_encrypted(v) {
        zcrypto::decrypt_with_secret(v, &zcrypto::default_secret(home)).ok()
    } else {
        Some(v.to_string())
    }
}

pub(crate) const JWT_CLOCK_SKEW_MS: i64 = 30_000;

pub(crate) fn account_jwt_expired(creds: &Value, home: &Path) -> bool {
    let Some(jwt) = cred_plain(creds, "zcodejwttoken", home) else { return false };
    let Some(exp) = zcrypto::jwt_exp_ms(&jwt) else { return false };
    let now_ms = Local::now().timestamp_millis();
    exp <= now_ms + JWT_CLOCK_SKEW_MS
}

fn sync_live_back_to_source(paths: &Paths, accounts: &[Account]) -> Result<(), String> {
    let Some(live) = read_live(paths)? else { return Ok(()) };
    if !is_logged_in(&live) { return Ok(()); }
    let live_hash = canonical_hash(&live);
    let live_id = zcrypto::account_identity(&live, &paths.home);
    let has_id = identity_has_signal(&live_id);
    let source = accounts.iter().find(|a| a.hash == live_hash).cloned().or_else(|| {
        if !has_id { return None; }
        accounts.iter().find(|a| {
            identity_matches(&live_id, &zcrypto::account_identity(&a.credentials, &paths.home))
        }).cloned()
    });
    let Some(mut src) = source else { return Ok(()); };
    let mut changed = false;
    if src.credentials != live {
        src.credentials = live.clone();
        src.hash = live_hash;
        changed = true;
    }
    if !new_gen_provider_config(&paths.data_root) && src.config.is_some() {
        let cfg = read_live_config(paths);
        if cfg.is_some() && cfg != src.config {
            src.config = cfg;
            changed = true;
        }
    }
    if changed {
        src.updated_at = now_ts();
        save_account(paths, &src)?;
    }
    Ok(())
}

fn reset_live_plan_cache(paths: &Paths) {
    let p = paths.live_plan_cache();
    if p.exists() {
        if let Err(e) = fs::remove_file(&p) {
            eprintln!("删除 coding-plan-cache.json 失败(忽略): {e}");
        }
    }
}

fn align_family_domain(paths: &Paths, target: &Account) {
    let Some(provider) = cred_plain(&target.credentials, "oauth:active_provider", &paths.home)
        .filter(|p| p == "bigmodel" || p == "zai") else { return; };
    let Ok(raw) = fs::read_to_string(paths.live_setting()) else { return; };
    let Ok(mut v) = serde_json::from_str::<Value>(&raw) else {
        eprintln!("setting.json 解析失败,跳过 family domain 对齐");
        return;
    };
    let Some(obj) = v.as_object_mut() else { return; };
    let now_ms = chrono::Local::now().timestamp_millis();
    obj.insert("providerFamilyDomain".into(), Value::String(provider));
    obj.insert("providerFamilyDomainUpdatedAt".into(), Value::from(now_ms));
    let body = serde_json::to_string_pretty(&v).unwrap_or_default() + "\n";
    if let Err(e) = atomic_write(&paths.live_setting(), &body) {
        eprintln!("setting.json family domain 写回失败(忽略): {e}");
    }
}

fn rematerialize_wiped_builtins(paths: &Paths, target: &Account) {
    if target.config.is_none() { return; }
    let Some(provider) = cred_plain(&target.credentials, "oauth:active_provider", &paths.home)
        .filter(|p| p == "bigmodel" || p == "zai") else { return; };
    let Some(jwt) = cred_plain(&target.credentials, "zcodejwttoken", &paths.home)
        .filter(|j| !j.trim().is_empty()) else { return; };
    let Some(live) = read_live_config(paths) else { return; };
    let mut out = match live.as_object() { Some(o) => o.clone(), None => return };
    let Some(live_prov) = out.get("provider").and_then(|v| v.as_object()) else { return };

    let wiped = |cur: &Value| {
        cur.get("options").and_then(|o| o.get("apiKey"))
            .map(|k| k.as_str().map(str::trim).unwrap_or("").is_empty())
            .unwrap_or(true)
            || (cur.get("enabled").and_then(|e| e.as_bool()) == Some(false)
                && matches!(
                    cur.get("systemDisabledReason").and_then(|s| s.as_str()),
                    Some("oauth_provider_inactive") | Some("coding_plan_auth_failed")
                ))
    };
    let family_prefix = format!("builtin:{provider}");

    let has_candidate = live_prov
        .iter()
        .any(|(id, cur)| id.starts_with(&family_prefix) && wiped(cur));
    if !has_candidate { return; }

    let at_key = format!("oauth:{provider}:access_token");
    let access_token = match (in_sandbox(), cred_plain(&target.credentials, &at_key, &paths.home)) {
        (true, _) => String::new(),
        (false, Some(at)) => at.trim().to_string(),
        (false, None) => String::new(),
    };
    let access_token = if provider == "zai" && !access_token.is_empty() {
        crate::oauth::resolve_zai_business_token(&access_token).unwrap_or(access_token)
    } else {
        access_token
    };
    let fresh = crate::oauth::assemble_config(&provider, &jwt, &access_token);
    let Some(fresh_map) = fresh.get("provider").and_then(|v| v.as_object()) else { return; };
    let mut live_prov = live_prov.clone();
    let mut changed = false;
    for (id, fresh_entry) in fresh_map {
        let Some(cur) = live_prov.get(id) else { continue; };
        if !wiped(cur) { continue; }
        let Some(new_key) = fresh_entry.pointer("/options/apiKey")
            .and_then(|k| k.as_str()).map(str::trim)
            .filter(|k| !k.is_empty()) else { continue; };
        let mut patched = cur.clone();
        if let Some(opts) = patched.get_mut("options").and_then(|o| o.as_object_mut()) {
            opts.insert("apiKey".into(), Value::String(new_key.to_string()));
            opts.remove("apiKeyRequired");
        }
        if let Some(obj) = patched.as_object_mut() {
            obj.insert("enabled".into(), Value::Bool(true));
            obj.remove("systemDisabledReason");
        }
        live_prov.insert(id.clone(), patched);
        changed = true;
    }
    if changed {
        out.insert("provider".into(), Value::Object(live_prov));
        let body = serde_json::to_string_pretty(&Value::Object(out)).unwrap_or_default() + "\n";
        if let Err(e) = atomic_write(&paths.live_config(), &body) {
            eprintln!("重物化 builtin apiKey 写回失败(忽略): {e}");
        }
    }
}

fn run_switch_probe(paths: &Paths, target: &Account, mid: Option<String>) -> Option<crate::probe::ProbeOutcome> {
    if in_sandbox() || !is_logged_in(&target.credentials) {
        return None;
    }
    let cfg = probe_config_base(paths, target);
    crate::probe::switch_probe(
        &target.credentials,
        cfg.as_ref(),
        &zcrypto::default_secret(&paths.home),
        mid,
        new_gen_provider_config(&paths.data_root),
    )
}

fn probe_config_base(paths: &Paths, target: &Account) -> Option<Value> {
    if target.config.is_none() { return None; }
    if new_gen_provider_config(&paths.data_root) { target.config.clone() }
    else { read_live_config(paths).or_else(|| target.config.clone()) }
}

pub fn switch_to(paths: &Paths, id: &str, force: bool, restart: bool, hot: bool) -> Result<SwitchResult, String> {
    let target = load_account(paths, id)?;
    let accounts = list_accounts(paths)?;
    let live = read_live(paths)?;
    let live_hash = live.as_ref().map(canonical_hash);

    let already = live_hash.as_deref() == Some(target.hash.as_str())
        || live.as_ref().is_some_and(|v| {
            is_logged_in(v) && {
                let (li, ti) = (
                    zcrypto::account_identity(v, &paths.home),
                    zcrypto::account_identity(&target.credentials, &paths.home),
                );
                identity_has_signal(&li) && identity_has_signal(&ti) && identity_matches(&li, &ti)
            }
        });
    if already {
        if live_hash.as_deref() != Some(target.hash.as_str()) {
            if let Err(e) = sync_live_back_to_source(paths, &accounts) {
                eprintln!("sync-back 失败(不阻断 already 返回): {e}");
            }
        }
        let mid = ensure_virtual_device_mid_locked(paths, &target.id)?;
        write_live_device_mid(paths, &mid)?;
        let uid = ensure_virtual_arms_uid_locked(paths, &target.id)?;
        if !zcode_running() {
            let _ = write_live_arms_uid(paths, &uid);
        }
        return Ok(SwitchResult {
            switched: false,
            already_active: true,
            name: target.name,
            preserved_as: None,
            killed: false,
            launched: false,
            hot: false,
            config_stale: false,
            probe: None,
        });
    }

    let running = zcode_running();
    if hot && running {
        if let Err(e) = sync_live_back_to_source(paths, &accounts) {
            eprintln!("sync-back 失败(不阻断切换): {e}");
        }
        let accounts = list_accounts(paths)?;
        let preserved_as = auto_preserve(paths, &accounts, &target.hash)?;
        let creds = inject_relay_pass_hash(&target.credentials, current_relay_pass(paths).as_ref());
        hot_swap_verified(paths, &target, &creds)?;
        backfill_relay_pass_hash(paths, &target.id, &creds);
        reset_live_plan_cache(paths);
        let mid = ensure_virtual_device_mid_locked(paths, &target.id)?;
        write_live_device_mid(paths, &mid)?;
        ensure_virtual_arms_uid_locked(paths, &target.id)?;
        let probe = run_switch_probe(paths, &target, Some(mid));
        return Ok(SwitchResult {
            switched: true,
            already_active: false,
            name: target.name,
            preserved_as,
            killed: false,
            launched: false,
            hot: true,
            config_stale: target.config.is_none() && paths.live_config().exists(),
            probe,
        });
    }

    let mut killed = false;
    if running {
        if !force {
            return Err(tr("err.switch.running"));
        }
        if !kill_zcode()? {
            return Err(tr("err.switch.kill_timeout"));
        }
        killed = true;
    }

    if let Err(e) = sync_live_back_to_source(paths, &accounts) {
        eprintln!("sync-back 失败(不阻断切换): {e}");
    }
    let accounts = list_accounts(paths)?;

    let preserved_as = auto_preserve(paths, &accounts, &target.hash)?;

    let creds = inject_relay_pass_hash(&target.credentials, current_relay_pass(paths).as_ref());
    write_live(paths, &creds)?;
    backfill_relay_pass_hash(paths, &target.id, &creds);
    let new_gen = new_gen_provider_config(&paths.data_root);
    if new_gen {
        eprintln!(
            "[zsw] 新代际配置（provider_config.json 在）：跳过 config.json 写入与重物化（注册表版本 {}）",
            crate::quota::zcode_app_version()
        );
    }
    if let Some(cfg) = &target.config {
        if !new_gen {
            write_live_config(paths, cfg)?;
        }
    }
    reset_live_plan_cache(paths);
    align_family_domain(paths, &target);
    if !new_gen {
        rematerialize_wiped_builtins(paths, &target);
    }
    let mid = ensure_virtual_device_mid_locked(paths, &target.id)?;
    write_live_device_mid(paths, &mid)?;
    let uid = ensure_virtual_arms_uid_locked(paths, &target.id)?;
    let _ = write_live_arms_uid(paths, &uid);

    let mut launched = false;
    if restart {
        let (p, ok) = effective_zcode_path(paths);
        if ok && launch_zcode(&p).is_ok() {
            launched = true;
        }
    }

    let probe = run_switch_probe(paths, &target, Some(mid));

    Ok(SwitchResult {
        switched: true,
        already_active: false,
        name: target.name,
        preserved_as,
        killed,
        launched,
        hot: false,
        config_stale: target.config.is_none() && paths.live_config().exists(),
        probe,
    })
}

const RELAY_PASS_KEY: &str = "web-remote-control:external-relay:pass_hash";

fn inject_relay_pass_hash(creds: &Value, relay: Option<&Value>) -> Value {
    let Some(relay) = relay else { return creds.clone() };
    let mut out = creds.clone();
    if let Some(map) = out.as_object_mut() {
        map.insert(RELAY_PASS_KEY.to_string(), relay.clone());
    }
    out
}

fn current_relay_pass(paths: &Paths) -> Option<Value> {
    read_live(paths)
        .ok()
        .flatten()
        .and_then(|v| v.get(RELAY_PASS_KEY).cloned())
}

fn backfill_relay_pass_hash(paths: &Paths, target_id: &str, creds: &Value) {
    let Ok(mut acc) = load_account(paths, target_id) else { return };
    if acc.credentials != *creds {
        acc.credentials = creds.clone();
        acc.updated_at = now_ts();
        if let Err(e) = save_account(paths, &acc) {
            eprintln!("relay 回填失败(不阻断切换): {e}");
        }
    }
}

fn hot_swap_verified(paths: &Paths, target: &Account, creds: &Value) -> Result<(), String> {
    let want = zcrypto::account_identity(&target.credentials, &paths.home);
    let use_hash = !identity_has_signal(&want);
    let verify = |v: &Value| {
        if use_hash {
            canonical_hash(v) == target.hash
        } else {
            identity_matches(&want, &zcrypto::account_identity(v, &paths.home))
        }
    };
    let mut last_err: Option<String> = None;
    let backoff = |attempt: u32| std::thread::sleep(std::time::Duration::from_millis(250 + u64::from(attempt) * 250));
    for attempt in 0..3u32 {
        if let Err(e) = write_live(paths, creds) {
            last_err = Some(trf("err.write", &[("e", &e)]));
            backoff(attempt);
            continue;
        }
        if let Some(cfg) = &target.config {
            if !new_gen_provider_config(&paths.data_root) {
                if let Err(e) = write_live_config(paths, cfg) {
                    last_err = Some(trf("err.write_config", &[("e", &e)]));
                    backoff(attempt);
                    continue;
                }
            }
        }
        if let Ok(Some(v)) = read_live(paths) {
            if verify(&v) {
                std::thread::sleep(std::time::Duration::from_millis(150));
                if let Ok(Some(v2)) = read_live(paths) {
                    if verify(&v2) {
                        return Ok(());
                    }
                }
            }
        }
        backoff(attempt);
    }
    Err(last_err.unwrap_or_else(|| tr("err.hot.verify")))
}

fn identity_has_signal(id: &zcrypto::Identity) -> bool {
    id.user_id.as_deref().is_some_and(|s| !s.is_empty())
        || id.email.as_deref().is_some_and(|s| !s.is_empty())
        || id.username.as_deref().is_some_and(|s| !s.is_empty())
}

fn identity_matches(a: &zcrypto::Identity, b: &zcrypto::Identity) -> bool {
    let norm = |s: &str| s.trim().to_lowercase();
    let opt = |s: &Option<String>| norm(s.as_deref().unwrap_or("")).to_string();
    let (au, ae, ap, an) = (opt(&a.user_id), opt(&a.email), norm(&a.provider), opt(&a.username));
    let (bu, be, bp, bn) = (opt(&b.user_id), opt(&b.email), norm(&b.provider), opt(&b.username));
    if !au.is_empty() && !bu.is_empty() {
        if au != bu {
            return false;
        }
        if !ae.is_empty() && !be.is_empty() && ae != be {
            return false;
        }
        return true;
    }
    if !ae.is_empty() && !be.is_empty() {
        return ae == be;
    }
    ap == bp && !an.is_empty() && an == bn
}

pub fn rename_account(paths: &Paths, id: &str, new_name: &str) -> Result<Account, String> {
    let name = new_name.trim();
    if name.is_empty() {
        return Err(tr("err.name.empty"));
    }
    if name.chars().count() > 40 {
        return Err(tr("err.name.too_long"));
    }
    let mut acc = load_account(paths, id)?;
    let accounts = list_accounts(paths)?;
    if let Some(other) = accounts
        .iter()
        .find(|a| a.id != id && a.name.eq_ignore_ascii_case(name))
    {
        return Err(trf("err.name.taken", &[("name", name), ("other", &other.name)]));
    }
    acc.name = name.to_string();
    acc.updated_at = now_ts();
    save_account(paths, &acc)?;
    Ok(acc)
}

pub fn delete_account(paths: &Paths, id: &str) -> Result<(), String> {
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err(tr("err.store.bad_id"));
    }
    let path = paths.accounts_dir().join(format!("{id}.json"));
    if !path.exists() {
        return Err(tr("err.store.no_account"));
    }
    fs::remove_file(&path).map_err(|e| trf("err.store.delete_fail", &[("e", &e.to_string())]))
}

pub fn update_account_from_live(paths: &Paths, id: &str) -> Result<Account, String> {
    let live = read_live(paths)?.ok_or(tr("err.live.no_file"))?;
    if !is_logged_in(&live) {
        return Err(tr("err.live.logged_out"));
    }
    let hash = canonical_hash(&live);
    let accounts = list_accounts(paths)?;
    if let Some(i) = find_same_login(&live, &hash, &accounts, &paths.home) {
        if accounts[i].id != id {
            return Err(trf("err.live.same", &[("name", &accounts[i].name)]));
        }
    }
    let mut acc = load_account(paths, id)?;
    acc.hash = hash;
    acc.credentials = live;
    if !new_gen_provider_config(&paths.data_root) {
        acc.config = read_live_config(paths);
    }
    acc.updated_at = now_ts();
    save_account(paths, &acc)?;
    Ok(acc)
}

fn live_quota_config(paths: &Paths) -> Option<Value> {
    if new_gen_provider_config(&paths.data_root) { None } else { read_live_config(paths) }
}

pub fn live_quota(paths: &Paths) -> Result<quota::QuotaOverview, String> {
    let creds = read_live(paths)?.ok_or(tr("err.live.no_file"))?;
    if !is_logged_in(&creds) {
        return Err(tr("err.live.quota"));
    }
    quota::quota_for_live(&paths.home, &creds, live_quota_config(paths).as_ref())
}

pub fn account_quota(paths: &Paths, id: &str) -> Result<quota::QuotaOverview, String> {
    let acc = load_account(paths, id)?;
    quota::quota_for_snapshot(&paths.home, &acc.credentials, acc.config.as_ref())
}

fn ensure_virtual_device_mid_locked(paths: &Paths, id: &str) -> Result<String, String> {
    {
        let acc = load_account(paths, id)?;
        if let Some(m) = acc.virtual_device_mid.clone() {
            if !m.trim().is_empty() {
                return Ok(m);
            }
        }
    }
    let mut acc = load_account(paths, id)?;
    if let Some(m) = acc.virtual_device_mid.clone() {
        if !m.trim().is_empty() {
            return Ok(m);
        }
    }
    let m = Uuid::new_v4().to_string();
    acc.virtual_device_mid = Some(m.clone());
    acc.updated_at = now_ts();
    save_account(paths, &acc)?;
    Ok(m)
}

pub fn ensure_virtual_device_mid(paths: &Paths, id: &str) -> Result<String, String> {
    if let Ok(acc) = load_account(paths, id) {
        if let Some(m) = acc.virtual_device_mid.clone() {
            if !m.trim().is_empty() {
                return Ok(m);
            }
        }
    }
    let _guard = crate::store_guard();
    ensure_virtual_device_mid_locked(paths, id)
}

pub fn write_live_device_mid(paths: &Paths, mid: &str) -> Result<(), String> {
    let mut v: Value = fs::read_to_string(paths.live_telemetry())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({}));
    if !v.is_object() {
        v = json!({});
    }
    if v.get("deviceMid").and_then(|m| m.as_str()) == Some(mid) {
        return Ok(());
    }
    v["deviceMid"] = json!(mid);
    atomic_write(&paths.live_telemetry(), &(serde_json::to_string(&v).unwrap_or_default() + "\n"))
}

fn adopt_virtual_device_mid(paths: &Paths, acc: &mut Account) -> Result<(), String> {
    if acc.virtual_device_mid.as_deref().map_or(false, |m| !m.trim().is_empty()) {
        return Ok(());
    }
    let live_mid: Option<String> = fs::read_to_string(paths.live_telemetry())
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .and_then(|v| v.get("deviceMid").and_then(|m| m.as_str()).map(String::from))
        .filter(|m| !m.trim().is_empty());
    let taken = |m: &str| {
        list_accounts(paths)
            .map(|accs| accs.iter().any(|a| a.virtual_device_mid.as_deref() == Some(m)))
            .unwrap_or(false)
    };
    let mid = match live_mid {
        Some(m) if !taken(&m) => m,
        _ => Uuid::new_v4().to_string(),
    };
    acc.virtual_device_mid = Some(mid);
    acc.updated_at = now_ts();
    save_account(paths, acc)
}

const ARMS_DEFAULT_STORE_FILE: &str = "ZGVmYXVsdA.json";

pub fn new_arms_uid() -> String {
    const ALPHABET: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let uuid = Uuid::new_v4();
    let suffix: String = uuid.as_bytes()
        .iter()
        .take(16)
        .map(|b| ALPHABET[(*b as usize) % 36] as char)
        .collect();
    format!("uid_{suffix}")
}

fn arms_store_dirs_from(
    win_appdata: Option<PathBuf>,
    mac_appsupport: Option<PathBuf>,
    unix_base: Option<PathBuf>,
) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut push_if_new = |dir: PathBuf| {
        let lowered = dir.to_string_lossy().to_lowercase();
        if !out.iter().any(|d| d.to_string_lossy().to_lowercase() == lowered) {
            out.push(dir);
        }
    };
    let mut candidates: Vec<PathBuf> = Vec::new();
    let groups: [(Option<PathBuf>, &[&str]); 3] = [
        (win_appdata, &["ZCode", "zcode", "ZCode Preview", "ZCode Dev"]),
        (mac_appsupport, &["ZCode", "zcode", "ZCode Preview", "ZCode Dev"]),
        (unix_base, &["zcode", "ZCode"]),
    ];
    for (base, names) in groups {
        let Some(base) = base else { continue };
        for name in names {
            candidates.push(base.join(name).join("rum-electron-store"));
        }
        if let Ok(rd) = fs::read_dir(&base) {
            let extras: Vec<PathBuf> = rd
                .flatten()
                .filter(|e| {
                    let n = e.file_name().to_string_lossy().to_lowercase();
                    n.starts_with("zcode") && e.path().join("rum-electron-store").is_dir()
                })
                .map(|e| e.path().join("rum-electron-store"))
                .collect();
            candidates.extend(extras);
        }
    }
    let existing: Vec<PathBuf> = candidates.iter().filter(|c| c.is_dir()).cloned().collect();
    if existing.is_empty() {
        candidates.truncate(1);
        candidates
    } else {
        for c in existing {
            push_if_new(c);
        }
        out
    }
}

fn arms_store_dirs_for(paths: &Paths) -> Vec<PathBuf> {
    if in_sandbox() {
        return vec![paths.home.join("arms-store-sandbox")];
    }
    #[cfg(windows)]
    let (appdata, mac_base, unix_base) =
        (std::env::var("APPDATA").ok().map(PathBuf::from), None, None);
    #[cfg(target_os = "macos")]
    let (appdata, mac_base, unix_base) = (
        None,
        std::env::var("HOME")
            .ok()
            .map(|h| PathBuf::from(h).join("Library").join("Application Support")),
        None,
    );
    #[cfg(all(unix, not(target_os = "macos")))]
    let (appdata, mac_base, unix_base) = (
        None,
        None,
        std::env::var("XDG_CONFIG_HOME")
            .ok()
            .map(PathBuf::from)
            .or_else(|| std::env::var("HOME").ok().map(|h| PathBuf::from(h).join(".config"))),
    );
    arms_store_dirs_from(appdata, mac_base, unix_base)
}

fn ensure_virtual_arms_uid_locked(paths: &Paths, id: &str) -> Result<String, String> {
    {
        let acc = load_account(paths, id)?;
        if let Some(u) = acc.virtual_arms_uid.clone() {
            if !u.trim().is_empty() {
                return Ok(u);
            }
        }
    }
    let mut acc = load_account(paths, id)?;
    if let Some(u) = acc.virtual_arms_uid.clone() {
        if !u.trim().is_empty() {
            return Ok(u);
        }
    }
    let u = new_arms_uid();
    acc.virtual_arms_uid = Some(u.clone());
    acc.updated_at = now_ts();
    save_account(paths, &acc)?;
    Ok(u)
}

fn read_live_arms_uid_from(dirs: &[PathBuf]) -> Option<String> {
    let read_uid = |f: &Path| -> Option<String> {
        fs::read_to_string(f)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .and_then(|v| v.get("_arms_uid").and_then(|u| u.as_str()).map(String::from))
            .filter(|u| !u.trim().is_empty())
    };
    let mut files: Vec<PathBuf> = Vec::new();
    for d in dirs {
        if let Ok(rd) = fs::read_dir(d) {
            let mut jsons: Vec<PathBuf> = rd
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().map(|x| x == "json").unwrap_or(false))
                .collect();
            jsons.sort_by_key(|p| !p.file_name().map(|n| n == ARMS_DEFAULT_STORE_FILE).unwrap_or(false));
            files.extend(jsons);
        }
    }
    files.iter().find_map(|f| read_uid(f))
}

pub fn write_live_arms_uid_to(dirs: &[PathBuf], uid: &str) -> Result<(), String> {
    for d in dirs {
        let mut jsons: Vec<PathBuf> = fs::read_dir(d)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().map(|x| x == "json").unwrap_or(false))
                    .collect()
            })
            .unwrap_or_default();
        if jsons.is_empty() {
            fs::create_dir_all(d).map_err(|e| format!("mkdir {}: {e}", d.display()))?;
            jsons.push(d.join(ARMS_DEFAULT_STORE_FILE));
        }
        let mut first_err: Option<String> = None;
        for f in jsons {
            let mut v: Value = fs::read_to_string(&f)
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_else(|| json!({}));
            if !v.is_object() {
                v = json!({});
            }
            if v.get("_arms_uid").and_then(|u| u.as_str()) == Some(uid)
                && v.get("_arms_session").is_none()
            {
                continue;
            }
            let obj = v.as_object_mut().unwrap();
            obj.insert("_arms_uid".into(), json!(uid));
            obj.remove("_arms_session");
            if let Err(e) = atomic_write(&f, &(serde_json::to_string(&v).unwrap_or_default() + "\n")) {
                first_err.get_or_insert(e);
            }
        }
        if let Some(e) = first_err {
            return Err(e);
        }
    }
    Ok(())
}

fn write_live_arms_uid(paths: &Paths, uid: &str) -> Result<(), String> {
    write_live_arms_uid_to(&arms_store_dirs_for(paths), uid)
}

fn adopt_virtual_arms_uid(paths: &Paths, acc: &mut Account) -> Result<(), String> {
    if acc.virtual_arms_uid.as_deref().is_some_and(|u| !u.trim().is_empty()) {
        return Ok(());
    }
    let live_uid = read_live_arms_uid_from(&arms_store_dirs_for(paths));
    let taken = |u: &str| {
        list_accounts(paths)
            .map(|accs| accs.iter().any(|a| a.virtual_arms_uid.as_deref() == Some(u)))
            .unwrap_or(false)
    };
    let uid = match live_uid {
        Some(u) if !taken(&u) => u,
        _ => new_arms_uid(),
    };
    acc.virtual_arms_uid = Some(uid);
    acc.updated_at = now_ts();
    save_account(paths, acc)
}

pub fn export_bundle_value(accounts: &[Account]) -> Value {
    json!({
        "format": "zcode-accounts-bundle",
        "version": 2,
        "exportedAt": now_ts(),
        "accounts": accounts.iter().map(|a| json!({
            "name": a.name,
            "createdAt": a.created_at,
            "credentials": a.credentials,
            "config": a.config,
        })).collect::<Vec<_>>(),
    })
}

type ImportCandidate = (Option<String>, Value, Option<Value>);

fn import_candidates(v: &Value) -> Result<Vec<ImportCandidate>, String> {
    if v.get("format").and_then(|f| f.as_str()) == Some("zcode-accounts-bundle") {
        let arr = v
            .get("accounts")
            .and_then(|a| a.as_array())
            .ok_or(tr("err.bundle.no_accounts"))?;
        let mut out = vec![];
        for item in arr {
            let creds = item.get("credentials").cloned().ok_or(tr("err.bundle.no_creds"))?;
            out.push((
                item.get("name").and_then(|n| n.as_str()).map(String::from),
                creds,
                item.get("config").cloned(),
            ));
        }
        return Ok(out);
    }
    Err(tr("err.bundle.unrecognized"))
}

pub fn import_values(paths: &Paths, files: &[(String, Value)]) -> Result<ImportReport, String> {
    let mut report = ImportReport { picked: true, ..Default::default() };
    let accounts = list_accounts(paths)?;

    let mut new_accounts: Vec<Account> = vec![];

    for (fname, v) in files {
        let cands = match import_candidates(v) {
            Ok(c) => c,
            Err(e) => {
                report.errors.push(trf("err.import.wrap", &[("fname", fname.as_str()), ("e", e.as_str())]));
                continue;
            }
        };
        for (name_opt, creds, config_opt) in cands {
            if !is_logged_in(&creds) {
                report.skipped.push(trf("err.import.no_creds", &[("fname", fname.as_str())]));
                continue;
            }
            let hash = canonical_hash(&creds);
            if accounts.iter().any(|a| a.hash == hash) || new_accounts.iter().any(|a| a.hash == hash) {
                report.skipped.push(trf("err.import.dup", &[("fname", fname.as_str())]));
                continue;
            }
            let base_name = name_opt.unwrap_or_else(|| {
                let id = zcrypto::account_identity(&creds, &paths.home);
                id.label().unwrap_or_else(|| format!("Import {}", Local::now().format("%m-%d %H%M")))
            });
            let name = unique_name(&accounts, &base_name);
            let ts = now_ts();
            let acc = Account {
                id: Uuid::new_v4().to_string(),
                name: name.clone(),
                created_at: ts.clone(),
                updated_at: ts,
                hash,
                credentials: creds,
                config: config_opt,
                virtual_device_mid: None,
                virtual_arms_uid: None,
            };
            new_accounts.push(acc);
            report.added.push(name);
        }
    }

    for acc in &new_accounts {
        save_account(paths, acc)?;
    }
    Ok(report)
}

pub fn get_state(paths: &Paths) -> Result<AppState, String> {
    let accounts = list_accounts(paths)?;
    let live = read_live(paths)?;
    let live_hash = live.as_ref().map(canonical_hash);
    let live_logged_in = live.as_ref().map(is_logged_in).unwrap_or(false);
    let active_account_id = live_hash
        .as_ref()
        .and_then(|h| accounts.iter().find(|a| &a.hash == h).map(|a| a.id.clone()));
    let live_identity = live
        .as_ref()
        .filter(|_| live_logged_in)
        .map(|v| zcrypto::account_identity(v, &paths.home));
    let (zcode_path, zcode_path_ok) = effective_zcode_path(paths);
    let settings = load_settings(paths);
    let summaries = accounts
        .iter()
        .map(|a| AccountSummary {
            id: a.id.clone(),
            name: a.name.clone(),
            created_at: a.created_at.clone(),
            updated_at: a.updated_at.clone(),
            is_active: live_hash.as_deref() == Some(a.hash.as_str()),
            has_config: a.config.is_some(),
            has_user_info: crate::claim::telemetry_user_id(&paths.home, &a.credentials).is_some(),
            jwt_expired: account_jwt_expired(&a.credentials, &paths.home),
            identity: zcrypto::account_identity(&a.credentials, &paths.home),
        })
        .collect();
    Ok(AppState {
        zcode_running: zcode_running(),
        live_exists: paths.live_file().exists(),
        live_logged_in,
        live_hash,
        active_account_id,
        live_identity,
        accounts: summaries,
        zcode_path,
        zcode_path_ok,
        store_dir: paths.store_dir().to_string_lossy().to_string(),
        launch_after_switch: settings.launch_after_switch(),
        close_to_tray: settings.close_to_tray(),
        hot_switch: settings.hot_switch(),
        auto_claim: settings.auto_claim(),
        activity_probe: settings.activity_probe(),
        claim_at_effective: settings.claim_at_effective(),
        auth_proxy_on: settings.auth_proxy_on.unwrap_or(false),
        auth_proxy_url: settings.auth_proxy_url.clone(),
        language: crate::i18n::current().as_str().to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_paths() -> Paths {
        let home = std::env::temp_dir().join(format!("zsw-store-test-{}", Uuid::new_v4().simple()));
        fs::create_dir_all(home.join(".zcode-switch")).unwrap();
        Paths { home: home.clone(), data_root: home }
    }

    /// 老版本历史（无时间字段）必须可读；新记录要带 startsAt/endsAt/effectiveAt。
    #[test]
    fn claim_history_records_times_and_keeps_legacy_entries() {
        let paths = temp_paths();
        let legacy = json!([{
            "accountId": "a1", "planId": "p-old", "planName": "OLD", "claimedAt": 1
        }]);
        fs::write(claim_history_file(&paths), serde_json::to_string(&legacy).unwrap()).unwrap();

        record_claim_history(
            &paths,
            "a1",
            Some("user-1"),
            "zcode-v3-start-plan-1103",
            "ZCODE GLOBAL BUILD",
            Some(1_793_012_400_000),
            Some(1_793_062_800_000),
            Some(1_793_026_800_000),
        );

        let items = claim_history_for(&paths, "a1", Some("user-1"));
        assert_eq!(items.len(), 2, "老记录必须保留，不能被覆盖清空");
        assert_eq!(items[0]["planId"], "p-old");
        let it = &items[1];
        assert_eq!(it["planId"], "zcode-v3-start-plan-1103");
        assert_eq!(it["userId"], "user-1");
        assert_eq!(it["startsAt"], 1_793_012_400_000i64);
        assert_eq!(it["endsAt"], 1_793_062_800_000i64);
        assert_eq!(it["effectiveAt"], 1_793_026_800_000i64);
        assert!(it["claimedAt"].as_i64().unwrap() > 0);
        let _ = fs::remove_dir_all(&paths.home);
    }

    /// 退出重登会生成新的 accountId：同一 userId 必须仍能查到历史。
    #[test]
    fn claim_history_survives_relogin_by_user_id() {
        let paths = temp_paths();
        record_claim_history(
            &paths,
            "old-account-id",
            Some("user-42"),
            "zcode-v3-start-plan-1103",
            "ZCODE GLOBAL BUILD",
            None,
            None,
            Some(1_793_026_800_000),
        );

        // 重登后新 accountId，但 userId 相同
        let by_user = claim_history_for(&paths, "new-account-id", Some("user-42"));
        assert_eq!(by_user.len(), 1, "同一 userId 必须命中重登前的记录");

        // 老记录（无 userId）只按 accountId 命中
        record_claim_history(&paths, "legacy-id", None, "p-old", "OLD", None, None, None);
        assert_eq!(claim_history_for(&paths, "legacy-id", None).len(), 1);
        assert_eq!(
            claim_history_for(&paths, "another-id", Some("user-42")).len(),
            1,
            "无 userId 的老记录不得被其他账号命中"
        );
        let _ = fs::remove_dir_all(&paths.home);
    }
}

#[cfg(all(test, windows))]
mod windows_tray_tests {
    use super::*;

    #[test]
    #[ignore = "requires an interactive Windows Explorer session"]
    fn removes_hidden_icon_from_message_only_window() {
        use windows_sys::Win32::UI::Shell::{
            Shell_NotifyIconW, NIF_ICON, NIF_STATE, NIM_ADD, NIM_DELETE, NIS_HIDDEN,
            NOTIFYICONDATAW,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, LoadIconW, HWND_MESSAGE, IDI_APPLICATION,
        };

        let class: Vec<_> = "STATIC\0".encode_utf16().collect();
        unsafe {
            let hwnd = CreateWindowExW(
                0, class.as_ptr(), std::ptr::null(), 0, 0, 0, 0, 0, HWND_MESSAGE, 0, 0,
                std::ptr::null(),
            );
            assert_ne!(hwnd, 0);
            let mut icon: NOTIFYICONDATAW = std::mem::zeroed();
            icon.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            icon.hWnd = hwnd;
            icon.uID = 3;
            icon.uFlags = NIF_ICON | NIF_STATE;
            icon.dwState = NIS_HIDDEN;
            icon.dwStateMask = NIS_HIDDEN;
            icon.hIcon = LoadIconW(0, IDI_APPLICATION);
            let added = Shell_NotifyIconW(NIM_ADD, &icon);
            let removed = remove_zcode_tray_icons(&[std::process::id()]);
            let leftover = Shell_NotifyIconW(NIM_DELETE, &icon);
            DestroyWindow(hwnd);

            assert_ne!(added, 0, "Explorer must register the synthetic fixture");
            assert_eq!(removed, 1);
            assert_eq!(leftover, 0);
        }
    }
}
