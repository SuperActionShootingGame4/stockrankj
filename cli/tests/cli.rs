use serde_json::{json, Value as V};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};
fn dir(name: &str) -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../.work/test");
    fs::create_dir_all(&root).unwrap();
    let root = root.canonicalize().unwrap();
    tempfile::Builder::new()
        .prefix(name)
        .tempdir_in(root)
        .unwrap()
        .keep()
}
fn cmd(root: &Path, args: &[&str], input: &str) -> Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_stockrank"))
        .args(args)
        .env("HOME", root)
        .env("TZ", "America/New_York")
        .env_remove("XDG_DATA_HOME")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("XDG_STATE_HOME")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    c.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    c.wait_with_output().unwrap()
}
fn last(o: &Output) -> V {
    let s = String::from_utf8(o.stdout.clone()).unwrap();
    s.lines()
        .map(|l| serde_json::from_str(l).expect("各行がJSON"))
        .collect::<Vec<V>>()
        .pop()
        .unwrap()
}
#[test]
fn demo_commands_stay_outside_live_storage() {
    let r = dir("cli");
    let run = |a: &[&str], i: &str| {
        let o = cmd(&r, a, i);
        assert_eq!(
            o.status.code(),
            Some(0),
            "{a:?} {}",
            String::from_utf8_lossy(&o.stderr)
        );
        last(&o)
    };
    let v = run(&["demo"], "");
    assert_eq!(
        (v["status"].clone(), v["run_id"].clone()),
        (json!("ok"), json!("sample-20261211"))
    );
    assert_eq!(run(&["demo"], "")["status"], "unchanged");
    assert_eq!(run(&["view", "--demo", "--json"], "")["count"], 3);
    let c = run(&["ai", "compare", "--demo"], "");
    let mut pick = json!({"op_id":"x","run_id":c["run_id"],"snapshot_id":"r01","seq":c["seq"],"parent":0,"choices":c["choices"]});
    pick["digest"] = run(&["ai", "try", "--demo"], &pick.to_string())["digest"].clone();
    assert_eq!(
        run(&["ai", "confirm", "--demo"], &pick.to_string())["result"]["remaining"],
        3
    );
    let share = r.join(".local/share/stockrank");
    assert!(share.join("demo/demo.sqlite3").exists());
    assert!(!share.join("main.sqlite3").exists() && !r.join(".config").exists());
}
#[test]
fn exit_codes_distinguish_failures() {
    let r = dir("codes");
    let code = |a: &[&str]| cmd(&r, a, "").status.code().unwrap();
    assert_eq!(code(&["status", "--nope"]), 2);
    assert_eq!(code(&["nope"]), 2);
    assert_eq!(code(&["import", "--dir", "/nonexistent"]), 2);
    assert_eq!(code(&["daily"]), 3);
    assert_eq!(code(&["status"]), 0);
    let v = last(&cmd(&r, &["settings", "--set", r#"{"fee_bp":501}"#], ""));
    assert_eq!(
        (v["status"].clone(), v["error_code"].clone()),
        (json!("failed"), json!("SETTINGS"))
    );
    // 鍵は出力にもログにも残らない。
    let o = cmd(&r, &["api-key"], "secret-key-1");
    assert!(o.status.success() && !String::from_utf8_lossy(&o.stdout).contains("secret"));
    let logs = fs::read_dir(r.join(".local/state/stockrank/logs")).unwrap();
    let log: String = logs
        .map(|f| fs::read_to_string(f.unwrap().path()).unwrap())
        .collect();
    assert!(!log.contains("secret") && log.contains("SETTINGS"));
}
#[test]
fn t13_failures_are_logged_and_exported_without_the_key() {
    use std::os::unix::fs::PermissionsExt;
    let r = dir("log");
    let key = "dummy-key-0123456789";
    assert!(cmd(&r, &["api-key"], key).status.success());
    // 誤って引数にキーを書いた場合
    cmd(&r, &["api-key", key], key);
    assert_eq!(cmd(&r, &["daily"], "").status.code(), Some(3));
    let v = last(&cmd(&r, &["log", "--problems"], ""));
    let e = v["entries"].as_array().unwrap();
    assert!(e
        .iter()
        .any(|e| e["event"] == "end" && e["exit"] == 3 && e["command"]["words"][0] == "daily"));
    let logs = PathBuf::from(v["directory"].as_str().unwrap());
    let file = fs::read_dir(&logs).unwrap().next().unwrap().unwrap().path();
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let raw = fs::read_to_string(&file).unwrap();
    assert!(raw.contains("\"start\"") && !raw.contains(key), "{raw}");
    let out = r.join("report.txt");
    let export = ["log", "export", "--output", out.to_str().unwrap()];
    assert!(cmd(&r, &export, "").status.success());
    let text = fs::read_to_string(&out).unwrap();
    assert!(text.contains("APIキー: 登録済み") && text.contains("daily"));
    assert!(!text.contains(key) && !text.contains(r.to_str().unwrap()));
    assert_eq!(cmd(&r, &export, "").status.code(), Some(2));
}
