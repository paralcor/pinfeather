//! Only generate new files under the instance-bound data directory. The
//! WebView cannot choose a path, extension, or overwrite policy.
use crate::contracts::{ContractError, ContractResult, ErrorCode};
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::Path,
};
use windows_sys::Win32::Storage::FileSystem::{
    FileDispositionInfo, SetFileInformationByHandle, DELETE, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_GENERIC_WRITE, FILE_SHARE_READ, FILE_SHARE_WRITE,
};
pub(crate) enum Format {
    Markdown,
    Html,
    Png,
}

pub(crate) fn export(root: &Path, format: Format, bytes: &[u8]) -> ContractResult<String> {
    let extension = match format {
        Format::Markdown => "md",
        Format::Html => "html",
        Format::Png => {
            crate::png_clip::validate(bytes)?;
            "png"
        }
    };
    write_new(root, extension, bytes)
        .map_err(|_| ContractError::new(ErrorCode::StorageUnavailable, "could not save export"))
}

fn write_new(root: &Path, extension: &str, bytes: &[u8]) -> io::Result<String> {
    if !root.is_absolute() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let parent = root.join("exports");
    match fs::create_dir(&parent) {
        Ok(()) => (),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e),
    }
    // Pin the actual directory without delete sharing until the child is closed.
    let directory = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&parent)?;
    let meta = directory.metadata()?;
    if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let path = parent.join(format!(
        "pinfeather-{}.{}",
        uuid::Uuid::new_v4().simple(),
        extension
    ));
    let mut file = OpenOptions::new()
        .write(true)
        .access_mode(FILE_GENERIC_WRITE | DELETE)
        .share_mode(0)
        .create_new(true)
        .open(&path)?;
    if let Err(e) = file.write_all(bytes).and_then(|_| file.sync_all()) {
        // Never remove by path after releasing the handle: it might be replaced.
        let info = FILE_DISPOSITION_INFO { DeleteFile: true };
        unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FileDispositionInfo,
                (&info as *const FILE_DISPOSITION_INFO).cast(),
                std::mem::size_of_val(&info) as u32,
            )
        };
        return Err(e);
    }
    Ok(path.display().to_string())
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    fn root() -> std::path::PathBuf {
        let d = std::path::PathBuf::from(std::env::var_os("PINFEATHER_TEST_DATA_ROOT").unwrap())
            .join(uuid::Uuid::new_v4().simple().to_string());
        fs::create_dir(&d).unwrap();
        d
    }
    #[test]
    fn export_is_exact_unique_and_confined() {
        let root = root();
        let b = "## 记录\n\n<原文> 🌱\n".as_bytes();
        let first = export(&root, Format::Markdown, b).unwrap();
        let second = export(&root, Format::Markdown, b"next").unwrap();
        assert_ne!(first, second);
        assert_eq!(Path::new(&first).parent().unwrap(), root.join("exports"));
        assert!(first.ends_with(".md"));
        assert_eq!(fs::read(first).unwrap(), b);
        let png = crate::png_clip::sample_png(2, 2);
        let image = export(&root, Format::Png, &png).unwrap();
        assert!(image.ends_with(".png"));
        assert_eq!(fs::read(image).unwrap(), png);
    }
    #[test]
    fn rejects_reparse_and_file_in_place_of_directory() {
        let root = root();
        let other = self::root();
        let dest = root.join("exports");
        let made = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&dest)
            .arg(&other)
            .output()
            .unwrap();
        assert!(made.status.success());
        assert!(export(&root, Format::Markdown, b"x").is_err());
        assert_eq!(fs::read_dir(other).unwrap().count(), 0);
        let dir = self::root();
        fs::write(dir.join("exports"), b"original").unwrap();
        assert!(export(&dir, Format::Markdown, b"x").is_err());
        assert_eq!(fs::read(dir.join("exports")).unwrap(), b"original");
    }
}
