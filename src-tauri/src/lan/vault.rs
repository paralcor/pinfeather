//! The entire device record (including address and pair ID) is user-protected.
//! Keep this sidecar independent of history exports and backups.
use super::{network, Role};
use crate::config::{read_settings, replace_settings, stage_settings};
use serde::{Deserialize, Serialize};
use std::io::{self, ErrorKind};
use std::net::SocketAddrV4;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

pub(super) const NAME: &str = "lan-device.dpapi";

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub(super) enum Mode {
    Pending,
    Active,
    Paused,
    Revoking,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Profile {
    pub(super) role: Role,
    pub(super) address: SocketAddrV4,
    pub(super) pair: String,
    pub(super) private: [u8; 32],
    pub(super) peer: [u8; 32],
    pub(super) mode: Mode,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Document {
    version: u32,
    device: Option<Profile>,
}

fn invalid() -> io::Error {
    ErrorKind::InvalidData.into()
}

fn erase(bytes: &mut [u8]) {
    for byte in bytes {
        // SAFETY: each byte has an exclusive live reference.
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
}

impl Drop for Profile {
    fn drop(&mut self) {
        erase(&mut self.private);
    }
}

fn crypt(bytes: &[u8], protect: bool) -> io::Result<Vec<u8>> {
    if bytes.is_empty() {
        return Err(invalid());
    }
    let blob = |data: &[u8]| CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr().cast_mut(),
    };
    let input = blob(bytes);
    let context = blob(b"Pinfeather/LAN/device/v1");
    let mut output = CRYPT_INTEGER_BLOB::default();
    // SAFETY: DPAPI borrows the two bounded input buffers for this call.
    // The returned buffer belongs to LocalFree. No machine scope or prompts.
    let ok = unsafe {
        if protect {
            CryptProtectData(&input, null(), &context, null(), null(),
                CRYPTPROTECT_UI_FORBIDDEN, &mut output)
        } else {
            CryptUnprotectData(&input, null_mut(), &context, null(), null(),
                CRYPTPROTECT_UI_FORBIDDEN, &mut output)
        }
    };
    if ok == 0 || output.pbData.is_null() {
        return Err(invalid());
    }
    // SAFETY: successful DPAPI output is a writable buffer of cbData bytes.
    unsafe {
        let data = std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize);
        let copy = data.to_vec();
        erase(data);
        LocalFree(output.pbData.cast());
        Ok(copy)
    }
}

fn decode(bytes: &[u8], test: bool) -> io::Result<Option<Profile>> {
    let mut clear = crypt(bytes, false)?;
    let document = serde_json::from_slice::<Document>(&clear);
    erase(&mut clear);
    let document = document.map_err(|_| invalid())?;
    if document.version != 1 {
        return Err(invalid());
    }
    if let Some(profile) = &document.device {
        let uuid = uuid::Uuid::parse_str(&profile.pair).map_err(|_| invalid())?;
        if uuid.simple().to_string() != profile.pair
            || uuid.get_version_num() != 4
            || uuid.get_variant() != uuid::Variant::RFC4122
            || profile.private == [0; 32] || profile.peer == [0; 32]
        {
            return Err(invalid());
        }
        network::parse(&profile.address.to_string(), test)?;
    }
    Ok(document.device)
}

fn check_path(path: &Path) -> io::Result<()> {
    if !path.is_absolute() {
        return Err(invalid());
    }
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0 => Ok(()),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        _ => Err(invalid()),
    }
}

pub(super) struct Vault {
    path: PathBuf,
    expected: Option<Vec<u8>>,
    corrupt: bool,
    pub(super) device: Option<Profile>,
}

impl Vault {
    pub(super) fn load(dir: PathBuf, test: bool) -> (Self, bool) {
        let path = dir.join(NAME);
        let observed = check_path(&path).and_then(|_| read_settings(&path));
        let readable = observed.is_ok();
        let expected = observed.unwrap_or(None);
        let result = expected.as_deref().map_or(Ok(None), |bytes| decode(bytes, test));
        let valid = readable && result.is_ok();
        let corrupt = readable && result.is_err();
        (Self { path, expected, corrupt, device: result.unwrap_or(None) }, valid)
    }

    pub(super) fn can_reset_corrupt(&self) -> bool {
        self.corrupt && check_path(&self.path).is_ok()
            && matches!(read_settings(&self.path), Ok(current) if current == self.expected)
    }

    pub(super) fn save(&mut self, device: Option<Profile>) -> io::Result<()> {
        check_path(&self.path)?;
        let document = Document { version: 1, device };
        let mut clear = serde_json::to_vec(&document).map_err(|_| invalid())?;
        let sealed = crypt(&clear, true);
        erase(&mut clear);
        let staged = stage_settings(&self.path, "lan-device", sealed?)?;
        replace_settings(&self.path, &mut self.expected, &staged).map_err(|_| invalid())?;
        self.device = document.device;
        self.corrupt = false;
        Ok(())
    }
}
