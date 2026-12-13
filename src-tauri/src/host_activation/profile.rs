//! Bind election and initialization to the same opened local directory.
use std::{
    fs::{self, File, OpenOptions},
    io,
    mem::size_of,
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::{Component, Path, PathBuf, Prefix},
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::HANDLE,
    Storage::FileSystem::{
        GetFileInformationByHandle, GetFileInformationByHandleEx, GetFinalPathNameByHandleW,
        GetVolumeInformationByHandleW, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_INFO, FILE_READ_ATTRIBUTES, FILE_SHARE_READ,
        FILE_SHARE_WRITE, FileIdInfo, VOLUME_NAME_DOS, VOLUME_NAME_GUID,
    },
};

pub(crate) struct Profile {
    pub(crate) path: PathBuf,
    pub(crate) digest: String,
    // Deny delete sharing while startup/runtime use the resolved path.
    _directory: File,
}

impl Profile {
    /// The convenience launcher must never redirect a preview upgrade into an
    /// existing profile. Explicit --data-dir continues to support aliases.
    pub(crate) fn open_preview(path: &Path) -> io::Result<Self> {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        let denied = || io::Error::other("preview requires an unlinked local directory");
        for part in path.ancestors() {
            match fs::symlink_metadata(part) {
                Ok(m) if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 => return Err(denied()),
                Ok(_) => (),
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => return Err(e),
            }
        }
        let profile = Self::open(path)?;
        if !profile.path.as_os_str().eq_ignore_ascii_case(path.as_os_str()) {
            return Err(denied());
        }
        // A normal looking directory can itself contain a linked history file.
        for entry in fs::read_dir(&profile.path)? {
            let entry = entry?;
            let meta = entry.metadata()?;
            if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Err(denied());
            }
            if !meta.is_file() { continue; }
            let file = OpenOptions::new().access_mode(FILE_READ_ATTRIBUTES).open(entry.path())?;
            let mut info = BY_HANDLE_FILE_INFORMATION::default();
            if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
                return Err(io::Error::last_os_error());
            }
            if info.nNumberOfLinks != 1 { return Err(denied()); }
        }
        Ok(profile)
    }

    pub(crate) fn open(path: &Path) -> io::Result<Self> {
        if !path.is_absolute()
            || !matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
        {
            return Err(io::Error::other("--data-dir requires a local drive path; UNC is unsupported"));
        }
        let directory = match open_directory(path) {
            Ok(directory) => directory,
            Err(error) if error.kind() == io::ErrorKind::NotFound => create_root(path)?,
            Err(error) => return Err(error),
        };
        let raw = directory.as_raw_handle();
        let volume = local_volume(raw)?;
        let mut identity = FILE_ID_INFO::default();
        if unsafe {
            GetFileInformationByHandleEx(
                raw,
                FileIdInfo,
                (&mut identity as *mut FILE_ID_INFO).cast(),
                size_of::<FILE_ID_INFO>() as u32,
            )
        } == 0
        {
            return Err(io::Error::other(format!("directory File ID unavailable: {}", io::Error::last_os_error())));
        }
        if identity.FileId.Identifier == [0; 16] {
            return Err(io::Error::other("directory File ID is empty"));
        }
        let mut key = b"Pinfeather.Host.v1\0".to_vec();
        key.extend_from_slice(volume.as_bytes());
        key.extend_from_slice(&identity.VolumeSerialNumber.to_le_bytes());
        key.extend_from_slice(&identity.FileId.Identifier);
        let digest = crate::session_check::grant::sha256(key.as_slice()).map_err(io::Error::other)?;
        Ok(Self { path: dos_path(raw)?, digest, _directory: directory })
    }
}

fn open_directory(path: &Path) -> io::Result<File> {
    directory_handle(path, FILE_READ_ATTRIBUTES, 0)
}

fn directory_handle(path: &Path, access: u32, flags: u32) -> io::Result<File> {
    let directory = OpenOptions::new()
        .access_mode(access)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | flags)
        .open(path)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(directory.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0 {
        return Err(io::Error::other("--data-dir is not a directory"));
    }
    Ok(directory)
}

/// Restore must never follow an alias into another profile. Walk from the
/// volume root, keeping each component open without delete sharing until
/// publication. Unlike open_preview, never create missing parent directories.
pub(crate) fn create_restore_directory(path: &Path) -> io::Result<Vec<File>> {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY, SYNCHRONIZE,
    };
    let denied = || io::Error::other("restore requires an unlinked local directory");
    if !path.is_absolute()
        || !matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
        || path.components().any(|c| c == Component::ParentDir)
    {
        return Err(denied());
    }
    let pin = |part: &Path| {
        // Attribute-only opens do not stop a concurrent rename on Windows.
        let access = if part.parent().is_none() {
            FILE_READ_ATTRIBUTES
        } else {
            FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | SYNCHRONIZE
        };
        let file = directory_handle(part, access, FILE_FLAG_OPEN_REPARSE_POINT)?;
        if file.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
            || !dos_path(file.as_raw_handle())?.as_os_str().eq_ignore_ascii_case(part.as_os_str())
        {
            return Err(denied());
        }
        Ok(file)
    };
    let parent = path.parent().ok_or_else(denied)?;
    let mut leases = Vec::new();
    for part in parent.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let file = pin(part)?;
        if leases.is_empty() {
            local_volume(file.as_raw_handle())?;
        }
        leases.push(file);
    }
    let parent_handle = leases.last().ok_or_else(denied)?;
    let created = create_leaf(parent_handle, path)?;
    if !dos_path(created.as_raw_handle())?.as_os_str().eq_ignore_ascii_case(path.as_os_str()) {
        return Err(denied());
    }
    leases.push(created);
    Ok(leases)
}

