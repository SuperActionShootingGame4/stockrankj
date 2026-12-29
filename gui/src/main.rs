//! 表示と入力だけを担当する。計算とDBへの書き込みは stockrank コマンドに任せる。
mod backend;
mod model;
mod rows;

use serde_json::json;
use stockrank_domain::log;

use cxx_qt_lib::{QGuiApplication, QQmlApplicationEngine, QQuickStyle, QString, QUrl};

fn main() -> std::process::ExitCode {
    start_log();
    let mut app = QGuiApplication::new();
    if let Some(mut a) = app.as_mut() {
        a.as_mut()
            .set_application_name(&QString::from("Stock Rank"));
        a.as_mut()
            .set_organization_name(&QString::from("stockrank"));
        a.set_application_version(&QString::from(env!("CARGO_PKG_VERSION")));
    }
    QGuiApplication::set_desktop_file_name(&QString::from("stockrank"));
    QQuickStyle::set_style(&QString::from("Fusion"));
    let mut engine = QQmlApplicationEngine::new();
    if let Some(e) = engine.as_mut() {
        e.load(&QUrl::from("qrc:/qt/qml/StockRank/qml/Main.qml"));
    }
    // 画面、アプリの順に破棄してから終了する。
    let code = app.as_mut().map_or(1, |a| a.exec());
    log::info("end", json!({"exit": code}));
    std::process::ExitCode::from(code.clamp(0, 255) as u8)
}
extern "C" {
    fn stockrank_install_messages();
}
/// messages.cpp から、任意のスレッドで呼ばれる。
#[no_mangle]
extern "C" fn stockrank_message(kind: i32, text: *const std::ffi::c_char) {
    // SAFETY: 呼出中だけ有効な、終端付きの文字列を受け取る。
    let text = unsafe { std::ffi::CStr::from_ptr(text) }.to_string_lossy();
    let f = json!({"message": text});
    // QtMsgType: 0 debug、1 warning、2 critical、3 fatal、4 info
    match kind {
        2 | 3 => log::error("qt", f),
        1 => log::warn("qt", f),
        _ => {}
    }
}
fn start_log() {
    if let Some(state) = log::state_dir() {
        log::init(&state, "stockrank-gui");
    }
    log::info("start", json!({}));
    // SAFETY: Qtの初期化前に、主スレッドから1回だけ呼ぶ。
    unsafe { stockrank_install_messages() };
}
