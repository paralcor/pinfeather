//! 启动参数与隔离数据目录。缺少 `--data-dir` 时明确报错，无生产目录回落。

use std::path::{Path, PathBuf};
use std::io::{Read, Write};
use crate::contracts::{ContractError, ContractResult, ErrorCode, HotkeyBinding};

const MAX_SETTINGS_BYTES: u64 = 256 * 1024;

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsDocument { schema_version: u32, excluded_apps: Vec<String> }

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsDocumentV2 {
    schema_version: u32,
    excluded_apps: Vec<String>,
    quick_panel_hotkey: HotkeyBinding,
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum VersionedSettings {
    V1(SettingsDocument),
    V2(SettingsDocumentV2),
}

#[derive(Default)]
pub(crate) struct SavedSettings {
    pub excluded_apps: Vec<String>,
    pub hotkey: Option<HotkeyBinding>,
}

pub(crate) fn normalize_exclusions(paths: Vec<String>) -> ContractResult<Vec<String>> {
    let paths = crate::contracts::parse_set_excluded_apps_request(&serde_json::json!({"paths":paths}))?;
    let mut unique: Vec<String> = Vec::new();
    for path in paths {
        let mut duplicate=false;
        for old in &unique { if crate::contracts::compare_windows_paths(old, &path)? { duplicate=true;break; } }
        if !duplicate { unique.push(path); }
    }
    Ok(unique)
}

pub(crate) fn same_exclusions(left: &[String], right: &[String]) -> ContractResult<bool> {
    if left.len()!=right.len(){return Ok(false);}
    for path in left {
        let mut found=false;
        for other in right { if crate::contracts::compare_windows_paths(path,other)?{found=true;break;} }
        if !found{return Ok(false);}
    }
    Ok(true)
}

fn settings_error() -> ContractError { ContractError::new(ErrorCode::StorageUnavailable, "设置文件不可用；已保留文件。请退出后修正 settings.json，再重新启动。") }
pub(crate) fn read_settings(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new(); file.take(MAX_SETTINGS_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_SETTINGS_BYTES { return Err(std::io::Error::other("settings file too large")); }
    Ok(Some(bytes))
}

/// Owns the persisted format and exact bytes expected before a replacement.
pub(crate) struct SettingsFile { path: PathBuf, expected: Option<Vec<u8>> }
pub(crate) struct SettingsWrite { path: PathBuf, bytes: Vec<u8> }
impl Drop for SettingsWrite {
    fn drop(&mut self) { let _ = std::fs::remove_file(&self.path); }
}
pub(crate) struct SettingsSaveError { pub error: ContractError, pub uncertain: bool }

pub(crate) fn stage_settings(path: &Path, prefix: &str, bytes: Vec<u8>) -> std::io::Result<SettingsWrite> {
    let path = path.with_file_name(format!(".{prefix}-{}.tmp", uuid::Uuid::new_v4()));
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&path)?;
    let staged = SettingsWrite { path, bytes };
    let written = file.write_all(&staged.bytes).and_then(|_| file.sync_all());
    drop(file);
    written?;
    Ok(staged)
}

pub(crate) enum ReplaceError { Retained, Changed, Indeterminate }

/// Compare the observed bytes before replacement and verify what is on disk afterward.
pub(crate) fn replace_settings(path: &Path, expected: &mut Option<Vec<u8>>, staged: &SettingsWrite) -> Result<(), ReplaceError> {
    let current = read_settings(path).map_err(|_| ReplaceError::Changed)?;
    if current != *expected { return Err(ReplaceError::Changed); }
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{ReplaceFileW, MoveFileExW, MOVEFILE_WRITE_THROUGH};
    let destination: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let source: Vec<u16> = staged.path.as_os_str().encode_wide().chain([0]).collect();
    let replaced = unsafe {
        if expected.is_some() { ReplaceFileW(destination.as_ptr(), source.as_ptr(), std::ptr::null(), 0, std::ptr::null(), std::ptr::null()) }
        else { MoveFileExW(source.as_ptr(), destination.as_ptr(), MOVEFILE_WRITE_THROUGH) }
    } != 0;
    let after = read_settings(path);
    if replaced && matches!(&after, Ok(Some(bytes)) if *bytes == staged.bytes) {
        *expected = Some(staged.bytes.clone());
        return Ok(());
    }
    if matches!(&after, Ok(bytes) if bytes == expected) { Err(ReplaceError::Retained) } else { Err(ReplaceError::Indeterminate) }
}

impl SettingsFile {
    pub fn load(path: PathBuf) -> (Self, ContractResult<SavedSettings>) {
        let loaded = read_settings(&path);
        let result = match &loaded {
            Ok(None) => Ok(SavedSettings::default()),
            Ok(Some(bytes)) => {
                let document = serde_json::from_slice::<VersionedSettings>(bytes);
                match document {
                    Ok(VersionedSettings::V1(doc)) if doc.schema_version == 1 =>
                        Ok(SavedSettings { excluded_apps: doc.excluded_apps, hotkey: None }),
                    Ok(VersionedSettings::V2(doc)) if doc.schema_version == 2 =>
                        Ok(SavedSettings { excluded_apps: doc.excluded_apps, hotkey: Some(doc.quick_panel_hotkey) }),
                    _ => Err(settings_error()),
                }.and_then(|mut settings| {
                    settings.excluded_apps = normalize_exclusions(settings.excluded_apps).map_err(|_| settings_error())?;
                    Ok(settings)
                })
            }
            Err(_) => Err(settings_error()),
        };
        (Self { path, expected: loaded.ok().flatten() }, result)
    }
    pub fn prepare(&self, paths: Vec<String>, hotkey: Option<HotkeyBinding>) -> ContractResult<SettingsWrite> {
        let bytes = match hotkey {
            Some(quick_panel_hotkey) => serde_json::to_vec_pretty(&SettingsDocumentV2 {
                schema_version: 2, excluded_apps: paths, quick_panel_hotkey,
            }),
            None => serde_json::to_vec_pretty(&SettingsDocument { schema_version: 1, excluded_apps: paths }),
        }.map_err(|_| settings_error())?;
        stage_settings(&self.path, "settings", bytes).map_err(|_| settings_error())
    }
    pub fn confirm_current(&self) -> Result<(), SettingsSaveError> {
        if matches!(read_settings(&self.path), Ok(bytes) if bytes == self.expected) {
            Ok(())
        } else {
            Err(SettingsSaveError { error: settings_error(), uncertain: true })
        }
    }
    /// Caller holds the capture commit gate; never delete the existing destination.
    pub fn replace(&mut self, staged: &SettingsWrite) -> Result<(), SettingsSaveError> {
        replace_settings(&self.path, &mut self.expected, staged).map_err(|failure| match failure {
            ReplaceError::Retained => SettingsSaveError { error: ContractError::new(ErrorCode::StorageUnavailable, "设置保存失败，原有设置仍有效。可重试应用。"), uncertain: false },
            ReplaceError::Changed => SettingsSaveError { error: settings_error(), uncertain: true },
            ReplaceError::Indeterminate => SettingsSaveError { error: ContractError::new(ErrorCode::StorageUnavailable, "无法确认设置最终状态；收录已阻止。请退出后核对 settings.json，再重新启动。"), uncertain: true },
        })
    }
}

pub const WORKER_MODE_FLAG: &str = "--capture-worker-v1";
const EDITOR_OBSERVATION_FLAG: &str = "--observe-jupyterlab-editor-v1";
const NATIVE_EDITOR_FLAG: &str = "--enable-native-editor-v1";

pub enum LaunchMode {
    Host(HostArgs),
    Worker,
    AutoPasteObserver,
    DesktopPasteObserver,
    AutoPasteEventDiagnostic,
    EditorNativeHost([String; 2]),
    SessionCheck(SessionCheckArgs),
    FocusEvidence(SessionCheckArgs),
    FocusEvidenceChild,
    WebViewStartupGuard([usize; 5]),
}

#[derive(Clone, Debug)]
pub struct SessionCheckArgs { pub profile_dir: PathBuf, pub grant_file: PathBuf }

pub struct HostArgs {
    pub(crate) isolated_preview: bool,
    pub data_dir: PathBuf,
    pub start_paused: bool,
    pub enable_auto_paste_p1: bool,
    pub measurement: Option<crate::measurement::MeasureArgs>,
    pub(crate) editor_observation: Option<crate::auto_paste::editor::broker::EditorPairing>,
    pub(crate) native_editor: Option<String>,
}

pub fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<LaunchMode, String> {
    let args: Vec<String> = args.into_iter().collect();
    if args.iter().any(|arg| arg == crate::webview_startup::GUARD_FLAG) {
        return crate::webview_startup::parse(&args).map(LaunchMode::WebViewStartupGuard);
    }
    if args.iter().any(|arg| arg.starts_with("chrome-extension://") || arg.starts_with("--parent-window=")) {
        if crate::auto_paste::editor::broker::browser_launch(&args).is_none() {
            return Err("invalid browser native messaging launch".into());
        }
        let args = args.try_into().map_err(|_| "invalid browser native messaging launch")?;
        return Ok(LaunchMode::EditorNativeHost(args));
    }
    if args.iter().any(|a|a==crate::focus_evidence::CHILD_FLAG) {
        return if args==[crate::focus_evidence::CHILD_FLAG]{Ok(LaunchMode::FocusEvidenceChild)}else{Err("invalid evidence child arguments".into())};
    }
    if args.iter().any(|a|a==crate::focus_evidence::PARENT_FLAG) {
        let mut mapped=args.clone();
        if mapped.len()!=5||mapped[0]!=crate::focus_evidence::PARENT_FLAG{return Err("invalid focus evidence arguments".into());}
        mapped[0]="--auto-paste-session-check-v1".into();
        let grant=mapped.iter().position(|a|a=="--grant-file").ok_or("focus grant required")?;
        if mapped.get(grant+1).and_then(|a|Path::new(a).file_name()).and_then(|s|s.to_str())!=Some("FOCUS-EVIDENCE-GRANT.json"){return Err("focus grant required".into());}
        let original=normalize_data_dir(&mapped[grant+1])?;
        mapped[grant+1]=original.with_file_name("SESSION-CHECK-GRANT.json").to_string_lossy().into_owned();
        let LaunchMode::SessionCheck(mut check)=parse_args(mapped)? else{return Err("focus mode required".into());};check.grant_file=original;return Ok(LaunchMode::FocusEvidence(check));
    }
    if args.iter().any(|arg|arg=="--auto-paste-session-check-v1") {
        if args.len()!=5||args[0]!="--auto-paste-session-check-v1" {return Err("invalid session check arguments".into());}
        let mut profile=None;let mut grant=None;
        for pair in args[1..].chunks_exact(2) {match pair[0].as_str(){
            "--profile-dir" if profile.is_none()=>profile=Some(normalize_data_dir(&pair[1])?),
            "--grant-file" if grant.is_none()=>grant=Some(normalize_data_dir(&pair[1])?),
            _=>return Err("invalid session check arguments".into()),
        }}
        let (Some(profile_dir),Some(grant_file))=(profile,grant)else{return Err("session check paths required".into());};
        if grant_file.file_name().and_then(|s|s.to_str())!=Some("SESSION-CHECK-GRANT.json")||profile_dir.parent()!=grant_file.parent(){return Err("session check profile must be a sibling of its grant".into());}
        return Ok(LaunchMode::SessionCheck(SessionCheckArgs{profile_dir,grant_file}));
    }
    if args.iter().any(|arg|arg=="--auto-paste-event-diagnostic-v2"||arg=="--auto-paste-event-diagnostic-v1") {
        return if args==["--auto-paste-event-diagnostic-v2"] {Ok(LaunchMode::AutoPasteEventDiagnostic)} else {Err("event diagnostic mode accepts no other arguments".into())};
    }
    if args.iter().any(|arg|arg=="--desktop-paste-observer-v1") {
        return if args==["--desktop-paste-observer-v1"] {Ok(LaunchMode::DesktopPasteObserver)} else {Err("desktop observer accepts no other arguments".into())};
    }
    if args.iter().any(|arg|arg=="--auto-paste-observer-v1") {
        return if args==["--auto-paste-observer-v1"] {Ok(LaunchMode::AutoPasteObserver)} else {Err("observer mode accepts no other arguments".into())};
    }
    if args.iter().any(|arg| arg == WORKER_MODE_FLAG) {
        if args.iter().any(|arg| arg.starts_with("--measure-")) { return Err("measurement parameters are not allowed in worker mode".into()); }
        if args.iter().any(|arg| arg == EDITOR_OBSERVATION_FLAG) { return Err("editor observation requires desktop mode".into()); }
        if args.iter().any(|arg| arg == NATIVE_EDITOR_FLAG) { return Err("native editor requires desktop mode".into()); }
        return Ok(LaunchMode::Worker);
    }

    if let [flag, value] = args.as_slice() {
        if flag == "--preview-data-dir" {
            return Ok(LaunchMode::Host(HostArgs {
                data_dir: normalize_data_dir(value)?,
                isolated_preview: true, start_paused: true,
                enable_auto_paste_p1: false, editor_observation: None,
                native_editor: None, measurement: None,
            }));
        }
    }
    let mut data_dir: Option<PathBuf> = None;
    let mut start_paused = false;
    let mut enable_auto_paste_p1 = false;
    let mut editor_observation = None;
    let mut native_editor = None;
    let mut measurement = std::collections::HashMap::<String,String>::new();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            name @ ("--measure-run-id"|"--measure-output"|"--measure-cold-start-qpc"|"--measure-qpc-frequency") => {
                let value=args.get(index+1).ok_or("incomplete measurement parameters")?;
                if measurement.insert(name.into(),value.clone()).is_some(){return Err("duplicate measurement parameter".into());}
                index+=2;
            }
            "--data-dir" => {
                let value = args
                    .get(index + 1)
                    .ok_or_else(|| String::from("--data-dir 缺少路径参数"))?;
                if value.is_empty() {
                    return Err(String::from("--data-dir 路径参数为空"));
                }
                data_dir = Some(normalize_data_dir(value)?);
                index += 2;
            }
            "--enable-auto-paste-p1" => {
                if enable_auto_paste_p1 {return Err("duplicate auto paste flag".into());}
                enable_auto_paste_p1=true;index+=1;
            }
            EDITOR_OBSERVATION_FLAG => {
                if editor_observation.is_some() { return Err("duplicate editor observation flag".into()); }
                let extension = args.get(index + 1).ok_or("editor observation requires an extension ID")?;
                let site = args.get(index + 2).ok_or("editor observation requires an explicit loopback origin")?;
                editor_observation = Some(crate::auto_paste::editor::broker::EditorPairing::new(extension, site)
                    .ok_or("invalid editor observation pairing")?);
                index += 3;
            }
            NATIVE_EDITOR_FLAG => {
                if native_editor.is_some() { return Err("duplicate native editor flag".into()); }
                let value = args.get(index + 1).ok_or("native editor requires an absolute executable path")?;
                native_editor = Some(crate::contracts::normalize_native_editor_path(value)
                    .map_err(|error| error.message)?);
                index += 2;
            }
            "--start-paused" => {
                start_paused = true;
                index += 1;
            }
            other => return Err(format!("未知参数：{other}")),
        }
    }

    let data_dir =
        data_dir.ok_or_else(|| String::from("缺少 --data-dir <绝对路径>；本程序不使用默认生产数据目录"))?;
    if editor_observation.is_some() && enable_auto_paste_p1 {
        return Err("editor observation and native auto paste cannot run together".into());
    }
    if native_editor.is_some() && (editor_observation.is_some() || !measurement.is_empty()) {
        return Err("native editor is exclusive with editor observation and measurement".into());
    }
    let measurement=if measurement.is_empty(){None}else{
        if measurement.len()!=4||!start_paused{return Err("measurement requires all four parameters and explicit start-paused".into());}
        Some(crate::measurement::MeasureArgs::parse(&measurement["--measure-run-id"],&measurement["--measure-output"],&measurement["--measure-cold-start-qpc"],&measurement["--measure-qpc-frequency"]).map_err(|_|"invalid measurement parameters")?)
    };
    Ok(LaunchMode::Host(HostArgs {
        isolated_preview: false,
        data_dir,
        start_paused,
        enable_auto_paste_p1,
        editor_observation,
        native_editor,
        measurement,
    }))
}

