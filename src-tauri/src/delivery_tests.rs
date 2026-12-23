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
fn mixed_materials_copy_html_offsets_escaping_and_protected_plain_text() {
    use crate::host::materials::{Action, Delivery};
    let png = crate::png_clip::private_animation(2);
    let f = fixture(vec![png_wire(&png)]);
    let rt = &f.runtime;
    let Request::Preview { revision, collection_id, template_id, .. } =
        dynamic_request(rt, "{{@clipboard}}📌{{材料}} <&> {{材料}}", true) else { panic!() };
    let saved = rt.materials(LibraryRequest::Append {
        revision,
        collection_id: collection_id.clone(),
        clip_ids: vec!["1".into()],
    }).unwrap();
    let request = Delivery {
        op: Action::Share, revision: saved.revision.clone(), collection_id: collection_id.clone(),
        template_id: None, params: Params::new(),
        share_generation: Some(rt.shared.sharing.generation().to_string()),
    };
    assert!(rt.deliver(request.clone()).is_err());
    assert!(rt.share_status().is_none());
    let preview = rt.deliver(Delivery { op: Action::Preview, share_generation: None, ..request }).unwrap();
    assert!(preview.share_generation.is_none());
    assert!(preview.text.ends_with("[图片 1]"));
    let request = Request::Preview {
        revision: saved.revision, collection_id, template_id, params: Params::new(), read_clipboard: true,
    };
    let Response::Preview { ticket, text, .. } = rt.dynamic_with(request,
        || Ok("[图片 1]<script>&\"".into())).unwrap() else { panic!() };
    // A thumbnail can be decoding when the user accepts this preview.
    let thumbnail = rt.thumbnail_gate.lock().unwrap();
    rt.dynamic_with(Request::Copy { ticket: ticket.clone() }, || panic!()).unwrap();
    drop(thumbnail);
    assert!(rt.dynamic_with(Request::Copy { ticket }, || panic!()).is_err());
    let w = f.control.written.lock().unwrap();
    let formats: Vec<_> = w.transferred.iter().map(|(n,_)| n.as_str()).collect();
    assert_eq!(formats, [INTERNAL, HISTORY, CLOUD, "HTML Format", "CF_UNICODETEXT"]);
    assert_eq!(w.transferred[1].1, [0;4]);
    assert_eq!(w.transferred[2].1, [0;4]);
    assert_eq!(w.transferred[4].1, text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect::<Vec<_>>());
    let html = std::str::from_utf8(&w.transferred[3].1).unwrap();
    let number = |key: &str| html.lines().find_map(|line| line.strip_prefix(key)).unwrap().parse::<usize>().unwrap();
    assert_eq!(&html[number("EndHTML:")..], "\0");
    assert!(html[number("StartHTML:")..].starts_with("<html>"));
    let fragment = &html[number("StartFragment:")..number("EndFragment:")];
    assert!(fragment.starts_with("<div"));
    assert!(fragment.ends_with("</div>"));
    assert!(fragment.contains("[图片 1]&lt;script&gt;&amp;&quot;📌"));
    assert!(!fragment.contains("<script>"));
    crate::png_clip::check_delivered_animation(fragment, 2);
}

#[test]
fn mixed_materials_partial_copy_cannot_report_success_or_retry() {
    use crate::host::materials::{Action, Delivery};
    let f = fixture(vec![png_wire(&crate::png_clip::sample_png(1, 1))]);
    let rt = &f.runtime;
    let mut library = rt.materials(LibraryRequest::Load).unwrap();
    let collection_id = uuid::Uuid::new_v4().to_string();
    library.collections.push(Collection {
        id: collection_id.clone(),
        name: "图片".into(),
        items: vec![],
    });
    let saved = rt.materials(LibraryRequest::Save { library }).unwrap();
    let mixed = rt.materials(LibraryRequest::Append {
        revision: saved.revision,
        collection_id: collection_id.clone(),
        clip_ids: vec!["1".into()],
    }).unwrap();
    let request = Delivery {
        op: Action::Copy,
        revision: mixed.revision,
        share_generation: None,
        collection_id,
        template_id: None,
        params: Params::new(),
    };
    let gate = rt.material_gate.lock().unwrap();
    assert!(matches!(rt.deliver(request.clone()), Err(error) if error.code == ErrorCode::Busy));
    assert_eq!(f.control.written.lock().unwrap().calls, 0);
    drop(gate);
    // HTML has transferred. Reject SetClipboardData for the fallback.
    f.control.fail.store(12, Ordering::Release);
    assert!(matches!(rt.deliver(request), Err(error) if error.code == ErrorCode::Timeout));
    let written = f.control.written.lock().unwrap();
    assert_eq!(written.created, 1);
    assert_eq!(written.transferred.len(), 4);
    assert_eq!(written.transferred[3].0, "HTML Format");
    assert_eq!(written.closed, 1);
    assert_eq!(written.freed, 1);
    assert!(written.owned.is_empty());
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
            png: None,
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
    let Response::Preview { text, ticket, .. } = rt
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
