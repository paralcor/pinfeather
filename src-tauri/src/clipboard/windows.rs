//! Win32 只读实现；系统 HGLOBAL 永不释放，所有复制都在一次剪贴板锁内。
use super::capture::{ClipboardApi,CaptureReason,Owner,MAX_FORMATS,EXCLUDE,HISTORY,CLOUD,IGNORE,INTERNAL};
use windows_sys::Win32::{Foundation::{GetLastError,SetLastError},System::{DataExchange::*,Memory::*}};

#[derive(Default)]
pub struct WindowsClipboard { opened: bool, registered:Option<RegisteredFormats> }

/// Runtime identifiers, not the spelling returned by an arbitrary producer.
pub struct RegisteredFormats(Vec<(u32,&'static str)>);
impl RegisteredFormats {
    pub fn id_for(&self,name:&str)->Option<u32>{self.0.iter().find(|(_,n)|*n==name).map(|(id,_)|*id)}
    pub fn register(mut register:impl FnMut(&str)->u32)->Result<Self,CaptureReason>{
        let mut formats=vec![(13, "CF_UNICODETEXT"), (8, "CF_DIB"), (17, "CF_DIBV5")];
        for name in ["HTML Format","PNG",EXCLUDE,HISTORY,CLOUD,IGNORE,INTERNAL] {
            let id=register(name);
            if !(0xc000..=0xffff).contains(&id)||formats.iter().any(|(key,_)|*key==id){return Err(CaptureReason::ReadFailed);}
            formats.push((id,name));
        }
        Ok(Self(formats))
    }
    pub fn canonical_name(&self, id: u32) -> Option<&'static str> {
        self.0
            .iter()
            .find(|(key, _)| *key == id)
            .map(|(_, name)| *name)
    }
}

pub struct WindowsWriter {formats:RegisteredFormats,opened:bool}
fn write_failed()->crate::contracts::ContractError{crate::contracts::ContractError::new(crate::contracts::ErrorCode::InjectionFailed,"clipboard write failed")}
impl WindowsWriter {
    pub fn new()->crate::contracts::ContractResult<Self>{
        let formats=RegisteredFormats::register(|name|{let wide:Vec<u16>=name.encode_utf16().chain([0]).collect();unsafe{RegisterClipboardFormatW(wide.as_ptr())}}).map_err(|_|write_failed())?;
        Ok(Self{formats,opened:false})
    }
}
impl Drop for WindowsWriter {fn drop(&mut self){if self.opened{unsafe{CloseClipboard();}}}}
fn check_open_receipt(expected:&crate::auto_paste::Receipt,mut identity:impl FnMut()->(usize,u32),marker:impl FnOnce()->crate::contracts::ContractResult<[u8;28]>)->crate::auto_paste::ReceiptCheck {
    use crate::auto_paste::ReceiptCheck;
    if expected.owner==0||expected.sequence==0{return ReceiptCheck::Unknown;}
    let before=identity();
    if before.0==0||before.1==0{return ReceiptCheck::Unknown;}
    if before!=(expected.owner,expected.sequence){return ReceiptCheck::Changed;}
    let Ok(marker)=marker() else{return ReceiptCheck::Unknown;};
    let after=identity();
    if after.0==0||after.1==0{return ReceiptCheck::Unknown;}
    if before!=after||marker!=expected.marker{return ReceiptCheck::Changed;}
    ReceiptCheck::Match
}
pub(crate) fn receipt_unavailable()->crate::contracts::ContractError{crate::contracts::ContractError::new(crate::contracts::ErrorCode::InjectionFailed,"clipboard identity unavailable")}
fn receipt_checked(check:crate::auto_paste::ReceiptCheck)->crate::contracts::ContractResult<()>{
    use crate::{auto_paste::ReceiptCheck,contracts::{ContractError,ErrorCode}};
    match check{ReceiptCheck::Match=>Ok(()),ReceiptCheck::Changed=>Err(ContractError::new(ErrorCode::ClipboardChanged,"clipboard identity changed")),ReceiptCheck::Unknown=>Err(receipt_unavailable())}
}
pub(crate) fn confirm_open_write(expected:&crate::auto_paste::Receipt,mut identity:impl FnMut()->(usize,u32),marker:impl FnOnce()->crate::contracts::ContractResult<[u8;28]>,text:impl FnOnce()->crate::auto_paste::ReceiptCheck)->crate::contracts::ContractResult<crate::auto_paste::Receipt>{
    receipt_checked(check_open_receipt(expected,&mut identity,marker))?;
    // A marker match alone does not establish that the stored body is unchanged.
    receipt_checked(text())?;
    let after=identity();
    if after.0==0||after.1==0{return Err(receipt_unavailable());}
    if after!=(expected.owner,expected.sequence){return Err(crate::contracts::ContractError::new(crate::contracts::ErrorCode::ClipboardChanged,"clipboard identity changed"));}
    Ok(expected.clone())
}
pub(crate) fn compare_written_bytes(expected:&[u8],size:usize,mut read:impl FnMut(usize,&mut[u8])->bool)->crate::auto_paste::ReceiptCheck{
    use crate::auto_paste::ReceiptCheck;
    if expected.is_empty()||size==0||size>crate::contracts::MAX_TEXT_FORMAT_BYTES{return ReceiptCheck::Unknown;}
    if size<expected.len(){return ReceiptCheck::Changed;}
    let mut buffer=[0u8;16*1024];let mut offset=0;
    while offset<size{
        let count=buffer.len().min(size-offset);let chunk=&mut buffer[..count];
        if !read(offset,chunk){return ReceiptCheck::Unknown;}
        if chunk.iter().enumerate().any(|(i,b)|*b!=expected.get(offset+i).copied().unwrap_or(0)){return ReceiptCheck::Changed;}
        offset+=count;
    }
    ReceiptCheck::Match
}
fn written_text_matches(expected:&[u8])->crate::auto_paste::ReceiptCheck{
    use crate::auto_paste::ReceiptCheck;
    use windows_sys::Win32::System::{Diagnostics::Debug::ReadProcessMemory,Threading::GetCurrentProcess};
    let handle=unsafe{GetClipboardData(13)};if handle.is_null(){return ReceiptCheck::Unknown;}
    let size=unsafe{GlobalSize(handle)};
    if size==0||size>crate::contracts::MAX_TEXT_FORMAT_BYTES{return ReceiptCheck::Unknown;}
    if size<expected.len(){return ReceiptCheck::Changed;}
    let pointer=unsafe{GlobalLock(handle)};if pointer.is_null(){return ReceiptCheck::Unknown;}
    let checked=compare_written_bytes(expected,size,|offset,chunk|{
        let Some(address)=(pointer as usize).checked_add(offset)else{return false;};let mut copied=0;
        unsafe{ReadProcessMemory(GetCurrentProcess(),address as _,chunk.as_mut_ptr() as _,chunk.len(),&mut copied)!=0&&copied==chunk.len()}
    });
    unsafe{SetLastError(0);if GlobalUnlock(handle)==0&&GetLastError()!=0{return ReceiptCheck::Unknown;}}
    checked
}
fn read_internal_marker(id:u32)->crate::contracts::ContractResult<[u8;28]> {
    let failed=receipt_unavailable;
    let handle=unsafe{GetClipboardData(id)};if handle.is_null(){return Err(failed());}
    let size=unsafe{GlobalSize(handle)};if !(28..=256).contains(&size){return Err(failed());}
    let pointer=unsafe{GlobalLock(handle)};if pointer.is_null(){return Err(failed());}
    let mut marker=[0u8;28];unsafe{std::ptr::copy_nonoverlapping(pointer as *const u8,marker.as_mut_ptr(),28);GlobalUnlock(handle);}
    Ok(marker)
}
impl super::origin::WriteApi for WindowsWriter {
    fn open(&mut self,owner:usize)->crate::contracts::ContractResult<()>{if owner==0||self.opened||unsafe{OpenClipboard(owner as _)}==0{return Err(write_failed());}self.opened=true;Ok(())}
    fn empty(&mut self)->crate::contracts::ContractResult<()>{if !self.opened||unsafe{EmptyClipboard()}==0{Err(write_failed())}else{Ok(())}}
    fn allocate(&mut self,bytes:&[u8])->crate::contracts::ContractResult<usize>{unsafe{
        let handle=GlobalAlloc(GMEM_MOVEABLE|GMEM_ZEROINIT,bytes.len());if handle.is_null(){return Err(write_failed());}
        let ptr=GlobalLock(handle);if ptr.is_null(){windows_sys::Win32::Foundation::GlobalFree(handle);return Err(write_failed());}
        std::ptr::copy_nonoverlapping(bytes.as_ptr(),ptr as *mut u8,bytes.len());GlobalUnlock(handle);Ok(handle as usize)
    }}
    fn set(&mut self,name:&str,handle:usize)->crate::contracts::ContractResult<()>{let id=self.formats.id_for(name).ok_or_else(write_failed)?;if !self.opened||unsafe{SetClipboardData(id,handle as _)}.is_null(){Err(write_failed())}else{Ok(())}}
    fn free(&mut self,handle:usize){unsafe{windows_sys::Win32::Foundation::GlobalFree(handle as _);}}
    fn close(&mut self)->crate::contracts::ContractResult<()>{if self.opened{if unsafe{CloseClipboard()}==0{return Err(write_failed());}self.opened=false;}Ok(())}
    fn sequence(&mut self)->u32{unsafe{GetClipboardSequenceNumber()}}
    fn current_owner(&mut self)->usize{(unsafe{GetClipboardOwner()}) as usize}
    fn attest_write(&mut self,pending:&super::origin::PendingWrite,sequence:u32,text:&[u8])->crate::contracts::ContractResult<crate::auto_paste::Receipt>{
        if !self.opened{return Err(receipt_unavailable());}
        let id=self.formats.id_for(INTERNAL).ok_or_else(receipt_unavailable)?;
        let expected=crate::auto_paste::Receipt{operation:pending.operation,owner:pending.owner,sequence,marker:pending.marker};
        confirm_open_write(&expected,||unsafe{(GetClipboardOwner() as usize,GetClipboardSequenceNumber())},||read_internal_marker(id),||written_text_matches(text))
    }
    fn check_receipt(&mut self,expected:&crate::auto_paste::Receipt)->crate::auto_paste::ReceiptCheck {
        if !self.opened{return crate::auto_paste::ReceiptCheck::Unknown;}
        let Some(id)=self.formats.id_for(INTERNAL)else{return crate::auto_paste::ReceiptCheck::Unknown;};
        check_open_receipt(expected,||unsafe{(GetClipboardOwner() as usize,GetClipboardSequenceNumber())},||read_internal_marker(id))
    }
    fn stamp(&mut self)->crate::contracts::ContractResult<crate::auto_paste::Receipt>{
        use crate::{auto_paste::Receipt,contracts::{ContractError,ErrorCode}};
        let failed=receipt_unavailable;
        if !self.opened{return Err(failed());}
        let before=unsafe{GetClipboardSequenceNumber()};let owner=unsafe{GetClipboardOwner()} as usize;
        if before==0||owner==0{return Err(failed());}
        let id=self.formats.id_for(INTERNAL).ok_or_else(failed)?;
        let marker=read_internal_marker(id)?;
        let after=unsafe{GetClipboardSequenceNumber()};let after_owner=unsafe{GetClipboardOwner()} as usize;
        if after==0||after_owner==0{return Err(failed());}
        if after!=before||after_owner!=owner{return Err(ContractError::new(ErrorCode::ClipboardChanged,"clipboard identity changed"));}
        Ok(Receipt{operation:u64::from_le_bytes(marker[20..28].try_into().unwrap()),owner,sequence:before,marker})
    }
}

#[cfg(test)]
mod auto_paste_receipt_tests {
    use super::*;
    use crate::auto_paste::{Receipt,ReceiptCheck};
    fn receipt()->Receipt{Receipt{operation:1,owner:9,sequence:10,marker:[1;28]}}
    fn compare(expected:&[u8],actual:&[u8])->ReceiptCheck{compare_written_bytes(expected,actual.len(),|offset,out|{out.copy_from_slice(&actual[offset..offset+out.len()]);true})}
    #[test]fn auto_paste_completion_compares_full_raw_payload_and_zero_padding(){
        let raw=[65,0,0,0,90,0];
        assert_eq!(compare(&raw,&raw),ReceiptCheck::Match);
        assert_eq!(compare(&raw,&[65,0,0,0,90,0,0,0,0,0]),ReceiptCheck::Match);
        assert_eq!(compare(&raw,&[65,0,0,0,89,0]),ReceiptCheck::Changed);
        assert_eq!(compare(&raw,&[65,0,0,0,90,0,0,1]),ReceiptCheck::Changed);
        assert_eq!(compare(&raw,&[65,0]),ReceiptCheck::Changed);
        assert_eq!(compare_written_bytes(&raw,0,|_,_|panic!("zero extent must not be read")),ReceiptCheck::Unknown);
        assert_eq!(compare_written_bytes(&raw,crate::contracts::MAX_TEXT_FORMAT_BYTES+1,|_,_|panic!("oversized extent must not be read")),ReceiptCheck::Unknown);
        assert_eq!(compare_written_bytes(&raw,raw.len(),|_,_|false),ReceiptCheck::Unknown);
        let large=vec![65u8;32*1024+3];assert_eq!(compare(&large,&large),ReceiptCheck::Match);
    }
    #[test]fn auto_paste_completion_never_reads_body_before_proving_origin(){
        let expected=receipt();
        assert!(confirm_open_write(&expected,||(8,10),||panic!("foreign marker read"),||panic!("foreign body read")).is_err());
        assert!(confirm_open_write(&expected,||(9,10),||Ok([2;28]),||panic!("unproved body read")).is_err());
        let mut calls=0;
        assert!(confirm_open_write(&expected,||{calls+=1;(9,if calls==1{10}else{11})},||Ok([1;28]),||panic!("changed marker snapshot must stop before body")).is_err());
    }
    #[test]fn auto_paste_completion_preserves_unknown_and_rejects_read_drift(){
        let expected=receipt();
        assert_eq!(confirm_open_write(&expected,||(9,10),||Ok([1;28]),||ReceiptCheck::Match).unwrap(),expected);
        assert_eq!(confirm_open_write(&expected,||(9,10),||Ok([1;28]),||ReceiptCheck::Unknown).unwrap_err().code,crate::contracts::ErrorCode::InjectionFailed);
        assert_eq!(confirm_open_write(&expected,||(9,10),||Ok([1;28]),||ReceiptCheck::Changed).unwrap_err().code,crate::contracts::ErrorCode::ClipboardChanged);
        let mut calls=0;
        assert_eq!(confirm_open_write(&expected,||{calls+=1;(9,if calls<3{10}else{11})},||Ok([1;28]),||ReceiptCheck::Match).unwrap_err().code,crate::contracts::ErrorCode::ClipboardChanged);
    }
    #[test]fn auto_paste_receipt_rejects_external_identity_without_reading_marker(){
        for (owner,sequence,result) in [(8,10,ReceiptCheck::Changed),(9,11,ReceiptCheck::Changed),(0,10,ReceiptCheck::Unknown),(9,0,ReceiptCheck::Unknown)] {
            assert_eq!(check_open_receipt(&receipt(),||(owner,sequence),||panic!("must not read external marker")),result);
        }
    }
    #[test]fn auto_paste_receipt_keeps_unknown_and_confirmed_change_distinct(){
        let expected=receipt();
        assert_eq!(check_open_receipt(&expected,||(9,10),||Ok([1;28])),ReceiptCheck::Match);
        assert_eq!(check_open_receipt(&expected,||(9,10),||Ok([2;28])),ReceiptCheck::Changed);
        assert_eq!(check_open_receipt(&expected,||(9,10),||Err(write_failed())),ReceiptCheck::Unknown);
        let mut calls=0;
        assert_eq!(check_open_receipt(&expected,||{calls+=1;(9,if calls==1{10}else{11})},||Ok([1;28])),ReceiptCheck::Changed);
    }
}