#[cfg(test)]
#[test]
fn auto_paste_native_message_launch_is_distinct_from_desktop_startup() {
    let origin = "chrome-extension://abcdefghijklmnopabcdefghijklmnop/";
    assert!(matches!(parse_args([origin.into(), "--parent-window=0".into()]), Ok(LaunchMode::EditorNativeHost(_))));
    assert!(parse_args([origin.into()]).is_err());
    assert!(parse_args([origin.into(), "--parent-window=+0".into()]).is_err());
    assert!(parse_args([origin.into(), "--parent-window=0".into(), "--start-paused".into()]).is_err());
}

#[cfg(test)]
#[test]
fn auto_paste_editor_observation_is_explicit_and_copy_only() {
    let base = ["--data-dir", r"C:\Synthetic\Pinfeather"];
    let pair = [EDITOR_OBSERVATION_FLAG, "abcdefghijklmnopabcdefghijklmnop", "http://127.0.0.1:8888"];
    let parse = |args: &[&str]| parse_args(args.iter().copied().map(str::to_owned));
    assert!(matches!(parse(&base), Ok(LaunchMode::Host(args)) if args.editor_observation.is_none()));
    let valid = [base.as_slice(), pair.as_slice()].concat();
    assert!(matches!(parse(&valid), Ok(LaunchMode::Host(args)) if args.editor_observation.is_some() && !args.enable_auto_paste_p1));
    assert!(parse(&[valid.as_slice(), &["--enable-auto-paste-p1"]].concat()).is_err());
    assert!(parse(&[valid.as_slice(), &[WORKER_MODE_FLAG]].concat()).is_err());
    assert!(parse(&[valid.as_slice(), pair.as_slice()].concat()).is_err());
    assert!(parse(&[base.as_slice(), &pair[..2]].concat()).is_err());
    assert!(parse(&[base.as_slice(), &pair[..2], &["http://localhost:8888"]].concat()).is_err());
}

