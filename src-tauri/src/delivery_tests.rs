//! Exercise the real storage and write queues using the fixture's mock Win32 writer.
use super::*;
use crate::clean_text::Rule;
use crate::host::{
    cleaning::{Action as CleanAction, Request as Clean},
    dynamic::{Request, Response},
};
use crate::render::Params;
use crate::store::library::{Collection, Item, LibraryRequest, Template};
use serde_json::json;

fn clean(op: CleanAction) -> Clean {
    Clean {
        op,
        clip_id: "1".into(),
        rules: vec![Rule::Trim, Rule::TabsToSpaces],
    }
}

#[test]
fn clean_copy_consumes_the_same_preview_without_editing_or_replaying_history() {
    let f = fixture(vec![text(" \ta\tb 📌  ")]);
    let rt = &f.runtime;
    assert!(rt.clean(clean(CleanAction::Copy)).is_err());
    assert_eq!(rt.clean(clean(CleanAction::Preview)).unwrap(), "a    b 📌");
    assert_eq!(f.control.written.lock().unwrap().calls, 0);
    assert_eq!(rt.clean(clean(CleanAction::Copy)).unwrap(), "a    b 📌");
    assert!(rt.clean(clean(CleanAction::Copy)).is_err());
    let w = f.control.written.lock().unwrap();
    let bytes = &w
        .transferred
        .iter()
        .find(|(name, _)| name == "CF_UNICODETEXT")
        .unwrap()
        .1;
    assert_eq!(
        bytes,
        &"a    b 📌"
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>()
    );
    assert_eq!(w.emptied, 1);
    drop(w);
    assert_eq!(
        rt.list(parse_list_clips_request(&json!({"request_id":"q","query":""})).unwrap())
            .unwrap()
            .summaries[0]
            .preview,
        " \ta\tb 📌  "
    );
}

fn dynamic_request(rt: &HostRuntime, body: &str, read_clipboard: bool) -> Request {
    let mut library = rt.materials(LibraryRequest::Load).unwrap();
    let id = || uuid::Uuid::new_v4().to_string();
    let collection_id = id();
    let template_id = id();
    library.collections.push(Collection {
        id: collection_id.clone(),
        name: "示例".into(),
        items: vec![Item {
            id: id(),
            text: "原文 {{@clipboard}}".into(),
        }],
    });
    library.templates.push(Template {
        id: template_id.clone(),
        name: "动态".into(),
        body: body.into(),
    });
    let library = rt.materials(LibraryRequest::Save { library }).unwrap();
    Request::Preview {
        revision: library.revision,
        collection_id,
        template_id,
        params: Params::new(),
        read_clipboard,
    }
}

#[test]
fn clipboard_is_read_once_with_consent_and_the_exact_preview_is_copied_once() {
    let f = fixture(vec![text("unrelated history")]);
    let rt = &f.runtime;
    let request = dynamic_request(
        rt,
        "{{@date}} {{@time}} {{材料}}:{{@clipboard}}/{{@clipboard}}",
        true,
    );
    let mut reads = 0;
    let Response::Preview { text, ticket } = rt
        .dynamic_with(request, || {
            reads += 1;
            Ok("值 {{@date}}".into())
        })
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(reads, 1);
    assert!(text.ends_with(" 原文 {{@clipboard}}:值 {{@date}}/值 {{@date}}"));
    assert_eq!(f.control.written.lock().unwrap().calls, 0);
    assert_eq!(rt.status().history.items, 1);
    let loaded = rt.materials(LibraryRequest::Load).unwrap();
    assert!(!serde_json::to_string(&loaded)
        .unwrap()
        .contains("值 {{@date}}"));
    assert!(rt
        .dynamic_with(
            Request::Copy {
                ticket: ticket.clone()
            },
            || panic!("must use frozen values")
        )
        .is_ok());
    assert!(rt
        .dynamic_with(Request::Copy { ticket }, || panic!())
        .is_err());
    let w = f.control.written.lock().unwrap();
    let bytes = &w
        .transferred
        .iter()
        .find(|(name, _)| name == "CF_UNICODETEXT")
        .unwrap()
        .1;
    assert_eq!(
        bytes,
        &text
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>()
    );
    assert_eq!(w.emptied, 1);
}

