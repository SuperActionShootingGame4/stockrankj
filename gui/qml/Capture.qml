import QtQuick

// 画面試験用。--capture で指定した場所へ各画面を順に保存して終了する。
Item {
    id: root
    required property var app
    required property string target
    property int step: 0
    readonly property bool demo: app.demo
    // --capture-key: 試験用の領域で、取得方法を保存せずに架空のキーを登録する。通信はしない。
    readonly property var steps: app.argv.indexOf("--capture-key") >= 0 ? [
        ["key-before", () => { app.page = 3 }],
        ["key-after", () => app.setup.tryKey(2, "dummy")],
        ["key-log", () => app.setup.contentItem.contentY = app.setup.contentHeight - app.setup.height],
        ["key-ranking", () => { app.page = 0 }]] : app.argv.indexOf("--capture-sync") >= 0 ? [
        // 通信しない代役の stockrank コマンドと組み合わせて、進み具合の表示を確かめる。
        ["sync-open", () => { app.page = 3 }],
        ["sync-start", () => app.setup.sync()],
        ["sync-wait", () => {}],
        ["sync-later", () => {}]] : [
        ["ranking", () => { app.page = 0 }],
        ["detail", () => app.ranking.openDetail()],
        ["filter-zero", () => { app.ranking.searchText = "該当なし"; app.ranking.apply() }],
        ["filter-reset", () => app.ranking.reset()],
        ["settings", () => { app.page = 3 }],
        ["ai-request", () => { app.page = 1; app.ai.section = 0 }],
        ["ai-compare", () => { app.ai.section = 1 }],
        ["ai-trial", () => {
            const c = app.ai.compare
            for (const r of c.info.rows) if (r.codex && r.codex.review.decision !== "unverified") { c.pick(r.code, "codex"); c.verify(r.code, true) }
            if (c.info.request) c.calculate(false)
        }],
        ["ai-final", () => { if (demo && app.ai.compare.trial) app.ai.compare.confirm(); app.ranking.kind = "final"; app.page = 0 }],
        ["ai-evaluation", () => { if (demo) app.call(["demo", "outcomes"], () => app.ai.evaluation.load()); app.page = 1; app.ai.section = 2 }],
        ["history", () => { app.page = 2 }],
        ["narrow", () => { app.width = 700; app.height = 600; app.page = 0 }]]
    Timer {
        interval: 1600
        running: root.app.argv.indexOf("--measure") < 0
        repeat: true
        onTriggered: {
            // 保存が終わってから次の画面へ移る。
            const next = () => {
                if (root.step === root.steps.length) { running = false; quit.start(); return }
                root.steps[root.step++][1]()
            }
            if (root.step === 0) { next(); return }
            const name = root.steps[root.step - 1][0]
            root.app.contentItem.parent.grabToImage(r => { r.saveToFile(root.target + "/" + name + ".png"); next() })
        }
    }
    // --measure: 一覧の要求から、先頭ページを描き終えて操作できるまでを3回測る。
    property real began: 0
    property int runs: 0
    function measure() { began = Date.now(); app.ranking.load() }
    Connections {
        target: root.app.ranking
        enabled: root.began > 0
        function onLoaded() {
            root.app.contentItem.parent.grabToImage(() => {
                console.log("list_ms", root.app.ranking.info.rows.length, Date.now() - root.began)
                root.began = 0
                if (++root.runs < 3) root.measure(); else Qt.quit()
            })
        }
    }
    Timer { interval: 3000; running: root.app.argv.indexOf("--measure") >= 0; onTriggered: root.measure() }
    Timer { id: quit; interval: 800; onTriggered: Qt.quit() }
}