#[cfg(test)]
#[test]
fn native_editor_pairing_requires_an_explicit_isolated_desktop_launch() {
    let flag = "--enable-native-editor-v1";
    let exe = r"D:\Synthetic\pinfeather-editor.exe";
    let data = ["--data-dir", r"D:\Synthetic\stage3"];
    let parse = |args: &[&str]| parse_args(args.iter().copied().map(str::to_owned));
    assert!(matches!(parse(&[data[0], data[1], flag, exe]), Ok(LaunchMode::Host(_))));
    for invalid in ["pinfeather-editor.exe", r"D:\Synthetic\*.exe", r"\\?\D:\editor.exe", r"D:\editor.txt"] {
        assert!(parse(&[data[0], data[1], flag, invalid]).is_err());
    }
    assert!(parse(&[flag, exe]).is_err());
    assert!(parse(&[data[0], data[1], flag]).is_err());
    assert!(parse(&[data[0], data[1], flag, exe, flag, exe]).is_err());
    assert!(parse(&[data[0], data[1], flag, exe, "--enable-auto-paste-p1"]).is_ok());
    for incompatible in [
        &[EDITOR_OBSERVATION_FLAG, "abcdefghijklmnopabcdefghijklmnop", "http://127.0.0.1:8888"][..],
        &[WORKER_MODE_FLAG],
        &["--auto-paste-observer-v1"],
        &["--auto-paste-event-diagnostic-v2"],
        &[crate::focus_evidence::CHILD_FLAG],
        &[
            "--start-paused",
            "--measure-run-id", "0123456789abcdef0123456789abcdef",
            "--measure-output", r"D:\Synthetic\stage3\measurement",
            "--measure-cold-start-qpc", "100",
            "--measure-qpc-frequency", "10000000",
        ],
    ] {
        let native = [data[0], data[1], flag, exe];
        assert!(parse(&[native.as_slice(), incompatible].concat()).is_err());
        assert!(parse(&[incompatible, native.as_slice()].concat()).is_err());
    }
}

