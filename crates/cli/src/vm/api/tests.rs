use super::*;
use std::fs;

#[test]
fn source_stays_under_the_configured_root() {
    let root = Path::new("/projects");
    for invalid in [
        "",
        "..",
        "./../x",
        "x/../../outside",
        "/tmp/project",
        "child\0bad",
    ] {
        assert!(source(root, Path::new(invalid)).is_err());
    }
    assert_eq!(
        source(root, Path::new("org/name")).unwrap(),
        root.join("org/name")
    );
}

#[test]
fn explicit_execution_is_bounded() {
    for (id, tool, timeout) in [
        (0, Tool::Test, 1),
        (1, Tool::Build, 0),
        (1, Tool::Test, 10001),
        (1, Tool::Edit, 1),
        (1, Tool::Search, 1),
        (1, Tool::Burst, 1),
    ] {
        assert!(execution(id, tool, timeout).is_err());
    }
    for tool in [Tool::Build, Tool::Test] {
        assert_eq!(
            execution(9, tool, 10000).unwrap(),
            Work::Exec {
                id: 9,
                tool,
                timeout_ms: 10000,
                value: 0
            }
        );
    }
}

#[test]
fn reject_ambiguous_or_unversioned_requests() {
    for invalid in [
        json!({"request":{"op":"list"}}),
        json!({"version":1,"request":{"op":"list","uid":1}}),
        json!({"version":1,"request":{"op":"session","name":"x","action":{"op":"destroy"}}}),
        json!({"version":1,"request":{"op":"session","name":"x","generation":"g","action":{"op":"cancel","id":-1}}}),
        json!({"version":1,"request":{"op":"create","name":"x","runtime":"c","workspace":"a","ttl_s":10,"cache":"/tmp"}}),
    ] {
        assert!(serde_json::from_value::<Request>(invalid).is_err());
    }
    let svc = Service {
        uid: 1000,
        root: "/projects".into(),
        cache: "/cache".into(),
        creating: Mutex::new(()),
    };
    let req = serde_json::from_value(json!({"version":2,"request":{"op":"list"}})).unwrap();
    assert_eq!(
        svc.handle(req).unwrap_err().to_string(),
        "unsupported_version"
    );
}

#[test]
fn renew_is_atomic_and_cannot_resurrect_an_expired_lease() {
    let temp = std::env::temp_dir().join(format!("pr-api-{}", std::process::id()));
    fs::create_dir(&temp).unwrap();
    let mut lease = Lease {
        config: Config {
            uid: 1,
            runtime: "python".into(),
            ttl_s: 5,
            source_hash: "test".into(),
        },
        name: "agent".into(),
        generation: "boot".into(),
        until: 150,
    };
    lease.renew(&temp, 140).unwrap();
    assert_eq!(lease.until, 5140);
    fs::write(temp.join("agent.new"), b"partial").unwrap();
    assert_eq!(Lease::read(&temp).unwrap().until, 5140);
    lease.renew(&temp, 200).unwrap();
    assert!(!temp.join("agent.new").exists());
    for time in [5200, 5400] {
        assert!(lease.renew(&temp, time).is_err());
    }
    let stored = Lease::read(&temp).unwrap();
    assert_eq!(stored.config, lease.config);
    assert_eq!(stored.until, 5200);
    fs::remove_file(temp.join("agent.json")).unwrap();
    fs::remove_dir(temp).unwrap();
}
