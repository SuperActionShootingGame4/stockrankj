import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import StockRank

ApplicationWindow {
    id: app
    width: 1280
    height: 800
    minimumWidth: 640
    minimumHeight: 480
    visible: true
    title: demo ? "Stock Rank — デモ（架空データ）" : "Stock Rank"

    readonly property var argv: backend.arguments()
    property bool demo: argv.indexOf("--demo") >= 0
    // 遅延生成する部品では、同名の属性がidより優先されるため別名を渡す。
    readonly property var self: app
    property var calls: ({})
    property int counter: 0
    property int jobTag: 0
    property string jobText: ""
    property real jobValue: -1
    // 段階ごとの開始時刻と開始時の件数。残り時間の計算に使う。
    property var jobStep: ({})
    property string notice: ""
    property bool noticeBad: false
    property var status: ({})
    property var settings: ({})
    signal changed()

    readonly property color good: palette.base.hslLightness < 0.5 ? "#7fd1a0" : "#1b7a43"
    readonly property color bad: palette.base.hslLightness < 0.5 ? "#ff9c8f" : "#b3261e"

    function round2(v) { return Math.sign(v) * Math.round(Math.abs(v) * 100) / 100 }
    function yen(v) {
        if (v === null || v === undefined) return "—"
        const r = round2(v)
        return r.toLocaleString(Qt.locale("ja_JP"), "f", Number.isInteger(r) ? 0 : 2) + "円"
    }
    function pct(v) {
        if (v === null || v === undefined) return "算出不可"
        const r = round2(v * 100)
        return (r > 0 ? "+" : "") + r.toFixed(2) + "%"
    }
    function rate(v) { return v === null || v === undefined ? "算出不可" : round2(v * 100).toFixed(1) + "%" }
    function num(v) { return v === null || v === undefined ? "算出不可" : (v > 0 ? "+" : "") + round2(v).toFixed(2) }
    function clock(s) { return s ? s.substring(0, 10).replace(/-/g, "/") + " " + s.substring(11, 16) : "不明" }
    function say(text, isBad) { notice = text; noticeBad = !!isBad }
    function slotName(s) { return s === "codex" ? "Codex枠" : s === "claude" ? "Claude枠" : "一次" }

    // 参照は並行して実行できる。cb(成功, 内容)
    function call(args, cb, input) {
        const tag = ++counter
        calls[tag] = cb
        backend.start(tag, args.concat(demo ? ["--demo"] : []), input || "")
        return tag
    }
    // 時間のかかる更新。進捗と中止をフッターに出す。
    function job(name, args, cb) {
        if (jobTag) { say("別の処理を実行中です", true); return }
        jobText = name
        jobValue = -1
        jobStep = {}
        jobTag = call(args, function (ok, v) {
            jobTag = 0
            if (ok) say(name + "が完了しました" + (v.status === "unchanged" ? "（変更なし）" : v.status === "late" ? "（締切後のため検証用）" : ""))
            if (v.warning) say(v.warning, true)
            if (cb) cb(ok, v)
            refresh()
        })
    }
    function span(sec) {
        const m = Math.ceil(sec / 60)
        return m < 2 ? "1分ほど" : m < 60 ? "約" + m + "分" : "約" + Math.floor(m / 60) + "時間" + (m % 60 ? m % 60 + "分" : "")
    }
    function progress(v) {
        const names = { load: "読込", "import": "取込", calendar: "カレンダー取得", fetch: "株価データ取得",
            reconcile: "実績照合", train: "学習", predict: "予測", save: "保存", backtest: "過去検証" }
        // 通信の間隔を空けている間も、直前の件数と残り時間を表示し続ける。
        if (v.stage === "wait") {
            if (!jobStep.stage) jobText = "J-Quantsの通信間隔を待っています"
            return
        }
        const now = Date.now()
        if (jobStep.stage !== v.stage) jobStep = { stage: v.stage, at: now, from: v.done || 0 }
        jobText = names[v.stage] || v.stage
        jobValue = v.total ? v.done / v.total : -1
        if (!v.total) return
        jobText += " " + v.done + "/" + v.total + (v.stage === "fetch" ? "日" : "") + "（" + Math.floor(jobValue * 100) + "%）"
        const n = v.done - jobStep.from, sec = (now - jobStep.at) / 1000, left = v.total - v.done
        // 実測できるまでは、1日2回の通信と契約の呼出間隔から見積もる。
        const each = n >= 3 || n > 0 && sec > 5 ? sec / n
            : v.stage === "fetch" ? ({ "jquants-free": 25, "jquants-light": 2.1 }[(settings.settings || {}).source] || 0) : 0
        if (each * left > 5) jobText += "　残り" + span(each * left)
    }
    function refresh() {
        call(["settings"], function (ok, v) { if (ok) settings = v; })
        call(["status"], function (ok, v) { if (ok) status = v; })
        changed()
    }
    function enterDemo(on) {
        demo = on
        say("")
        if (on) call(["demo"], function () { refresh() })
        else call(["recover"], function () { refresh() })
    }

    Backend {
        id: backend
        onProgressed: (tag, line) => {
            if (tag !== app.jobTag) return
            app.progress(JSON.parse(line))
        }
        onFinished: (tag, code, text) => {
            const cb = app.calls[tag]
            delete app.calls[tag]
            let v
            try { v = JSON.parse(text) } catch (e) { v = { status: "failed", message: "応答を読めません" } }
            if (code !== 0) app.say(v.message || "処理に失敗しました", true)
            if (cb) cb(code === 0, code === 0 && v.result !== undefined ? v.result : v)
        }
    }
    function local(url) { return backend.local(url) }
    TextEdit { id: clip; visible: false; textFormat: TextEdit.PlainText }
    function copy(text) {
        clip.text = text
        clip.selectAll()
        clip.copy()
        say("コピーしました")
    }

    header: ToolBar {
        RowLayout {
            anchors.fill: parent
            anchors.leftMargin: 8
            anchors.rightMargin: 8
            TabBar {
                id: tabs
                Layout.fillWidth: true
                background: null
                Repeater {
                    model: ["ランキング", "AI分析", "履歴・検証", "設定"]
                    TabButton {
                        required property string modelData
                        required property int index
                        text: modelData
                        width: implicitWidth + 24
                        Accessible.name: modelData
                    }
                }
            }
            Label {
                visible: app.demo
                text: "デモ"
                font.bold: true
                padding: 6
                color: "white"
                background: Rectangle { color: "#8a4b00"; radius: 4 }
            }
            Button {
                text: app.demo ? "実運用に戻る" : "デモを見る"
                onClicked: app.enterDemo(!app.demo)
            }
        }
    }
    Repeater {
        model: 4
        Item {
            required property int index
            Shortcut { sequence: "Ctrl+" + (index + 1); onActivated: tabs.currentIndex = index }
        }
    }
    Shortcut { sequence: "F5"; onActivated: app.refresh() }
    property alias page: tabs.currentIndex
    readonly property alias ranking: rankingPage
    readonly property alias ai: aiPage
    readonly property alias history: historyPage
    readonly property alias setup: settingsPage

    StackLayout {
        anchors.fill: parent
        currentIndex: tabs.currentIndex
        RankingPage { id: rankingPage; app: app }
        AiPage { id: aiPage; app: app }
        HistoryPage { id: historyPage; app: app }
        SettingsPage { id: settingsPage; app: app }
    }

    footer: ToolBar {
        RowLayout {
            anchors.fill: parent
            anchors.leftMargin: 12
            anchors.rightMargin: 12
            Txt {
                Layout.fillWidth: true
                wrapMode: Text.NoWrap
                elide: Text.ElideRight
                text: app.jobTag ? app.jobText : (app.noticeBad && app.notice ? "エラー: " : "") + app.notice
                color: app.noticeBad && !app.jobTag ? app.bad : palette.windowText
                ToolTip.visible: hover.hovered && truncated
                ToolTip.text: text
                HoverHandler { id: hover }
            }
            ProgressBar {
                visible: app.jobTag > 0
                indeterminate: app.jobValue < 0
                value: Math.max(0, app.jobValue)
                Layout.preferredWidth: 320
            }
            Button {
                visible: app.jobTag > 0
                text: "中止"
                onClicked: backend.stop(app.jobTag)
            }
        }
    }
    // 締切や受付の変化を反映する。起動時には未固定日と受付の補完も行う。
    Timer {
        interval: 30000
        running: true
        repeat: true
        onTriggered: app.call(["status"], function (ok, v) {
            if (!ok) return
            const moved = v.run_id !== app.status.run_id || v.after_open !== app.status.after_open
            app.status = v
            if (moved) app.call(app.demo ? ["ai", "collect"] : ["recover"], function () { app.refresh() })
        })
    }
    Loader {
        active: app.argv.indexOf("--capture") >= 0
        sourceComponent: Component { Capture { app: self; target: self.argv[self.argv.indexOf("--capture") + 1] } }
    }
    Component.onCompleted: enterDemo(demo)
}
