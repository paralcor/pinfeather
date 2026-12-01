use super::broker::windows::process_matches_image;
use std::{
    io, mem::size_of, os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::{Path, PathBuf}, ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED,
        ERROR_PATH_NOT_FOUND, ERROR_SHARING_VIOLATION, GENERIC_READ, HANDLE, INVALID_HANDLE_VALUE, MAX_PATH},
    Globalization::{LCMapStringEx, LCMAP_UPPERCASE, LOCALE_NAME_INVARIANT},
    Storage::FileSystem::{
        CreateFileW, GetFileInformationByHandleEx, GetFinalPathNameByHandleW, QueryDosDeviceW,
        FileAttributeTagInfo, FileCaseSensitiveInfo, FileIdInfo, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_TAG_INFO,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_CASE_SENSITIVE_INFO, FILE_ID_INFO, FILE_LIST_DIRECTORY, FILE_NAME_NORMALIZED, FILE_READ_ATTRIBUTES,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, SYNCHRONIZE, VOLUME_NAME_DOS,
    },
};

#[cfg(test)]
pub(crate) const HOST_EXE: &str = "pinfeather.exe";
pub(crate) const EDITOR_EXE: &str = "pinfeather-editor.exe";

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PairingStatus {
    Paired,
    Missing,
    Invalid,
    ReparseInPath,
    Busy,
    HostPathUnsupported,
    DisabledByMode,
}

#[derive(Clone, Debug)]
pub(crate) struct Pairing(Result<Pair, PairingStatus>);

impl Pairing {
    pub(crate) fn status(&self) -> PairingStatus {
        match self.0 {
            Ok(_) => PairingStatus::Paired,
            Err(status) => status,
        }
    }

    pub(crate) fn pair(&self) -> Option<&Pair> {
        self.0.as_ref().ok()
    }

