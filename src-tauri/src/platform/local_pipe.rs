//! Same-logon, message-mode Win32 pipe setup shared by local host channels.
use std::{
    io,
    mem::{size_of, size_of_val},
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::{HANDLE, INVALID_HANDLE_VALUE},
    Security::{
        AddAccessAllowedAce, EqualSid, GetTokenInformation, InitializeAcl, InitializeSecurityDescriptor,
        IsValidSid, SetSecurityDescriptorDacl, TokenLogonSid, ACL, ACL_REVISION, PSID,
        SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR, TOKEN_GROUPS, TOKEN_QUERY,
    },
    Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_GENERIC_READ, FILE_WRITE_ATTRIBUTES, FILE_WRITE_DATA,
        FILE_WRITE_EA, PIPE_ACCESS_DUPLEX,
    },
    System::{
        Pipes::{CreateNamedPipeW, PIPE_NOWAIT, PIPE_READMODE_MESSAGE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_MESSAGE},
        Threading::{GetCurrentProcess, OpenProcessToken},
    },
};

// Generic write includes FILE_CREATE_PIPE_INSTANCE. Grant only client I/O rights.
pub(crate) const CLIENT_ACCESS: u32 =
    FILE_GENERIC_READ | FILE_WRITE_DATA | FILE_WRITE_EA | FILE_WRITE_ATTRIBUTES;

pub(crate) fn create(name: &[u16], inbound: u32, outbound: u32) -> io::Result<OwnedHandle> {
    with_logon_sid(unsafe { GetCurrentProcess() }, |sid| {
        create_secured(name, inbound, outbound, sid)
    })
}

pub(crate) fn same_logon(process: HANDLE) -> io::Result<bool> {
    with_logon_sid(unsafe { GetCurrentProcess() }, |own| {
        with_logon_sid(process, |peer| Ok(unsafe { EqualSid(own, peer) } != 0))
    })
}

fn with_logon_sid<T>(process: HANDLE, use_sid: impl FnOnce(PSID) -> io::Result<T>) -> io::Result<T> {
    let mut raw_token = null_mut();
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut raw_token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let token = owned(raw_token)?;
    let mut groups = [0usize; 64];
    let mut needed = 0;
    if unsafe {
        GetTokenInformation(token.as_raw_handle(), TokenLogonSid, groups.as_mut_ptr().cast(),
            size_of_val(&groups) as u32, &mut needed)
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    // A logon SID is a single group.
    let groups = unsafe { &*groups.as_ptr().cast::<TOKEN_GROUPS>() };
    if groups.GroupCount != 1 || groups.Groups[0].Sid.is_null()
        || unsafe { IsValidSid(groups.Groups[0].Sid) } == 0
    {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, "invalid logon SID"));
    }
    use_sid(groups.Groups[0].Sid)
}

fn create_secured(name: &[u16], inbound: u32, outbound: u32, sid: PSID) -> io::Result<OwnedHandle> {
    let mut acl = [0u32; 32];
    let acl_size = size_of_val(&acl) as u32;
    let acl = acl.as_mut_ptr().cast::<ACL>();
    let mut descriptor = SECURITY_DESCRIPTOR::default();
    let descriptor = (&mut descriptor as *mut SECURITY_DESCRIPTOR).cast();
    if unsafe {
        InitializeAcl(acl, acl_size, ACL_REVISION) == 0
            || AddAccessAllowedAce(acl, ACL_REVISION, CLIENT_ACCESS, sid) == 0
            || InitializeSecurityDescriptor(descriptor, 1) == 0
            || SetSecurityDescriptorDacl(descriptor, 1, acl, 0) == 0
    } {
        return Err(io::Error::last_os_error());
    }
    let security = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    owned(unsafe {
        CreateNamedPipeW(name.as_ptr(), PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1, outbound, inbound, 0, &security)
    })
}

pub(crate) fn owned(handle: HANDLE) -> io::Result<OwnedHandle> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        Err(io::Error::last_os_error())
    } else {
        Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
    }
}