impl Drop for WindowsClipboard {
    fn drop(&mut self) {if self.opened {unsafe {CloseClipboard();}}}
}

impl WindowsClipboard {
    /// Source preflight only. Never open the clipboard or request a rendering here.
    pub(crate) fn current_owner() -> Owner {
        let owner = Self::query_owner();
        if owner.known() && owner == Self::query_owner() {
            owner
        } else {
            Owner::default()
        }
    }

    fn query_owner() -> Owner {
        use windows_sys::Win32::{Foundation::CloseHandle,System::Threading::{OpenProcess,QueryFullProcessImageNameW,PROCESS_QUERY_LIMITED_INFORMATION},UI::WindowsAndMessaging::GetWindowThreadProcessId};
        unsafe {
            let hwnd=GetClipboardOwner();if hwnd.is_null(){return Owner::default();}
            let mut pid=0;GetWindowThreadProcessId(hwnd,&mut pid);
            let mut result=Owner{hwnd:Some((hwnd as usize).to_string()),pid:if pid==0{None}else{Some(pid)},process:None};
            if pid!=0 {
                let process=OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION,0,pid);
                if !process.is_null(){
                    let mut path=vec![0u16;1025];let mut len=path.len() as u32;
                    if QueryFullProcessImageNameW(process,0,path.as_mut_ptr(),&mut len)!=0 && len<=1024 {
                        result.process=String::from_utf16(&path[..len as usize]).ok();
                    }
                    CloseHandle(process);
                }
            }
            let mut after_pid=0;
            GetWindowThreadProcessId(hwnd,&mut after_pid);
            if GetClipboardOwner()!=hwnd || after_pid!=pid {return Owner::default();}
            result
        }
    }
}

