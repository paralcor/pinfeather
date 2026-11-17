fn main() {
    // Use the installed Windows SDK's typed UIA COM declarations, with no new crate.
    println!("cargo:rerun-if-changed=src/platform/auto_paste_uia.cpp");
    let out=std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let source=std::env::current_dir().unwrap().join("src/platform/auto_paste_uia.cpp");
    let vswhere=std::path::Path::new(r"C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe");
    let found=std::process::Command::new(vswhere).args(["-latest","-products","*","-requires","Microsoft.VisualStudio.Component.VC.Tools.x86.x64","-property","installationPath"]).output().expect("installed MSVC discovery");
    assert!(found.status.success(),"MSVC discovery failed");
    let install=String::from_utf8(found.stdout).unwrap();
    let vcvars=std::path::Path::new(install.trim()).join("VC/Auxiliary/Build/vcvars64.bat");
    let test_define=if std::env::var_os("CARGO_FEATURE_TEST_FIXTURES").is_some(){" /DPF_TEST_FIXTURES"}else{""};
    let command=format!("\"{}\" >nul && cl.exe /nologo /c /EHsc /std:c++17 /MT /O2{test_define} \"{}\" /Fo\"{}\" && lib.exe /nologo /OUT:\"{}\" \"{}\"",vcvars.display(),source.display(),out.join("auto_paste_uia.obj").display(),out.join("auto_paste_uia.lib").display(),out.join("auto_paste_uia.obj").display());
    use std::os::windows::process::CommandExt;
    assert!(std::process::Command::new("cmd.exe").raw_arg(format!("/d /s /c \"{command}\"")).status().expect("UIA shim compiler").success(),"UIA shim build failed");
    println!("cargo:rerun-if-changed=src/platform/focus_evidence_uia.cpp");
    let focus=std::env::current_dir().unwrap().join("src/platform/focus_evidence_uia.cpp");
    let command=format!("\"{}\" >nul && cl.exe /nologo /c /EHsc /std:c++17 /MT /O2{test_define} \"{}\" /Fo\"{}\" && lib.exe /nologo /OUT:\"{}\" \"{}\"",vcvars.display(),focus.display(),out.join("focus_evidence_uia.obj").display(),out.join("focus_evidence_uia.lib").display(),out.join("focus_evidence_uia.obj").display());
    assert!(std::process::Command::new("cmd.exe").raw_arg(format!("/d /s /c \"{command}\"")).status().expect("focus adapter compiler").success(),"focus adapter build failed");
    if std::env::var_os("CARGO_FEATURE_TEST_FIXTURES").is_some(){
        println!("cargo:rerun-if-changed=src/focus_evidence/eof_fixture.cpp");
        let fixture=std::env::current_dir().unwrap().join("src/focus_evidence/eof_fixture.cpp");
        let executable=out.join("focus_eof_fixture.exe");
        let command=format!("\"{}\" >nul && cl.exe /nologo /GS- /O2 /MT \"{}\" /Fo\"{}\" /Fe\"{}\" /link /NODEFAULTLIB /ENTRY:fixture_entry /SUBSYSTEM:CONSOLE kernel32.lib",vcvars.display(),fixture.display(),out.join("focus_eof_fixture.obj").display(),executable.display());
        assert!(std::process::Command::new("cmd.exe").creation_flags(0x08000000).raw_arg(format!("/d /s /c \"{command}\"")).status().expect("EOF fixture compiler").success(),"EOF fixture build failed");
        println!("cargo:rustc-env=PINFEATHER_EOF_FIXTURE={}",executable.display());
        for name in ["native_ime_tsf","native_ime_tsf_tests","native_ime_runtime","native_ime_runtime_tests","native_ime_entry"] {
            let path=std::env::current_dir().unwrap().join(format!("src/platform/{name}.cpp"));
            println!("cargo:rerun-if-changed={}",path.display());
            let command=format!("\"{}\" >nul && cl.exe /nologo /c /EHsc /std:c++17 /MT /O2 /DPF_TEST_FIXTURES \"{}\" /Fo\"{}\"",vcvars.display(),path.display(),out.join(format!("{name}.obj")).display());
            let compiled=std::process::Command::new("cmd.exe").creation_flags(0x08000000).raw_arg(format!("/d /s /c \"{command}\"")).output().expect("TSF core test compiler");
            assert!(compiled.status.success(),"TSF core test build failed: {} {}",String::from_utf8_lossy(&compiled.stdout),String::from_utf8_lossy(&compiled.stderr));
        }
        println!("cargo:rerun-if-changed=src/platform/native_ime_tsf.h");
        println!("cargo:rerun-if-changed=src/platform/native_ime_runtime.h");
        let command=format!("\"{}\" >nul && lib.exe /nologo /OUT:\"{}\" \"{}\" \"{}\" \"{}\" \"{}\" \"{}\"",vcvars.display(),out.join("native_ime_tsf_tests.lib").display(),out.join("native_ime_tsf.obj").display(),out.join("native_ime_tsf_tests.obj").display(),out.join("native_ime_runtime.obj").display(),out.join("native_ime_runtime_tests.obj").display(),out.join("native_ime_entry.obj").display());
        assert!(std::process::Command::new("cmd.exe").creation_flags(0x08000000).raw_arg(format!("/d /s /c \"{command}\"")).status().expect("TSF core test archive").success(),"TSF core test archive failed");
        println!("cargo:rustc-link-lib=static=native_ime_tsf_tests");
        println!("cargo:rustc-link-lib=bcrypt");
    }
    if std::env::var_os("CARGO_FEATURE_TEST_FIXTURES").is_none(){
        for name in ["native_ime_tsf","native_ime_runtime","native_ime_entry"] {
            let path=std::env::current_dir().unwrap().join(format!("src/platform/{name}.cpp"));
            println!("cargo:rerun-if-changed={}",path.display());
            let command=format!("\"{}\" >nul && cl.exe /nologo /c /EHsc /std:c++17 /MT /O2 \"{}\" /Fo\"{}\"",vcvars.display(),path.display(),out.join(format!("{name}.obj")).display());
            let result=std::process::Command::new("cmd.exe").creation_flags(0x08000000).raw_arg(format!("/d /s /c \"{command}\"")).output().expect("native IME static compiler");
            assert!(result.status.success(),"native IME static build failed: {} {}",String::from_utf8_lossy(&result.stdout),String::from_utf8_lossy(&result.stderr));
        }
        println!("cargo:rerun-if-changed=src/platform/native_ime_tsf.h");
        println!("cargo:rerun-if-changed=src/platform/native_ime_runtime.h");
        let command=format!("\"{}\" >nul && lib.exe /nologo /OUT:\"{}\" \"{}\" \"{}\" \"{}\"",vcvars.display(),out.join("native_ime_runtime.lib").display(),out.join("native_ime_tsf.obj").display(),out.join("native_ime_runtime.obj").display(),out.join("native_ime_entry.obj").display());
        assert!(std::process::Command::new("cmd.exe").creation_flags(0x08000000).raw_arg(format!("/d /s /c \"{command}\"")).status().expect("native IME static archive").success());
        println!("cargo:rustc-link-lib=static=native_ime_runtime");println!("cargo:rustc-link-lib=bcrypt");
    }
    println!("cargo:rustc-link-lib=static=focus_evidence_uia");
    println!("cargo:rustc-link-search=native={}",out.display());
    println!("cargo:rustc-link-lib=static=auto_paste_uia");
    for name in ["ole32","oleaut32","oleacc","uiautomationcore","user32","advapi32"] {println!("cargo:rustc-link-lib={name}");}
    tauri_build::build()
}
