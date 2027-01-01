use std::{fs, os::unix::fs::PermissionsExt};

use crate::TempRoot;

pub fn pi_fixture_session_id(name: &str) -> &'static str {
    match name {
        "edit" => "00000000-0000-4000-8000-000000000001",
        "other" => "00000000-0000-4000-8000-000000000002",
        _ => panic!("unexpected synthetic native source"),
    }
}

pub fn pi_fixture_header(root: &std::path::Path, name: &str) -> String {
    format!(
        "{}\n",
        serde_json::json!({
            "type":"session", "version":3, "id":pi_fixture_session_id(name),
            "timestamp":"2026-11-16T00:00:00.000Z", "cwd":root,
        })
    )
}

pub fn write_pi_fixture(root: &TempRoot, gate: &str, reject: bool) {
    fs::write(root.join("gate"), gate).unwrap();
    fs::write(root.join("reject"), if reject { "yes" } else { "no" }).unwrap();
    fs::write(root.join("pi"), "#!/bin/sh\nprintf '1.4.0\\n'\n").unwrap();
    fs::set_permissions(root.join("pi"), fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(root.join("node"), r#"#!/usr/bin/python3
import json,os,pathlib,sys
if '--input-type=module' in sys.argv: print(json.dumps({'binary':str(pathlib.Path(__file__).with_name('pi'))}))
elif '--version' in sys.argv: print('1.4.0')
else: os.execv('/usr/bin/python3',['/usr/bin/python3']+sys.argv[1:])
"#).unwrap();
    fs::set_permissions(root.join("node"), fs::Permissions::from_mode(0o700)).unwrap();
    for name in ["edit", "other"] {
        fs::write(
            root.join(format!("{name}.jsonl")),
            pi_fixture_header(root, name),
        )
        .unwrap();
        fs::write(root.join(format!("{name}-history.json")), serde_json::json!({"cwd":root.path(),"messages":[
                {"id":"pi:synthetic:prefix-user:0","role":"user","content":"retained prompt"},
                {"id":"pi:synthetic:prefix-reply:0","role":"assistant","content":"retained reply","stopReason":"stop"},
                {"id":"pi:synthetic:edited-user:0","role":"user","content":"old selected body"},
                {"id":"pi:synthetic:future-reply:0","role":"assistant","content":"discarded future","stopReason":"stop"}
            ]}).to_string()).unwrap();
    }
    // The stub Node executable runs these Python fixtures at the SDK entry paths.
    fs::write(
        root.join("pi_sessions.mjs"),
        include_str!("../fixtures/pi/sessions.py"),
    )
    .unwrap();
    fs::write(
        root.join("pi_rpc.mjs"),
        include_str!("../fixtures/pi/rpc.py"),
    )
    .unwrap();
}