impl ClipboardApi for WindowsClipboard {
    fn sequence(&mut self)->u32 {unsafe {GetClipboardSequenceNumber()}}
    fn open(&mut self)->bool {
        if self.opened {return false;}
        self.opened=unsafe {OpenClipboard(std::ptr::null_mut())!=0};self.opened
    }
    fn close(&mut self)->Result<(),CaptureReason>{
        if self.opened {
            if unsafe{CloseClipboard()}==0 {return Err(CaptureReason::CloseFailed);}
            self.opened=false;
        }
        Ok(())
    }
    fn owner(&mut self) -> Owner {
        if !self.opened {
            return Owner::default();
        }
        Self::query_owner()
    }
    fn formats(&mut self)->Result<Vec<(u32,String)>,CaptureReason>{
        if !self.opened{return Err(CaptureReason::ReadFailed);}
        if self.registered.is_none(){
            self.registered=Some(RegisteredFormats::register(|name|{let wide:Vec<u16>=name.encode_utf16().chain([0]).collect();unsafe{RegisterClipboardFormatW(wide.as_ptr())}})?);
        }
        let mut result=Vec::new();let mut id=0;
        loop {
            unsafe {SetLastError(0);id=EnumClipboardFormats(id);}
            if id==0 {if unsafe{GetLastError()}!=0{return Err(CaptureReason::ReadFailed);}break;}
            if result.len()>=MAX_FORMATS{return Err(CaptureReason::ReadFailed);}
            let name=if let Some(name)=self.registered.as_ref().unwrap().canonical_name(id) {name.into()}else if id>=0xc000 {
                let mut name=[0u16;257];let len=unsafe{GetClipboardFormatNameW(id,name.as_mut_ptr(),name.len() as i32)};
                if len<=0 || len>256{return Err(CaptureReason::ReadFailed);}
                let name=String::from_utf16(&name[..len as usize]).map_err(|_|CaptureReason::ReadFailed)?;
                if matches!(name.as_str(), "CF_UNICODETEXT" | "CF_DIB" | "CF_DIBV5" | "win32:8" | "win32:17") {
                    format!("registered:{name}")
                } else { name }
            }else{format!("win32:{id}")};
            result.push((id,name));
        }
        Ok(result)
    }
    fn read(&mut self,id:u32,limit:usize)->Result<Vec<u8>,CaptureReason>{
        if !self.opened{return Err(CaptureReason::ReadFailed);}
        unsafe {
            let handle=GetClipboardData(id);if handle.is_null(){return Err(CaptureReason::ReadFailed);}
            let size=GlobalSize(handle);
            if size>limit {return Err(CaptureReason::InvalidPayload);}
            // A zero-sized HGLOBAL can also be a failed/invalid handle.
            if size==0 {return Err(CaptureReason::ReadFailed);}
            let ptr=GlobalLock(handle);if ptr.is_null(){return Err(CaptureReason::ReadFailed);}
            let bytes = std::slice::from_raw_parts(ptr as *const u8, size);
            let data = if matches!(id, 8 | 17) {
                crate::png_clip::dib::copy_packed(bytes, id == 17)
                    .ok_or(CaptureReason::InvalidPayload)
            } else {
                Ok(bytes.to_vec())
            };
            GlobalUnlock(handle);
            data
        }
    }
}
