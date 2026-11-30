use super::*;
use crate::host_activation::{
    pipe_name, profile::Profile, start,
    tests::{FixtureProcess, primary, ready, test_root},
    Launch,
};

fn connected(profile: &Profile) -> (Client, Request) {
    let name = pipe_name(&profile.digest, session(std::process::id()).unwrap());
    let deadline = Deadline::after(BUDGET).unwrap();
    let client = Client::connect(&name, deadline).unwrap();
    let frame = read::<HELLO_LEN>(client.0.as_raw_handle(), deadline, &never_stopped).unwrap();
    assert_eq!(frame[0], VERSION);
    (client, Request { generation: frame[1..].try_into().unwrap(), id: new_id(), deadline })
}

#[test]
fn rejects_malformed_messages_and_matches_replies_on_real_pipes() {
    let root = test_root().join("profile");
    let owner = primary(&root);
    let profile = Profile::open(&root).unwrap();
    let (serviced, calls) = mpsc::channel();
    ready(&owner, move |_, reply| {
        serviced.send(()).unwrap();
        reply.send(WakeStatus::Activated).is_ok()
    });
    for case in ["version", "action", "generation", "short", "long"] {
        let (client, request) = connected(&profile);
        let raw = client.0.as_raw_handle();
        let mut frame = request.frame().to_vec();
        match case {
            "version" => frame[0] = VERSION + 1,
            "action" => frame[1] = ACTIVATE_MAIN + 1,
            "generation" => frame[2] ^= 1,
            "short" => { frame.pop(); }
            "long" => frame.extend([0; 200]),
            _ => unreachable!(),
        }
        write(raw, &frame).unwrap_or_else(|error| panic!("{case}: {error}"));
        assert!(read::<REPLY_LEN>(raw, Deadline::after(Duration::from_secs(1)).unwrap(), &never_stopped)
            .is_err_and(|error| error.kind() != io::ErrorKind::TimedOut), "{case} frame was not disconnected");
    }
    assert!(calls.try_recv().is_err(), "invalid frames reached UI");

    let jobs: Vec<_> = (0..5).map(|_| {
        let path = root.clone();
        thread::spawn(move || {
            let profile = Profile::open(&path).unwrap();
            let (client, request) = connected(&profile);
            let raw = client.0.as_raw_handle();
            write(raw, &request.frame()).unwrap();
            let reply = read::<REPLY_LEN>(raw, request.deadline, &never_stopped).unwrap();
            assert_eq!(request.result(reply).unwrap(), WakeStatus::Activated);
            for field in [0, 2, 18] {
                let mut mismatch = reply;
                mismatch[field] ^= 1;
                assert!(request.result(mismatch).is_err());
            }
            (request.generation, request.id)
        })
    }).collect();
    let identities: Vec<_> = jobs.into_iter().map(|job| job.join().unwrap()).collect();
    assert!(identities.iter().all(|&(generation, _)| generation == identities[0].0));
    let ids: std::collections::HashSet<_> = identities.iter().map(|&(_, id)| id).collect();
    assert_eq!(ids.len(), identities.len());
    assert_eq!(calls.try_iter().count(), identities.len());
}

#[test]
fn killed_incumbent_cannot_acknowledge_old_request_from_new_generation() {
    let root = test_root();
    let path = root.join("profile");
    let mut incumbent = FixtureProcess::start(&path, root.join("old"), None);
    assert_eq!(incumbent.result(), "primary");
    let profile = Profile::open(&path).unwrap();
    let (old_client, old_request) = connected(&profile);
    let old_pipe = old_client.0.as_raw_handle();
    write(old_pipe, &old_request.frame()).unwrap();
    assert_eq!(old_request.result(read(old_pipe, old_request.deadline, &never_stopped).unwrap()).unwrap(), WakeStatus::Starting);

    drop(incumbent);
    let replacement = primary(&path);
    ready(&replacement, |_, reply| reply.send(WakeStatus::Activated).is_ok());
    assert!(read::<REPLY_LEN>(old_pipe, old_request.deadline, &never_stopped)
        .is_err_and(|error| error.kind() != io::ErrorKind::TimedOut));
    let (fresh_client, fresh_request) = connected(&profile);
    assert_ne!(fresh_request.generation, old_request.generation);
    write(fresh_client.0.as_raw_handle(), &old_request.frame()).unwrap();
    assert!(read::<REPLY_LEN>(fresh_client.0.as_raw_handle(), fresh_request.deadline, &never_stopped)
        .is_err_and(|error| error.kind() != io::ErrorKind::TimedOut));
    assert!(matches!(start(&path, false, BUDGET).unwrap(), Launch::Activated));
}
