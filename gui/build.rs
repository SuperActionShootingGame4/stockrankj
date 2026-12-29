use cxx_qt_build::{CxxQtBuilder, QmlModule};

fn main() {
    let files = [
        "Main",
        "RankingPage",
        "DetailPane",
        "Candles",
        "AiPage",
        "ComparePanel",
        "EvaluationPanel",
        "HistoryPage",
        "SettingsPage",
        "Txt",
        "Card",
        "Capture",
    ];
    for f in files {
        println!("cargo::rerun-if-changed=qml/{f}.qml");
    }
    println!("cargo::rerun-if-changed=src/messages.cpp");
    let module = QmlModule::new("StockRank").qml_files(files.map(|f| format!("qml/{f}.qml")));
    CxxQtBuilder::new_qml_module(module)
        .qt_module("Quick")
        .qt_module("QuickControls2")
        .files(["src/backend.rs", "src/model.rs"])
        .cpp_file("src/messages.cpp")
        .build();
}
