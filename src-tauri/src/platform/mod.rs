pub mod windows;
pub mod hotkey;
pub mod auto_paste;
pub(crate) mod local_pipe;
#[cfg(all(test,feature="test-fixtures"))]
mod native_ime_tsf;
