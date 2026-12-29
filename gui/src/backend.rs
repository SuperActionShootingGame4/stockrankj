//! stockrank コマンドを子プロセスとして実行し、結果をGUIスレッドへ渡す。
use cxx_qt::{CxxQtType, Threading};
use cxx_qt_lib::{QString, QStringList, QUrl};
use serde_json::json;
use std::{
    collections::HashMap,
    io::{BufRead, BufReader, Read, Write},
    path::PathBuf,
    pin::Pin,
    process::{Command, Stdio},
};

use stockrank_domain::log;

#[cxx_qt::bridge]
pub mod qobject {
    unsafe extern "C++" {
        include!("cxx-qt-lib/qstring.h");
        type QString = cxx_qt_lib::QString;
        include!("cxx-qt-lib/qstringlist.h");
        type QStringList = cxx_qt_lib::QStringList;
        include!("cxx-qt-lib/qurl.h");
        type QUrl = cxx_qt_lib::QUrl;
    }
    extern "RustQt" {
        #[qobject]
        #[qml_element]
        type Backend = super::BackendRust;

        /// 進捗の1行（JSON）
        #[qsignal]
        fn progressed(self: Pin<&mut Backend>, tag: i32, line: QString);
        /// 終了。text は最後の1行（JSON）
        #[qsignal]
        fn finished(self: Pin<&mut Backend>, tag: i32, code: i32, text: QString);

        #[qinvokable]
        fn start(self: Pin<&mut Backend>, tag: i32, args: &QStringList, input: &QString);
        #[qinvokable]
        fn stop(self: &Backend, tag: i32);
        #[qinvokable]
        fn local(self: &Backend, url: &QUrl) -> QString;
        #[qinvokable]
        fn arguments(self: &Backend) -> QStringList;
    }
    impl cxx_qt::Threading for Backend {}
}
#[derive(Default)]
pub struct BackendRust {
    running: HashMap<i32, u32>,
}
fn program() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| Some(p.parent()?.join("stockrank")))
        .filter(|p| p.exists())
        .unwrap_or_else(|| "/usr/bin/stockrank".into())
}
fn failure(message: &str) -> String {
    serde_json::json!({"status": "failed", "error_code": "PROCESS", "message": message}).to_string()
}
impl qobject::Backend {
    fn start(mut self: Pin<&mut Self>, tag: i32, args: &QStringList, input: &QString) {
        let args: Vec<String> = args.iter().map(String::from).collect();
        let input = String::from(input);
        let thread = self.qt_thread();
        let shown = args.clone();
        let child = Command::new(program())
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();
        let mut child = match child {
            Ok(c) => c,
            Err(e) => {
                log::error(
                    "spawn",
                    json!({"program": program(), "message": e.to_string()}),
                );
                let text = QString::from(failure("stockrank コマンドを起動できません").as_str());
                let _ = thread.queue(move |q| q.finished(tag, -1, text));
                return;
            }
        };
        self.as_mut().rust_mut().running.insert(tag, child.id());
        std::thread::spawn(move || {
            // 標準入力と標準エラーを別に処理し、どちらかの詰まりで止まらないようにする。
            let mut stdin = child.stdin.take().unwrap();
            std::thread::spawn(move || drop(stdin.write_all(input.as_bytes())));
            let mut stderr = child.stderr.take().unwrap();
            let errors = std::thread::spawn(move || {
                let mut s = Vec::new();
                let _ = stderr.read_to_end(&mut s);
                String::from_utf8_lossy(&s).into_owned()
            });
            let mut last: Option<String> = None;
            for line in BufReader::new(child.stdout.take().unwrap())
                .lines()
                .map_while(Result::ok)
            {
                if let Some(p) = last.replace(line) {
                    let _ = thread.queue(move |q| q.progressed(tag, QString::from(p.as_str())));
                } else if let Some(p) = last.clone().filter(|l| l.contains("\"running\"")) {
                    let _ = thread.queue(move |q| q.progressed(tag, QString::from(p.as_str())));
                }
            }
            let ended = child.wait();
            let code = ended.as_ref().ok().and_then(|s| s.code()).unwrap_or(-1);
            let errors = errors.join().unwrap_or_default();
            // 通常の失敗はコマンド側が記録する。ここでは異常終了だけを残す。
            if !(0..=7).contains(&code) {
                let how = ended.map_or_else(|e| e.to_string(), |s| s.to_string());
                log::error(
                    "child",
                    json!({"command": shown, "ended": how, "stderr": errors.trim()}),
                );
            }
            let text = last
                .filter(|l| !l.contains("\"status\":\"running\""))
                .unwrap_or_else(|| {
                    failure(if errors.is_empty() {
                        "処理が途中で終了しました"
                    } else {
                        errors.trim()
                    })
                });
            let _ = thread.queue(move |mut q| {
                q.as_mut().rust_mut().running.remove(&tag);
                q.finished(tag, code, QString::from(text.as_str()));
            });
        });
    }
    /// 区切りのよい位置で止まるよう、終了の信号だけを送る。
    fn stop(&self, tag: i32) {
        if let Some(p) = self
            .running
            .get(&tag)
            .and_then(|p| rustix::process::Pid::from_raw(*p as i32))
        {
            let _ = rustix::process::kill_process(p, rustix::process::Signal::TERM);
        }
    }
    fn local(&self, url: &QUrl) -> QString {
        url.to_local_file().unwrap_or_default()
    }
    fn arguments(&self) -> QStringList {
        let mut l = QStringList::default();
        for a in std::env::args().skip(1) {
            l.append(QString::from(a.as_str()));
        }
        l
    }
}