#[test]
fn ordinary_templates_invalid_params_and_unconsented_reads_never_consult_clipboard() {
    let f = fixture(vec![text("test")]);
    let rt = &f.runtime;
    for (body, consent) in [
        ("{{@clipboard}}{{材料}}", false),
        ("{{clipboard}}{{材料}}", true),
        ("{{@date}}{{材料}}", true),
        ("{{@clipboard}}{{材料}}{{missing}}", true),
    ] {
        let request = dynamic_request(rt, body, consent);
        assert!(rt
            .dynamic_with(request, || panic!("no read allowed"))
            .is_err());
    }
    assert_eq!(f.control.written.lock().unwrap().calls, 0);
}

#[test]
fn discard_expiry_and_library_changes_revoke_preview_authority() {
    let f = fixture(vec![text("fixture")]);
    let rt = &f.runtime;
    for event in ["discard", "expired", "save", "new_preview"] {
        let req = dynamic_request(rt, "{{@time}} {{材料}}", false);
        let Response::Preview { ticket, .. } = rt.dynamic_with(req.clone(), || panic!()).unwrap()
        else {
            panic!()
        };
        match event {
            "discard" => {
                rt.dynamic_with(
                    Request::Discard {
                        ticket: ticket.clone(),
                    },
                    || panic!(),
                )
                .unwrap();
            }
            "expired" => rt
                .shared
                .dynamic
                .expire(Instant::now() + Duration::from_secs(121)),
            "save" => {
                let library = rt.materials(LibraryRequest::Load).unwrap();
                rt.materials(LibraryRequest::Save { library }).unwrap();
            }
            _ => {
                rt.dynamic_with(req, || panic!()).unwrap();
            }
        }
        assert!(rt
            .dynamic_with(Request::Copy { ticket }, || panic!())
            .is_err());
    }
    assert_eq!(f.control.written.lock().unwrap().calls, 0);
}

#[test]
fn pause_at_open_cancels_a_dynamic_write_before_the_clipboard_is_emptied() {
    let f = fixture(vec![text("history")]);
    f.runtime.set_enabled(true).unwrap();
    let req = dynamic_request(&f.runtime, "{{材料}} {{@clipboard}}", true);
    let Response::Preview { ticket, .. } =
        f.runtime.dynamic_with(req, || Ok("secret".into())).unwrap()
    else {
        panic!()
    };
    let rt = f.runtime.clone();
    f.control.block.store(1, Ordering::Release);
    let writer = std::thread::spawn(move || {
        rt.dynamic_with(Request::Copy { ticket }, || panic!("must not reread"))
            .map(|_| ())
    });
    f.entered.recv_timeout(Duration::from_secs(2)).unwrap();
    f.runtime.set_enabled(false).unwrap();
    f.release.send(()).unwrap();
    let result = writer.join().unwrap();
    let w = f.control.written.lock().unwrap();
    assert_eq!(w.emptied, 0);
    assert!(w.transferred.is_empty());
    assert!(result.is_err());
}

#[test]
fn generated_copy_cannot_outlive_its_preview_while_open_is_blocked() {
    let f = fixture(vec![text("history")]);
    f.control.block.store(1, Ordering::Release);
    let deadline = Instant::now() + Duration::from_secs(1);
    let rt = f.runtime.clone();
    let writer = std::thread::spawn(move || rt.copy_before("expired", Some(deadline), None));
    f.entered.recv_timeout(Duration::from_secs(2)).unwrap();
    let (_tx, rx) = mpsc::sync_channel::<()>(1);
    assert!(matches!(
        rx.recv_timeout(deadline.saturating_duration_since(Instant::now())),
        Err(mpsc::RecvTimeoutError::Timeout)
    ));
    f.release.send(()).unwrap();
    assert_eq!(
        writer.join().unwrap().unwrap_err().code,
        ErrorCode::TargetChanged
    );
    let w = f.control.written.lock().unwrap();
    assert_eq!(w.emptied, 0);
    assert_eq!(w.closed, 1);
    assert!(w.transferred.is_empty());
}

#[test]
fn no_raw_text_scripts_or_export_paths_are_accepted() {
    for input in [
        json!({"op":"preview","clip_id":"1","rules":["plain_text"],"text":"raw"}),
        json!({"op":"copy","clip_id":"1","rules":["eval"]}),
        json!({"op":"copy","clip_id":"1","rules":[],"path":"C:"}),
    ] {
        assert!(serde_json::from_value::<Clean>(input).is_err());
    }
    for input in [
        json!({"op":"share","ticket":"1"}),
        json!({"op":"copy","ticket":"id","text":"x"}),
        json!({"op":"export","ticket":"id","path":"elsewhere"}),
    ] {
        assert!(serde_json::from_value::<Request>(input).is_err());
    }
}
