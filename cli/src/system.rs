//! systemdユーザータイマーと、AIクライアントへの登録・診断。
use serde_json::{json, Value as V};
use std::{
    env, fs,
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use stockrank_domain::{Calendar, Context, Error, Result};
use stockrank_engine::App;

pub const TIMERS: [&str; 4] = [
    "stockrank-daily.timer",
    "stockrank-retry.timer",
    "stockrank-collect.timer",
    "stockrank-close.timer",
];
fn systemctl(args: &[&str]) -> Result<String> {
    let o = Command::new("systemctl")
        .arg("--user")
        .args(args)
        .output()
        .or_store("systemctl")?;
    let text = String::from_utf8_lossy(&o.stdout).trim().to_string();
    if !o.status.success() {
        return Err(Error::store(
            "SYSTEMD",
            String::from_utf8_lossy(&o.stderr).trim().to_string(),
        ));
    }
    Ok(text)
}
fn unit_dir() -> Result<PathBuf> {
    let base = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .ok_or_else(|| Error::input("HOME", "HOMEが設定されていません"))?;
    Ok(base.join("systemd/user"))
}
/// 更新時刻と、通常と異なる取引開始日のための追加設定。
pub fn drop_ins(minute: u32, cal: &Calendar, from: &str) -> [(&'static str, String); 3] {
    let head = "# stockrank timers apply が生成\n[Timer]\n";
    let mut collect = head.to_string();
    let mut close = head.to_string();
    for (d, s) in cal
        .sessions
        .iter()
        .filter(|(d, _)| d.to_string().as_str() >= from)
    {
        let open = s.open.format("%H:%M");
        if open.to_string() != "09:00" {
            if open.to_string().as_str() > "09:00" {
                collect += &format!(
                    "OnCalendar={d} 09..{}:*:00 Asia/Tokyo\n",
                    s.open.format("%H")
                );
            }
            close += &format!("OnCalendar={d} {open}:00 Asia/Tokyo\n");
        }
    }
    [
        (
            TIMERS[0],
            format!("{head}OnCalendar=\nOnCalendar=*-*-* 18:{minute:02}:00 Asia/Tokyo\n"),
        ),
        (TIMERS[2], collect),
        (TIMERS[3], close),
    ]
}
pub fn timers(app: &App, action: &str) -> Result<V> {
    app.live_only()?;
    match action {
        "status" => {}
        "apply" => apply(app)?,
        "enable" => {
            apply(app)?;
            let mut a = vec!["enable", "--now"];
            a.extend(TIMERS);
            a.push("stockrank-recover.service");
            systemctl(&a)?;
        }
        "disable" => {
            let mut a = vec!["disable", "--now"];
            a.extend(TIMERS);
            a.push("stockrank-recover.service");
            systemctl(&a)?;
        }
        _ => {
            return Err(Error::input(
                "ARGS",
                "timers status | apply | enable | disable",
            ))
        }
    }
    let list: Vec<_> = TIMERS
        .iter()
        .map(|t| {
            let get =
                |p: &str| systemctl(&["show", t, "--value", "--property", p]).unwrap_or_default();
            let state = match (get("LoadState").as_str(), get("ActiveState").as_str()) {
                ("loaded", "active") => "稼働中",
                ("loaded", _) => "停止中",
                _ => "未導入",
            };
            json!({"timer": t, "state": state, "next": get("NextElapseUSecRealtime")})
        })
        .collect();
    Ok(json!({"timers": list}))
}
fn apply(app: &App) -> Result<()> {
    let cal = app.store.calendar(&app.settings.source)?;
    let today = app.now().date_naive().to_string();
    for (unit, text) in drop_ins(app.settings.minute, &cal, &today) {
        let dir = unit_dir()?.join(format!("{unit}.d"));
        fs::create_dir_all(&dir).or_store("タイマー設定")?;
        fs::write(dir.join("stockrank.conf"), text).or_store("タイマー設定")?;
    }
    systemctl(&["daemon-reload"]).map(|_| ())
}

fn sibling(name: &str) -> PathBuf {
    env::current_exe()
        .ok()
        .and_then(|p| Some(p.parent()?.join(name)))
        .filter(|p| p.exists())
        .unwrap_or_else(|| Path::new("/usr/bin").join(name))
}
fn quote(p: &Path) -> String {
    let s = p.display().to_string();
    if s.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b))
    {
        s
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}
/// 登録例と自己診断。クライアントの設定は変更しない。
pub fn diagnose(app: &App, clients: bool) -> Result<V> {
    let exe = sibling("stockrank-mcp");
    let dir = &app.exchange.dir;
    let flag = if app.demo {
        "--demo-dir"
    } else {
        "--exchange-dir"
    };
    let mut out = json!({"executable": exe, "directory": dir, "mcp_enabled": app.settings.mcp, "demo": app.demo});
    for c in ["codex", "claude"] {
        let add = if c == "codex" {
            "codex mcp add stockrank"
        } else {
            "claude mcp add --transport stdio --scope local stockrank"
        };
        let mut v = json!({
            "command": format!("{add} -- {} --client {c} {flag} {}", quote(&exe), quote(dir)),
            "server": self_test(&exe, c, flag, dir).unwrap_or_else(|e| json!({"ok": false, "message": e.message})),
        });
        if clients {
            let r = Command::new(c)
                .args(["mcp", "get", "stockrank"])
                .stdin(Stdio::null())
                .output();
            v["registered"] = match r {
                Err(_) => json!("クライアントが見つかりません"),
                Ok(o) if o.status.success() => json!("登録あり"),
                Ok(_) => json!("未登録"),
            };
        }
        out[c] = v;
    }
    Ok(out)
}
fn self_test(exe: &Path, client: &str, flag: &str, dir: &Path) -> Result<V> {
    let mut child = Command::new(exe)
        .args(["--client", client, flag])
        .arg(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .or_store("stockrank-mcpを起動できません")?;
    let send = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"self-test","version":"1"}}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"get_analysis_context","arguments":{}}}),
    ];
    let text: String = send.iter().map(|v| format!("{v}\n")).collect();
    // 標準入力を閉じると、サーバーは応答を返し終えてから終了する。
    child
        .stdin
        .take()
        .unwrap()
        .write_all(text.as_bytes())
        .or_store("自己診断")?;
    let out = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        BufReader::new(out)
            .lines()
            .map_while(|l| l.ok())
            .filter_map(|l| serde_json::from_str::<V>(&l).ok())
            .collect::<Vec<_>>()
    });
    let end = Instant::now() + Duration::from_secs(10);
    while child.try_wait().or_store("自己診断")?.is_none() {
        if Instant::now() > end {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Error::store(
                "TIMEOUT",
                "自己診断が10秒以内に終わりませんでした",
            ));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let r = reader.join().unwrap_or_default();
    let tools: Vec<_> = r
        .get(1)
        .and_then(|v| v["result"]["tools"].as_array())
        .into_iter()
        .flatten()
        .map(|t| t["name"].clone())
        .collect();
    let context = r.get(2).map(|v| {
        if v["result"]["isError"] == false {
            json!("公開中")
        } else {
            v["result"]["content"][0]["text"].clone()
        }
    });
    Ok(json!({"ok": tools.len() == 4, "tools": tools, "context": context}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use stockrank_domain::{time::hm, Session};
    #[test]
    fn t46_drop_ins_use_japan_time_and_exceptional_sessions() {
        let mut cal = Calendar::default();
        for (d, h) in [("2026-12-14", 10), ("2026-12-15", 9), ("2026-01-05", 10)] {
            cal.sessions.insert(
                d.parse().unwrap(),
                Session {
                    open: hm(h, 0),
                    close: hm(15, 30),
                },
            );
        }
        let v = drop_ins(45, &cal, "2026-12-01");
        assert!(v[0]
            .1
            .ends_with("OnCalendar=\nOnCalendar=*-*-* 18:45:00 Asia/Tokyo\n"));
        assert!(v[1]
            .1
            .contains("OnCalendar=2026-12-14 09..10:*:00 Asia/Tokyo"));
        assert!(v[2].1.contains("OnCalendar=2026-12-14 10:00:00 Asia/Tokyo"));
        assert!(!v[2].1.contains("12-15") && !v[2].1.contains("01-05"));
        assert_eq!(quote(Path::new("/a b/c'd")), "'/a b/c'\\''d'");
    }
}