/// 按状态契约的 data_dir 规则规范化；末尾分隔符先去掉（盘根除外），其余不合规一律拒绝。
pub(crate) fn normalize_data_dir(value: &str) -> Result<PathBuf, String> {
    let trimmed = value.trim_end_matches(['\\', '/']);
    let is_drive = trimmed.len() == 2 && trimmed.ends_with(':');
    let candidate = if trimmed.is_empty() || is_drive {
        value
    } else {
        trimmed
    };
    crate::contracts::normalize_windows_dir_path(candidate)
        .map(PathBuf::from)
        .map_err(|e| {
            format!(
                "--data-dir 必须是规范的 Windows 完整目录路径（{}），收到：{value}",
                e.message
            )
        })
}

pub struct PreparedDataDir {
    pub data_dir: PathBuf,
    pub webview_dir: PathBuf,
    pub history_path: PathBuf,
}

pub fn prepare_data_dir(data_dir: &Path) -> Result<PreparedDataDir, String> {
    if !data_dir.is_absolute() {
        return Err(format!("数据目录不是绝对路径：{}", data_dir.display()));
    }
    std::fs::create_dir_all(data_dir)
        .map_err(|e| format!("无法创建数据目录 {}：{e}", data_dir.display()))?;
    if !data_dir.is_dir() {
        return Err(format!("数据目录不是目录：{}", data_dir.display()));
    }
    let webview_dir = data_dir.join("webview");
    std::fs::create_dir_all(&webview_dir)
        .map_err(|e| format!("无法创建 webview 数据目录 {}：{e}", webview_dir.display()))?;
    Ok(PreparedDataDir {
        data_dir: data_dir.to_path_buf(),
        webview_dir,
        history_path: data_dir.join("history.sqlite3"),
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn session_check_private_mode_is_explicit_and_separate() {
        let args = ["--auto-paste-session-check-v1", "--profile-dir", r"D:\Synthetic\check\profile", "--grant-file", r"D:\Synthetic\check\SESSION-CHECK-GRANT.json"];
        let mode = parse_args(args.map(str::to_owned));
        assert!(mode.is_ok(), "the private no-send mode must have a separate parser");
        assert!(!matches!(mode, Ok(LaunchMode::Host(_))));
    }
    #[test]fn session_check_mode_rejects_mixed_modes_duplicates_and_scope_escape(){
        let base=vec!["--auto-paste-session-check-v1".to_owned(),"--profile-dir".into(),r"D:\Synthetic\check\profile".into(),"--grant-file".into(),r"D:\Synthetic\check\SESSION-CHECK-GRANT.json".into()];
        for extra in ["--data-dir","--enable-auto-paste-p1","--capture-worker-v1","--auto-paste-observer-v1","--start-paused","--auto-paste-session-check-v1"]{let mut v=base.clone();v.push(extra.into());assert!(parse_args(v).is_err(),"{extra}");}
        let mut escaped=base.clone();escaped[2]=r"D:\Synthetic\other\profile".into();assert!(parse_args(escaped).is_err());
        let mut duplicate=base;duplicate[3]="--profile-dir".into();assert!(parse_args(duplicate).is_err());
    }
    use super::{parse_args, LaunchMode};
    #[test]fn auto_paste_event_diagnostic_mode_is_narrow(){
        assert!(parse_args(["--auto-paste-event-diagnostic-v2".into()]).is_ok());
        for extra in ["--data-dir","--auto-paste-observer-v1","--capture-worker-v1","--enable-auto-paste-p1","--auto-paste-event-diagnostic-v1"]{assert!(parse_args(["--auto-paste-event-diagnostic-v2".into(),extra.into()]).is_err());}
        assert!(parse_args(["--auto-paste-event-diagnostic-v1".into()]).is_err());
        assert!(parse_args(["--capture-worker-v1".into(),"--auto-paste-event-diagnostic-v1".into()]).is_err());
    }
    use std::path::PathBuf;
    #[test]fn auto_paste_p1_is_explicit_default_off_and_observer_mode_is_narrow(){
        for enabled in [false,true]{let mut args=vec!["--data-dir".to_owned(),r"D:\Synthetic\P1".to_owned()];if enabled{args.push("--enable-auto-paste-p1".into());}let LaunchMode::Host(host)=parse_args(args).unwrap() else{panic!()};assert_eq!(host.enable_auto_paste_p1,enabled);}
        assert!(matches!(parse_args(["--auto-paste-observer-v1".into()]),Ok(LaunchMode::AutoPasteObserver)));
        for extra in ["--data-dir","--enable-auto-paste-p1","--capture-worker-v1","arbitrary.ps1"]{assert!(parse_args(["--auto-paste-observer-v1".into(),extra.into()]).is_err());}
    }

    fn data_dir(value: &str) -> Result<PathBuf, String> {
        match parse_args(["--data-dir", value].map(String::from))? {
            LaunchMode::Host(args) => Ok(args.data_dir),
            _ => Err(String::from("unexpected non-desktop mode")),
        }
    }

    #[test]
    fn data_dir_is_stored_in_contract_canonical_form() {
        for (input, expected) in [
            (r"D:\pf\run1\", r"D:\pf\run1"),
            ("d:/pf/run1/", r"D:\pf\run1"),
            (r"D:\pf\old\..\run1", r"D:\pf\run1"),
            (r"D:\", r"D:\"),
            (r"\\server\share\", r"\\server\share\"),
            (r"\\server\share\pf", r"\\server\share\pf"),
        ] {
            // 按字符串比较：PathBuf 相等忽略末尾分隔符，而状态契约不忽略。
            assert_eq!(
                data_dir(input).unwrap().to_str(),
                Some(expected),
                "input {input}"
            );
        }
    }

    #[test]
    fn data_dir_rejects_paths_the_status_contract_rejects() {
        for input in [
            r"\\?\D:\pf",
            r"\\.\pipe\pf",
            "C:pf",
            r"\pf",
            r"pf\run1",
            r"D:\..\pf",
            r"D:\pf\a*b",
        ] {
            assert!(data_dir(input).is_err(), "must reject {input}");
        }
    }
}

#[cfg(test)]
mod settings_tests {
    use super::*;
    fn directory() -> PathBuf {
        let root=PathBuf::from(std::env::var_os("PINFEATHER_TEST_DATA_ROOT").expect("isolated test root required"));assert!(root.is_absolute());
        let dir=root.join(format!("config-settings-{}",uuid::Uuid::new_v4()));std::fs::create_dir(&dir).unwrap();dir
    }
    #[test]
    fn m2_settings_missing_and_strict_documents_preserve_bytes() {
        let dir=directory();let path=dir.join("settings.json");
        let(_,loaded)=SettingsFile::load(path.clone());assert!(loaded.unwrap().excluded_apps.is_empty());assert!(!path.exists());
        for bytes in [b"{".as_slice(),br#"{"schema_version":2,"excluded_apps":[]}"#,br#"{"schema_version":1,"excluded_apps":[],"capture_enabled":true}"#,br#"{"schema_version":1,"excluded_apps":["vault.exe"]}"#,br#"{"excluded_apps":[]}"#,br#"{"schema_version":1,"schema_version":1,"excluded_apps":[]}"#] {
            std::fs::write(&path,bytes).unwrap();let(_,loaded)=SettingsFile::load(path.clone());assert!(loaded.is_err());assert_eq!(std::fs::read(&path).unwrap(),bytes);
        }
    }
    #[test]
    fn a1_3_loads_explicit_hotkey_without_rewriting_settings() {
        let dir = directory();
        let path = dir.join("settings.json");
        let bytes = br#"{"schema_version":2,"excluded_apps":["C:\\Synthetic\\skip.exe"],"quick_panel_hotkey":{"modifiers":"ctrl_shift","key":"Q"}}"#;
        std::fs::write(&path, bytes).unwrap();
        let (_, loaded) = SettingsFile::load(path.clone());
        assert!(loaded.is_ok());
        assert_eq!(std::fs::read(path).unwrap(), bytes);
    }

    #[test]
    fn a1_3_binding_contract_and_strict_disk_schema_share_validation() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!("../../tests/fixtures/contracts/hotkey_settings.json")).unwrap();
        for request in fixture["valid"].as_array().unwrap() {
            let binding = crate::contracts::parse_hotkey_binding(request.clone()).unwrap();
            assert_eq!(serde_json::to_value(binding).unwrap(), *request);
        }
        let path = directory().join("settings.json");
        for request in fixture["invalid"].as_array().unwrap() {
            assert_eq!(crate::contracts::parse_hotkey_binding(request.clone()).unwrap_err().code, ErrorCode::InvalidInput);
            let bytes = serde_json::to_vec(&serde_json::json!({
                "schema_version":2, "excluded_apps":[], "quick_panel_hotkey":request
            })).unwrap();
            std::fs::write(&path, &bytes).unwrap();
            assert!(SettingsFile::load(path.clone()).1.is_err());
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
        }
        let blocked = crate::contracts::HotkeySettingsSnapshot {
            revision: "7".into(), configured: Some(HotkeyBinding::default()), active: None, saving: false,
            blocked: false, error: Some("Ctrl+Alt+V 与系统或其他软件的全局快捷键冲突，请换一个组合键。可使用主窗口入口。".into()),
        };
        assert_eq!(serde_json::to_value(blocked).unwrap(), fixture["startup_conflict"]);
    }
    #[test]
    fn m2_settings_normalization_ordinal_duplicates_and_limits() {
        assert_eq!(normalize_exclusions(vec!["c:/Private/old/../Ä.exe".into(),r"C:\PRIVATE\ä.EXE".into()]).unwrap(),vec![r"C:\Private\Ä.exe"]);
        let paths:Vec<_>=(0..32).map(|i|format!(r"C:\Private\app{i}.exe")).collect();assert_eq!(normalize_exclusions(paths.clone()).unwrap().len(),32);
        let mut too_many=paths;too_many.push(r"C:\Private\extra.exe".into());assert!(normalize_exclusions(too_many).is_err());
        for path in [r"C:\..\vault.exe",r"C:\Private\*.exe",r"C:\Private\vault.dll","vault.exe",r"\\?\C:\Private\vault.exe"]{assert!(normalize_exclusions(vec![path.into()]).is_err());}
    }
    #[test]
    fn m2_settings_shared_requests_and_snapshot() {
        let fixture:serde_json::Value=serde_json::from_str(include_str!("../../tests/fixtures/contracts/settings.json")).unwrap();
        for case in fixture["requests"].as_array().unwrap(){let parsed=crate::contracts::parse_set_excluded_apps_request(&case["value"]);if case["expected"].is_null(){assert!(parsed.is_err());}else{assert_eq!(serde_json::to_value(parsed.unwrap()).unwrap(),case["expected"]);}}
        let wire=crate::contracts::SettingsSnapshot{revision:"7".into(),schema_version:1,excluded_apps:vec![r"C:\Private\vault.exe".into()],saving:false,blocked:false,error:None,last_skip:Some("unknown_owner".into())};
        assert_eq!(serde_json::to_value(wire).unwrap(),fixture["snapshot"]);
    }
    #[test]
    fn m2_settings_external_change_is_indeterminate_and_preserved() {
        let dir=directory();let path=dir.join("settings.json");let(mut file,loaded)=SettingsFile::load(path.clone());loaded.unwrap();
        let staged=file.prepare(vec![r"C:\Private\vault.exe".into()], None).unwrap();let external=br#"{"schema_version":1,"excluded_apps":[]}"#;std::fs::write(&path,external).unwrap();
        assert!(file.replace(&staged).unwrap_err().uncertain);assert_eq!(std::fs::read(path).unwrap(),external);drop(staged);
        assert!(!std::fs::read_dir(dir).unwrap().any(|entry|entry.unwrap().file_name().to_string_lossy().starts_with(".settings-")));
    }
}