    pub(crate) fn panel_settings(&self, explicit_p1: bool) -> (bool, Option<Pair>) {
        let editor = self.pair().cloned();
        (explicit_p1 || editor.is_some(), editor)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Pair {
    pub(crate) host: String,
    pub(crate) editor: String,
    pub(crate) ready_tag: u64,
    pub(super) startup_reservation: String,
    identity: FileIdentity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LaunchPathError {
    Unavailable(PairingStatus),
    ChangedSinceDiscovery,
}

impl Pair {
    pub(super) fn lock_discovered_editor(&self) -> Result<LockedExe, LaunchPathError> {
        let locked = LockedExe::open(&self.editor).map_err(|status| match status {
            PairingStatus::Missing => LaunchPathError::ChangedSinceDiscovery,
            _ => LaunchPathError::Unavailable(status),
        })?;
        if locked.identity != self.identity {
            return Err(LaunchPathError::ChangedSinceDiscovery);
        }
        Ok(locked)
    }

    /// The live process must name exactly the local executable whose identity we lock.
    pub(super) fn lock_process_image(&self, process: HANDLE) -> Result<LockedExe, LaunchPathError> {
        let matches = || process_matches_image(process, &self.editor);
        if !matches() {
            return Err(LaunchPathError::Unavailable(PairingStatus::Invalid));
        }
        let locked = self.lock_discovered_editor()?;
        if !matches() {
            return Err(LaunchPathError::Unavailable(PairingStatus::Invalid));
        }
        Ok(locked)
    }
}

pub(crate) fn discover(args: &crate::config::HostArgs) -> Pairing {
    resolve(args, std::env::current_exe)
}

fn resolve(args: &crate::config::HostArgs, current_exe: impl FnOnce() -> io::Result<PathBuf>) -> Pairing {
    if args.enable_auto_paste_p1 || args.editor_observation.is_some() || args.measurement.is_some() {
        return Pairing(Err(PairingStatus::DisabledByMode));
    }
    match current_exe().ok().and_then(|path| path.into_os_string().into_string().ok()) {
        Some(host) => discover_paths(host.strip_prefix(r"\\?\").unwrap_or(&host), args.native_editor.as_deref()),
        None => Pairing(Err(PairingStatus::HostPathUnsupported)),
    }
}

fn discover_paths(host: &str, explicit: Option<&str>) -> Pairing {
    let discover = || {
        let host = uppercase_drive(host);
        let host = LockedExe::open(&host).map_err(|reason| match reason {
            PairingStatus::Busy => reason,
            _ => PairingStatus::HostPathUnsupported,
        })?;
        let sibling;
        let editor = match explicit {
            Some(path) => path,
            None => {
                sibling = Path::new(&host.path).with_file_name(EDITOR_EXE);
                sibling.to_str().ok_or(PairingStatus::Invalid)?
            }
        };
        check_launch_path_lengths(editor)?;
        let editor = LockedExe::open(editor)?;
        let key = pair_key(&editor.path, &host.path)?;
        Ok(Pair {
            host: host.path.clone(),
            editor: editor.path.clone(),
            ready_tag: key.ready_tag,
            startup_reservation: key.startup_reservation,
            identity: editor.identity,
        })
    };
    Pairing(discover())
}

fn check_launch_path_lengths(editor: &str) -> Result<(), PairingStatus> {
    // Both existing DOS paths passed to CreateProcessW must fit with their terminating NUL.
    let parent = Path::new(editor).parent().and_then(Path::to_str).ok_or(PairingStatus::Invalid)?;
    if editor.encode_utf16().count() >= MAX_PATH as usize ||
        parent.encode_utf16().count() >= MAX_PATH as usize
    {
        return Err(PairingStatus::Invalid);
    }
    Ok(())
}

struct PairKey {
    #[cfg(test)]
    digest: String,
    ready_tag: u64,
    startup_reservation: String,
}

fn pair_key(editor: &str, host: &str) -> Result<PairKey, PairingStatus> {
    let mut input = upper(editor)?;
    input.push(0);
    input.extend(upper(host)?);
    let input: Vec<u8> = input.into_iter().flat_map(u16::to_le_bytes).collect();
    let digest = crate::session_check::grant::sha256(input.as_slice()).map_err(|_| PairingStatus::Invalid)?;
    let mut bytes = [0; 8];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&digest[index * 2..index * 2 + 2], 16).map_err(|_| PairingStatus::Invalid)?;
    }
    let startup_reservation = format!(r"Local\Pinfeather.Editor.Reservation.v1.{}", &digest[..32]);
    Ok(PairKey { #[cfg(test)] digest, ready_tag: u64::from_le_bytes(bytes) | 1, startup_reservation })
}

fn upper(path: &str) -> Result<Vec<u16>, PairingStatus> {
    let input: Vec<u16> = path.encode_utf16().collect();
    let map = |destination, capacity| unsafe {
        LCMapStringEx(LOCALE_NAME_INVARIANT, LCMAP_UPPERCASE, input.as_ptr(), input.len() as i32,
            destination, capacity, null(), null(), 0)
    };
    let length = map(null_mut(), 0);
    if length <= 0 {
        return Err(PairingStatus::Invalid);
    }
    let mut result = vec![0; length as usize];
    if map(result.as_mut_ptr(), length) != length {
        return Err(PairingStatus::Invalid);
    }
    Ok(result)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileIdentity {
    volume: u64,
    file: [u8; 16],
}

#[derive(Debug)]
pub(crate) struct LockedExe {
    pub(crate) path: String,
    identity: FileIdentity,
    _file: OwnedHandle,
    _ancestors: Vec<OwnedHandle>,
}

impl LockedExe {
    fn open(path: &str) -> Result<Self, PairingStatus> {
        crate::contracts::normalize_native_editor_path(path).map_err(|_| PairingStatus::Invalid)?;
        if !physical_drive(&path[..2]) {
            return Err(PairingStatus::Invalid);
        }
        // The drive root is queried for attributes. R1 locking starts below it.
        open_checked(&path[..3], PathKind::DriveRoot)?;
        let mut ancestors = Vec::new();
        for directory in ancestor_directories(path) {
            ancestors.push(open_checked(directory, PathKind::AncestorDirectory)?);
        }
        let file = open_checked(path, PathKind::Executable)?;
        let final_path = final_path(file.as_raw_handle())?;
        if final_path != path {
            return Err(PairingStatus::Invalid);
        }
        let mut info = FILE_ID_INFO::default();
        if unsafe { GetFileInformationByHandleEx(file.as_raw_handle(), FileIdInfo,
            (&mut info as *mut FILE_ID_INFO).cast(), size_of::<FILE_ID_INFO>() as u32) } == 0
        {
            return Err(PairingStatus::Invalid);
        }
        let identity = FileIdentity { volume: info.VolumeSerialNumber, file: info.FileId.Identifier };
        Ok(Self { path: final_path, identity, _file: file, _ancestors: ancestors })
    }
}

fn ancestor_directories(path: &str) -> impl Iterator<Item = &str> {
    path[3..].match_indices('\\').map(move |(separator, _)| &path[..separator + 3])
}

#[derive(Clone, Copy)]
enum PathKind {
    DriveRoot,
    AncestorDirectory,
    Executable,
}

fn file_open_options(kind: PathKind) -> (u32, u32, u32) {
    const DIRECTORY_FLAGS: u32 = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
    match kind {
        PathKind::DriveRoot => (
            FILE_READ_ATTRIBUTES, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, DIRECTORY_FLAGS,
        ),
        PathKind::AncestorDirectory => (
            FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            FILE_SHARE_READ | FILE_SHARE_WRITE, DIRECTORY_FLAGS,
        ),
        PathKind::Executable => (GENERIC_READ, FILE_SHARE_READ, FILE_FLAG_OPEN_REPARSE_POINT),
    }
}

fn open_checked(path: &str, kind: PathKind) -> Result<OwnedHandle, PairingStatus> {
    let (access, share, flags) = file_open_options(kind);
    let directory = !matches!(kind, PathKind::Executable);
    let wide = wide_z(&format!(r"\\?\{path}"));
    let handle = unsafe { CreateFileW(wide.as_ptr(), access, share, null(), OPEN_EXISTING, flags, null_mut()) };
    if handle == INVALID_HANDLE_VALUE {
        return Err(match io::Error::last_os_error().raw_os_error().map(|code| code as u32) {
            Some(ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) => PairingStatus::Missing,
            Some(ERROR_SHARING_VIOLATION) => PairingStatus::Busy,
            _ => PairingStatus::Invalid,
        });
    }
    let owned = unsafe { OwnedHandle::from_raw_handle(handle) };
    let mut info = FILE_ATTRIBUTE_TAG_INFO::default();
    if unsafe { GetFileInformationByHandleEx(handle, FileAttributeTagInfo,
        (&mut info as *mut FILE_ATTRIBUTE_TAG_INFO).cast(), size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32) } == 0
    {
        return Err(PairingStatus::Invalid);
    }
    if info.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 && !allowed_reparse(info.ReparseTag) {
        return Err(PairingStatus::ReparseInPath);
    }
    if (info.FileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) != directory {
        return Err(PairingStatus::Invalid);
    }
    if directory && !directory_case(handle).allows_pairing() {
        return Err(PairingStatus::Invalid);
    }
    Ok(owned)
}

#[derive(Debug, PartialEq, Eq)]
enum DirectoryCase {
    CaseSensitive,
    CaseInsensitive,
    QueryFailed(u32),
}

impl DirectoryCase {
    fn allows_pairing(&self) -> bool {
        matches!(self, Self::CaseInsensitive |
            Self::QueryFailed(ERROR_INVALID_FUNCTION | ERROR_NOT_SUPPORTED | ERROR_INVALID_PARAMETER))
    }
}

fn directory_case(handle: HANDLE) -> DirectoryCase {
    let mut info = FILE_CASE_SENSITIVE_INFO::default();
    let queried = unsafe {
        GetFileInformationByHandleEx(handle, FileCaseSensitiveInfo,
            (&mut info as *mut FILE_CASE_SENSITIVE_INFO).cast(), size_of::<FILE_CASE_SENSITIVE_INFO>() as u32)
    };
    if queried == 0 {
        return DirectoryCase::QueryFailed(io::Error::last_os_error().raw_os_error().unwrap_or(0) as u32);
    }
    directory_case_from_flags(info.Flags)
}

fn directory_case_from_flags(flags: u32) -> DirectoryCase {
    const FILE_CS_FLAG_CASE_SENSITIVE_DIR: u32 = 1;
    if flags & FILE_CS_FLAG_CASE_SENSITIVE_DIR != 0 {
        DirectoryCase::CaseSensitive
    } else {
        DirectoryCase::CaseInsensitive
    }
}

fn allowed_reparse(tag: u32) -> bool {
    const NAME_SURROGATE: u32 = 0x2000_0000;
    const CLOUD: u32 = 0x9000_001a;
    const CLOUD_VARIANTS: u32 = 0x0000_f000;
    tag & NAME_SURROGATE == 0 && tag & !CLOUD_VARIANTS == CLOUD
}

fn physical_drive(drive: &str) -> bool {
    let drive = wide_z(drive);
    let mut target = [0; 32768];
    let count = unsafe { QueryDosDeviceW(drive.as_ptr(), target.as_mut_ptr(), target.len() as u32) };
    // Subst mappings are DOS links (\??\...), not volume device names.
    count != 0 && target.starts_with(&"\\Device\\".encode_utf16().collect::<Vec<_>>())
}

fn final_path(handle: HANDLE) -> Result<String, PairingStatus> {
    let mut output = vec![0; 32768];
    let length = unsafe { GetFinalPathNameByHandleW(handle, output.as_mut_ptr(), output.len() as u32,
        FILE_NAME_NORMALIZED | VOLUME_NAME_DOS) } as usize;
    if length == 0 || length >= output.len() {
        return Err(PairingStatus::Invalid);
    }
    let value = String::from_utf16(&output[..length]).map_err(|_| PairingStatus::Invalid)?;
    let path = value.strip_prefix(r"\\?\").ok_or(PairingStatus::Invalid)?;
    Ok(uppercase_drive(path))
}

pub(in crate::auto_paste::editor) fn uppercase_drive(path: &str) -> String {
    let mut normalized = path.to_owned();
    if let Some(letter) = normalized.get_mut(..1) {
        letter.make_ascii_uppercase();
    }
    normalized
}

pub(crate) fn wide_z(path: &str) -> Vec<u16> {
    path.encode_utf16().chain([0]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::windows::fs::symlink_file, path::PathBuf, process::Command};

    fn fixture() -> (PathBuf, String, String) {
        let root = PathBuf::from(std::env::var_os("PINFEATHER_TEST_DATA_ROOT").unwrap())
            .join(format!("pairing-片 羽-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let host = root.join(HOST_EXE);
        let editor = root.join(EDITOR_EXE);
        fs::write(&host, b"host fixture").unwrap();
        fs::write(&editor, b"editor fixture").unwrap();
        (root, host.to_str().unwrap().into(), editor.to_str().unwrap().into())
    }

    #[test]
    fn invariant_uppercase_sha256_golden_vector() {
        let key = pair_key(
            r"D:\片 羽\straße\pinfeather-editor.exe",
            r"D:\片 羽\İş\pinfeather.exe",
        ).unwrap();
        assert_eq!(key.digest, "b0109ec1ea7be667d0cf02c979929e5542f462ed803896659ea51fcc59b96323");
        assert_eq!(format!(r"Local\Pinfeather.Editor.Pair.{}", &key.digest[..32]),
            r"Local\Pinfeather.Editor.Pair.b0109ec1ea7be667d0cf02c979929e55");
        assert_eq!(key.ready_tag, 0x67e67beac19e10b1);
        assert_eq!(key.startup_reservation,
            r"Local\Pinfeather.Editor.Reservation.v1.b0109ec1ea7be667d0cf02c979929e55");
    }

    #[test]
    fn only_the_documented_cloud_reparse_family_is_allowed() {
        for variant in 0..16 {
            assert!(allowed_reparse(0x9000_001a | variant << 12));
        }
        for tag in [0, 0xa000_0003, 0xa000_000c, 0x9000_001b, 0x9001_001a] {
            assert!(!allowed_reparse(tag));
        }
    }

    #[test]
    fn explicit_path_has_no_sibling_fallback() {
        let (root, host, sibling) = fixture();
        let explicit = root.join("other-editor.exe");
        let explicit = explicit.to_str().unwrap();
        assert_eq!(discover_paths(&host, Some(explicit)).status(), PairingStatus::Missing);
        assert_eq!(discover_paths(&host, None).pair().unwrap().editor, sibling);
        fs::write(explicit, b"override").unwrap();
        assert_eq!(discover_paths(&host, Some(explicit)).pair().unwrap().editor, explicit);
    }

    #[test]
    fn locks_file_and_ancestors_and_detects_replacement() {
        let (root, host, editor) = fixture();
        let pairing = discover_paths(&host, None);
        let pair = pairing.pair().unwrap();
        let reference = pair.lock_discovered_editor().unwrap();
        let moved = root.join("old.exe");
        assert!(fs::rename(&editor, &moved).is_err());
        assert!(fs::rename(&root, root.with_extension("moved")).is_err());
        assert!(fs::OpenOptions::new().write(true).open(&editor).is_err());
        let writable = root.join("writable.exe");
        fs::write(&writable, b"editor fixture").unwrap();
        let writer = fs::OpenOptions::new().write(true).open(&writable).unwrap();
        assert_eq!(LockedExe::open(writable.to_str().unwrap()).unwrap_err(), PairingStatus::Busy);
        drop(writer);
        drop(reference);
        fs::rename(&editor, &moved).unwrap();
        fs::write(&editor, b"replacement").unwrap();
        assert_eq!(pair.lock_discovered_editor().unwrap_err(), LaunchPathError::ChangedSinceDiscovery);
    }

    #[test]
    fn ancestor_junction_is_rejected() {
        let (root, host, _) = fixture();
        let target = root.join("target");
        fs::create_dir(&target).unwrap();
        fs::write(target.join(EDITOR_EXE), b"editor fixture").unwrap();
        let link = root.join("junction");
        let output = Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&link).arg(&target).output().unwrap();
        assert!(output.status.success(), "mklink /J failed: {:?}", output);
        let editor = link.join(EDITOR_EXE);
        assert_eq!(discover_paths(&host, editor.to_str()).status(), PairingStatus::ReparseInPath);
        let linked_host = link.join(HOST_EXE);
        assert_eq!(discover_paths(linked_host.to_str().unwrap(), None).status(), PairingStatus::HostPathUnsupported);
    }

    #[test]
    fn file_symlink_is_rejected_when_windows_allows_fixture_creation() {
        let (root, host, editor) = fixture();
        let link = root.join("link.exe");
        match symlink_file(editor, &link) {
            Ok(()) => assert_eq!(discover_paths(&host, link.to_str()).status(), PairingStatus::ReparseInPath),
            Err(err) if err.raw_os_error() == Some(1314) => {
                use std::io::Write;
                writeln!(std::io::stderr(), "SKIP file symlink: ERROR_PRIVILEGE_NOT_HELD (1314)").unwrap();
            }
            Err(err) => panic!("create file symlink fixture: {err}"),
        }
    }

    #[test]
    fn diagnostic_host_modes_skip_pairing() {
        let data = ["--data-dir", r"D:\Synthetic\Pinfeather"];
        let diagnostic = [
            &["--enable-auto-paste-p1"][..],
            &["--observe-jupyterlab-editor-v1", "abcdefghijklmnopabcdefghijklmnop", "http://127.0.0.1:8888"],
            &["--start-paused", "--measure-run-id", "test", "--measure-output",
                r"D:\Synthetic\counter.json", "--measure-cold-start-qpc", "1", "--measure-qpc-frequency", "1"],
        ];
        for flags in diagnostic {
            let args = data.iter().chain(flags).map(|arg| (*arg).to_owned());
            let crate::config::LaunchMode::Host(args) = crate::config::parse_args(args).unwrap() else {
                panic!("expected host arguments");
            };
            let result = resolve(&args, || panic!("diagnostic startup probed for an editor"));
            assert_eq!(result.status(), PairingStatus::DisabledByMode);
        }
    }

    #[test]
    fn unavailable_pairs_preserve_copy_only_panel_defaults() {
        for status in [PairingStatus::Missing, PairingStatus::Invalid, PairingStatus::ReparseInPath,
            PairingStatus::Busy, PairingStatus::HostPathUnsupported, PairingStatus::DisabledByMode]
        {
            let (enabled, pair) = Pairing(Err(status)).panel_settings(false);
            assert!(!enabled && pair.is_none());
        }
        let (_, host, editor) = fixture();
        let (enabled, pair) = discover_paths(&host, None).panel_settings(false);
        assert!(enabled);
        assert_eq!(pair.unwrap().editor, editor);
        let (enabled, pair) = Pairing(Err(PairingStatus::DisabledByMode)).panel_settings(true);
        assert!(enabled && pair.is_none());
    }

    #[test]
    fn directory_case_query_accepts_only_insensitive_or_unsupported() {
        use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_READ_FAULT};
        assert_eq!(directory_case_from_flags(1), DirectoryCase::CaseSensitive);
        assert!(!directory_case_from_flags(1).allows_pairing());
        assert_eq!(directory_case_from_flags(0), DirectoryCase::CaseInsensitive);
        assert!(directory_case_from_flags(0).allows_pairing());
        for code in [ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED, ERROR_INVALID_PARAMETER] {
            assert!(DirectoryCase::QueryFailed(code).allows_pairing());
        }
        for code in [ERROR_ACCESS_DENIED, ERROR_READ_FAULT] {
            assert!(!DirectoryCase::QueryFailed(code).allows_pairing());
        }
    }

    #[test]
    fn drive_root_is_queried_without_directory_lock_permissions() {
        let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
        let root = file_open_options(PathKind::DriveRoot);
        assert_eq!(root, (FILE_READ_ATTRIBUTES, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, flags));
        assert_eq!(root.0 & FILE_LIST_DIRECTORY, 0);
        let ancestor = file_open_options(PathKind::AncestorDirectory);
        assert_eq!(ancestor, (FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            FILE_SHARE_READ | FILE_SHARE_WRITE, flags));
        assert_eq!(ancestor.1 & FILE_SHARE_DELETE, 0);
        assert!(ancestor_directories(r"D:\e.exe").next().is_none());
        assert_eq!(ancestor_directories(r"D:\parent\nested\e.exe").collect::<Vec<_>>(),
            [r"D:\parent", r"D:\parent\nested"]);
        let (_, host, _) = fixture();
        assert!(open_checked(&host[..3], PathKind::DriveRoot).is_ok());
        let locked = LockedExe::open(&host).unwrap();
        assert_eq!(locked._ancestors.len(), ancestor_directories(&host).count());
    }

    #[test]
    fn discovery_rejects_an_overlong_image_or_working_directory() {
        let (root, host, _) = fixture();
        let root = root.to_str().unwrap();
        let prefix = format!("{root}\\");
        let path = |directory_len: usize, image_len: usize| {
            let mut result = prefix.clone();
            result.push_str(&"a".repeat(directory_len - prefix.encode_utf16().count()));
            result.push('\\');
            result.push_str(&"e".repeat(image_len - directory_len - 5));
            result.push_str(".exe");
            result
        };
        assert_eq!(check_launch_path_lengths(&path(253, 259)), Ok(()));
        let accepted = path(248, 254);
        let parent = Path::new(&accepted).parent().unwrap();
        fs::create_dir(format!(r"\\?\{}", parent.display())).unwrap();
        fs::write(&accepted, b"editor fixture").unwrap();
        assert_eq!(discover_paths(&host, Some(&accepted)).status(), PairingStatus::Paired);
        for image in [path(247, 260), path(260, 266)] {
            assert!(crate::contracts::normalize_native_editor_path(&image).is_ok());
            assert_eq!(discover_paths(&host, Some(&image)).status(), PairingStatus::Invalid);
        }
    }
}