// CreateDirectory followed by an open would let another process replace
// the new directory before we acquire the no-delete lease. FILE_CREATE
// returns that lease in the same operation, relative to the pinned parent.
fn create_leaf(parent: &File, path: &Path) -> io::Result<File> {
    use std::os::windows::{ffi::OsStrExt, io::FromRawHandle};
    use windows_sys::{
        Wdk::{Foundation::OBJECT_ATTRIBUTES, Storage::FileSystem::{
            NtCreateFile, FILE_CREATE, FILE_DIRECTORY_FILE, FILE_OPEN_REPARSE_POINT,
            FILE_SYNCHRONOUS_IO_NONALERT,
        }},
        Win32::{
            Foundation::{RtlNtStatusToDosError, OBJ_CASE_INSENSITIVE, UNICODE_STRING},
            Storage::FileSystem::{FILE_ATTRIBUTE_NORMAL, FILE_LIST_DIRECTORY, SYNCHRONIZE},
            System::IO::IO_STATUS_BLOCK,
        },
    };
    let leaf = path.file_name().ok_or_else(|| io::Error::other("missing directory name"))?;
    let mut wide: Vec<u16> = leaf.encode_wide().collect();
    let bytes = u16::try_from(size_of_val(wide.as_slice())).map_err(io::Error::other)?;
    let name = UNICODE_STRING { Length: bytes, MaximumLength: bytes, Buffer: wide.as_mut_ptr() };
    let attrs = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent.as_raw_handle(),
        ObjectName: &name,
        Attributes: OBJ_CASE_INSENSITIVE,
        ..Default::default()
    };
    let mut handle = null_mut();
    let mut iosb = IO_STATUS_BLOCK::default();
    // SAFETY: only the normalized final component is passed. Its UTF-16
    // storage, the parent and all output pointers outlive this synchronous
    // call. Only a successful creation transfers ownership to File.
    unsafe {
        let status = NtCreateFile(
            &mut handle, FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            &attrs, &mut iosb, std::ptr::null(), FILE_ATTRIBUTE_NORMAL,
            FILE_SHARE_READ | FILE_SHARE_WRITE, FILE_CREATE,
            FILE_DIRECTORY_FILE | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
            std::ptr::null(), 0,
        );
        if status < 0 {
            return Err(io::Error::from_raw_os_error(RtlNtStatusToDosError(status) as i32));
        }
        Ok(File::from_raw_handle(handle))
    }
}

fn create_root(path: &Path) -> io::Result<File> {
    // Validate the actual containing volume before creating a directory, including
    // when the supplied path starts with a mapped drive or passes through a junction.
    for parent in path.ancestors().skip(1) {
        let directory = match open_directory(parent) {
            Ok(directory) => directory,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        local_volume(directory.as_raw_handle())?;
        let base = dos_path(directory.as_raw_handle())?;
        let suffix = path.strip_prefix(parent).map_err(io::Error::other)?;
        let root = base.join(suffix);
        fs::create_dir_all(&root)?;
        return open_directory(&root);
    }
    Err(io::Error::other("--data-dir has no accessible local parent"))
}

fn local_volume(raw: HANDLE) -> io::Result<String> {
    let path = final_name(raw, VOLUME_NAME_GUID)
        .map_err(|error| io::Error::other(format!("local volume GUID unavailable; UNC/network data directories are unsupported: {error}")))?;
    let (volume, _) = path
        .strip_prefix(r"\\?\Volume{")
        .and_then(|name| name.split_once(r"}\"))
        .ok_or_else(|| io::Error::other("unexpected local volume GUID path"))?;
    let mut filesystem = [0; 16];
    if unsafe {
        GetVolumeInformationByHandleW(
            raw, null_mut(), 0, null_mut(), null_mut(), null_mut(),
            filesystem.as_mut_ptr(), filesystem.len() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let end = filesystem.iter().position(|&c| c == 0).unwrap_or(filesystem.len());
    let filesystem = String::from_utf16_lossy(&filesystem[..end]);
    if !matches!(filesystem.as_str(), "NTFS" | "ReFS") {
        return Err(io::Error::other(format!("unsupported filesystem for directory identity: {filesystem}")));
    }
    Ok(volume.to_ascii_lowercase())
}

fn dos_path(raw: HANDLE) -> io::Result<PathBuf> {
    let name = final_name(raw, VOLUME_NAME_DOS)?;
    let path = PathBuf::from(name.strip_prefix(r"\\?\").unwrap_or(&name));
    if !path.is_absolute()
        || !matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
    {
        return Err(io::Error::other("resolved --data-dir has no local DOS path"));
    }
    Ok(path)
}

fn final_name(raw: HANDLE, volume_flag: u32) -> io::Result<String> {
    let required = unsafe { GetFinalPathNameByHandleW(raw, null_mut(), 0, volume_flag) };
    if required == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut name = vec![0; required as usize];
    let length = unsafe { GetFinalPathNameByHandleW(raw, name.as_mut_ptr(), required, volume_flag) };
    if length == 0 {
        return Err(io::Error::last_os_error());
    }
    if length >= required {
        return Err(io::Error::other("--data-dir changed while resolving its path"));
    }
    String::from_utf16(&name[..length as usize]).map_err(io::Error::other)
}
