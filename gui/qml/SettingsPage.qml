import QtCore
import QtQuick
import QtQuick.Controls
import QtQuick.Dialogs
import QtQuick.Layouts

ScrollView {
    id: page
    required property var app
    readonly property var s: app.settings.settings || ({})
    readonly property var sources: ["csv", "jquants-light", "jquants-free", "db"]
    property var timers: []
    property var preview: null
    property var problems: []
    property var info: null
    property var log: null
    contentWidth: availableWidth
    clip: true
    property string filled: ""
    readonly property string chosen: sources[source.currentIndex]
    readonly property bool free: chosen === "jquants-free"
    readonly property bool api: chosen.startsWith("jquants")
    readonly property bool db: chosen === "db"
    // 保存値が変わったときだけ入力欄へ反映し、保存前の入力を再読込で消さない。
    function fill() {
        if (s.fee_bp === undefined || filled === JSON.stringify(s)) return
        const rest = v => JSON.stringify(Object.assign({}, v, { source: "", mcp: false, price_db: "" }))
        const same = filled !== "" && rest(JSON.parse(filled)) === rest(s)
        filled = JSON.stringify(s)
        if (same) { source.currentIndex = sources.indexOf(s.source); return }
        source.currentIndex = sources.indexOf(s.source); dir.text = s.import_dir; dbPath.text = s.price_db || ""; fee.text = s.fee_bp; risk.text = s.risk; still.text = Number((s.min_sigma * 100).toFixed(4))
        minimum.text = s.minimum / 1e8; minute.value = s.minute; top.value = s.top; budget.text = s.budget || ""
        m1.checked = s.markets.indexOf("0111") >= 0; m2.checked = s.markets.indexOf("0112") >= 0; m3.checked = s.markets.indexOf("0113") >= 0
    }
    onSChanged: fill()
    onChosenChanged: range()
    // 契約で取得できる期間いっぱいを初期値にする。
    function range() {
        const r = (app.settings.sync_ranges || {})[chosen]
        if (r) { sf.text = r[0]; st.text = r[1] }
    }
    function withSource(next) {
        const path = dbPath.text.trim()
        if (chosen === s.source && (!db || path === (s.price_db || ""))) { next(); return }
        app.call(["settings", "--set", JSON.stringify(db ? { source: chosen, price_db: path } : { source: chosen })], function (ok) { if (ok) next() })
    }
    function register() {
        withSource(() => app.call(["api-key"], function (ok) {
            key.clear()
            if (ok) app.say("APIキーを保存しました。次に「履歴を同期」を押すと、データの取得が始まります")
            app.refresh()
        }, key.text))
    }
    function sync() { withSource(() => app.job("同期", ["sync", "--from", sf.text, "--to", st.text])) }
    // 画面試験用
    function tryKey(i, k) { source.currentIndex = i; key.text = k; register() }
    Connections { target: page.app; function onChanged() {
        page.app.call(["log", "--problems", "--lines", "5"], function (ok, v) { if (ok) page.log = v })
        page.app.call(["view"], function (ok, v) { if (ok) page.info = v })
        if (!page.app.demo) page.app.call(["timers", "status"], function (ok, v) { if (ok) page.timers = v.timers })
    } }
    function save() {
        const p = { source: sources[source.currentIndex], import_dir: dir.text, price_db: dbPath.text.trim(), fee_bp: Number(fee.text), risk: Number(risk.text), min_sigma: Number(still.text) / 100, minimum: Number(minimum.text) * 1e8, minute: minute.value, top: top.value,
            markets: [m1, m2, m3].map((m, i) => m.checked ? ["0111", "0112", "0113"][i] : "").filter(v => v) }
        if (budget.text) p.budget = Number(budget.text); else p.clear_budget = true
        const moved = p.minute !== s.minute && timers.some(t => t.state === "稼働中")
        app.call(["settings", "--set", JSON.stringify(p)], function (ok) {
            if (!ok) return
            app.say("保存しました。計算条件は次の更新から使われます")
            if (moved) app.call(["timers", "enable"], () => app.refresh()); else app.refresh()
        })
    }
    ColumnLayout {
        width: page.availableWidth - 24
        x: 12
        spacing: 12
        Item { height: 1 }
        Txt { visible: page.app.demo; Layout.fillWidth: true; text: "デモの条件は固定です。設定を変えるには「実運用に戻る」を押してください。" }
        Card {
            title: "データ源"
            enabled: !page.app.demo
            RowLayout {
                Txt { text: "取得方法" }
                ComboBox { id: source; Layout.preferredWidth: 300; model: ["ローカルCSV", "J-Quants Light（有料契約が必要）", "J-Quants Free（過去検証だけ）", "株価DB（SQLite）"]; Accessible.name: "取得方法" }
            }
            Txt { Layout.fillWidth: true; text: "データ源を変えると別のデータセットとして扱い、MCP公開を止めます。利用条件とAIに渡す範囲を確認してから再開してください。" }
            RowLayout {
                visible: source.currentIndex === 0
                Txt { text: "自動取込フォルダ" }
                TextField { id: dir; Layout.fillWidth: true; placeholderText: "READYを置いた組のサブフォルダを含む場所"; Accessible.name: "自動取込フォルダ" }
                Button { text: "選択"; onClicked: page.choose(false) }
            }
            Flow {
                visible: source.currentIndex === 0
                Layout.fillWidth: true
                spacing: 8
                Button { text: "CSVを手動で取り込む"; onClicked: page.choose(true) }
            }
            RowLayout {
                visible: page.db
                Txt { text: "株価DB" }
                TextField { id: dbPath; Layout.fillWidth: true; placeholderText: "SQLiteファイルの絶対パス"; Accessible.name: "株価DB" }
                Button { text: "選択"; onClicked: page.chooseDb() }
            }
            RowLayout {
                visible: page.api
                Txt { text: "APIキー" }
                TextField { id: key; Layout.preferredWidth: 320; echoMode: TextInput.Password; placeholderText: page.app.settings.api_key_saved ? "登録済み" : "未登録"; Accessible.name: "APIキー" }
                Button { text: "登録"; enabled: key.text.length > 0; onClicked: page.register() }
            }
            RowLayout {
                visible: source.currentIndex > 0
                TextField { id: sf; Layout.preferredWidth: 140; placeholderText: "開始 YYYY-MM-DD" }
                TextField { id: st; Layout.preferredWidth: 140; placeholderText: "終了 YYYY-MM-DD" }
                Button { text: "履歴を同期"; highlighted: true; enabled: (page.db ? dbPath.text.trim().length > 0 : !!page.app.settings.api_key_saved) && !page.app.jobTag && sf.text.length > 0 && st.text.length > 0; onClicked: page.sync() }
            }
            RowLayout {
                visible: source.currentIndex > 0 && page.app.jobTag > 0
                ProgressBar { Layout.preferredWidth: 320; indeterminate: page.app.jobValue < 0; value: Math.max(0, page.app.jobValue); Accessible.name: "進み具合" }
                Txt { Layout.fillWidth: true; font.bold: true; text: page.app.jobText }
            }
            Txt {
                Layout.fillWidth: true
                visible: page.db
                text: "調整前の株価（raw_*）と分割比（split）が入った stock_prices 表を読み取ります。DBは変更しません。銘柄一覧はJPX、祝日は内閣府のサイトから取得します。\n下の「設定を保存」を押し、ランキング画面で「今すぐ更新」を押すと、必要な期間を自動で読み込みます。過去検証に長い期間を使うときは「履歴を同期」を押してください。\nDBの更新は、終値が確定した後に行ってください。"
            }
            Txt {
                Layout.fillWidth: true
                visible: page.api
                text: "APIキーの登録だけではデータを取得しません。「履歴を同期」を押してください。中止しても、次は残りの日から再開します。"
                    + (page.free ? "\nFreeは1分5回までのため、2年分で数時間かかります。12週間前までのデータなので、買い候補は作れず、「履歴・検証」の「過去検証」だけに使えます。" : "")
            }
        }
        Card {
            title: "計算条件（次の更新から適用）"
            enabled: !page.app.demo
            Flow { Layout.fillWidth: true; spacing: 8
                CheckBox { id: m1; text: "プライム" } CheckBox { id: m2; text: "スタンダード" } CheckBox { id: m3; text: "グロース" } }
            GridLayout {
                columns: 2
                Txt { text: "最低売買代金（億円）" } TextField { id: minimum; validator: DoubleValidator { bottom: 0 } Accessible.name: "最低売買代金" }
                Txt { text: "往復費用（0〜500bp）" } TextField { id: fee; validator: IntValidator { bottom: 0; top: 500 } Accessible.name: "往復費用" }
                Txt { text: "リスク係数（0〜2）" } TextField { id: risk; validator: DoubleValidator { bottom: 0; top: 2 } Accessible.name: "リスク係数" }
                Txt { text: "日次変動率の下限（0〜10%、0は除外なし）" } TextField { id: still; validator: DoubleValidator { bottom: 0; top: 10 } Accessible.name: "日次変動率の下限" }
            }
        }
        Card {
            title: "表示と定時実行"
            enabled: !page.app.demo
            RowLayout {
                Txt { text: "初期表示の上位件数" } SpinBox { id: top; from: 1; to: 500; editable: true; Accessible.name: "初期表示の上位件数" }
                Txt { text: "予算（円）" } TextField { id: budget; placeholderText: "上限なし"; validator: IntValidator { bottom: 1 } Accessible.name: "予算" }
            }
            RowLayout { Txt { text: "更新時刻 18時" } SpinBox { id: minute; from: 0; to: 59; editable: true; Accessible.name: "更新時刻の分" } Txt { text: "分（日本時間）" } }
            Button { text: "設定を保存"; highlighted: true; onClicked: page.save() }
            Repeater { model: page.timers; Txt { required property var modelData; text: modelData.timer + "　" + modelData.state + (modelData.next ? "　次回 " + modelData.next : "") } }
            RowLayout {
                Button { text: "定時実行を有効にする"; onClicked: page.app.call(["timers", "enable"], () => page.app.refresh()) }
                Button { text: "停止する"; onClicked: page.app.call(["timers", "disable"], () => page.app.refresh()) }
            }
        }
        Card {
            title: "取引時刻の例外"
            enabled: !page.app.demo
            Txt { Layout.fillWidth: true; text: "半日立会日など、通常（9:00〜15:30）と違う日の現物取引時刻を登録します。" }
            RowLayout {
                TextField { id: sd; Layout.preferredWidth: 140; placeholderText: "YYYY-MM-DD" }
                TextField { id: so; Layout.preferredWidth: 90; placeholderText: "開始 09:00" }
                TextField { id: sc; Layout.preferredWidth: 90; placeholderText: "終了 11:30" }
                Button { text: "登録"; onClicked: page.app.call(["session", "--day", sd.text, "--open", so.text, "--close", sc.text], function (ok) {
                    if (!ok) return
                    if (page.timers.some(t => t.state === "稼働中")) page.app.call(["timers", "enable"], () => page.app.refresh()); else page.app.refresh()
                }) }
            }
            Repeater { model: page.app.settings.sessions || []; Txt { required property var modelData; text: modelData.day + "　" + modelData.open + "〜" + modelData.close } }
        }
        Card {
            title: "データの状態"
            Txt {
                Layout.fillWidth: true
                readonly property var j: page.app.status.last_attempt
                text: "データ日: " + (page.app.status.data_day || "なし") + (j ? "\n最終の更新: " + page.app.clock(j.started_at) + "　" + ({ ok: "成功", failed: "更新未完了", cancelled: "中止", interrupted: "異常終了", running: "実行中" }[j.status]) + (j.message ? "\n原因: " + j.message : "") : "")
            }
            Txt {
                Layout.fillWidth: true
                readonly property var q: page.info ? page.info.quality : null
                visible: !!q
                text: q ? "基準日の対象" + q.total + "件　有効日足" + q.valid + "　無約定" + q.idle + "　欠落" + q.missing + "　異常" + q.abnormal + "\n市場別 " + Object.keys(q.markets).map(m => ({ "0111": "プライム", "0112": "スタンダード", "0113": "グロース" }[m]) + " " + q.markets[m][0] + "件（有効" + q.markets[m][1] + "）").join("　") : ""
            }
            Txt {
                Layout.fillWidth: true
                visible: !!page.info && !!page.info.exclusions && Object.keys(page.info.exclusions).length > 0
                text: visible ? "候補外の理由　" + Object.keys(page.info.exclusions).map(k => k + " " + page.info.exclusions[k] + "件").join("　") : ""
            }
            Button {
                enabled: !page.app.demo && !!page.app.status.data_day
                text: "直近の日足を検査"
                onClicked: {
                    const d = page.app.status.data_day, a = new Date(d); a.setDate(a.getDate() - 14)
                    page.app.call(["quality", "--from", a.toISOString().substring(0, 10), "--to", d], function (ok, v) {
                        if (!ok) return
                        page.problems = v.filter(q => q.error)
                        page.app.say(page.problems.length ? page.problems.length + "日に問題があります" : "直近2週間のデータに問題はありません", page.problems.length > 0)
                    })
                }
            }
            Repeater {
                model: page.problems
                ColumnLayout {
                    id: bad
                    required property var modelData
                    Layout.fillWidth: true
                    Txt { Layout.fillWidth: true; color: page.app.bad; text: bad.modelData.error }
                    RowLayout {
                        visible: bad.modelData.dropped.length > 0
                        TextField { id: why; Layout.fillWidth: true; placeholderText: "実際の減少と確認した理由" }
                        Repeater {
                            model: bad.modelData.dropped
                            Button {
                                required property string modelData
                                text: "市場" + modelData + "の減少を確認済みにする"
                                enabled: why.text.trim().length > 0
                                onClicked: page.app.call(["confirm-drop", "--day", bad.modelData.day, "--market", modelData, "--version", bad.modelData.version, "--reason", why.text], function (ok) { if (ok) page.app.say("確認を記録しました") })
                            }
                        }
                    }
                }
            }
        }
        Card {
            title: "バックアップ"
            RowLayout {
                Button { text: "今すぐ作成"; onClicked: page.app.job("バックアップ", ["backup"]) }
                Button { text: "復元"; onClicked: restore.open() }
            }
            Txt { Layout.fillWidth: true; text: "更新に成功した日ごとに自動で作成し、直近7世代を残します。APIキーは含みません。" }
        }
        Card {
            title: "ログと診断"
            Txt { Layout.fillWidth: true; text: "処理、通信、エラーを1日1ファイルで30日分残します。APIキーは記録しません。\n保存先: " + (page.log ? page.log.directory : "—") }
            Flow {
                Layout.fillWidth: true
                spacing: 8
                Button { text: "ログのフォルダを開く"; enabled: !!page.log; onClicked: Qt.openUrlExternally("file://" + encodeURI(page.log.directory)) }
                Button { text: "診断用ファイルを保存"; onClicked: { report.currentFile = report.currentFolder + "/stockrank-diagnosis.txt"; report.open() } }
            }
            Txt { font.bold: true; text: page.log && page.log.entries.length ? "最近の警告とエラー" : "警告とエラーはありません" }
            Repeater {
                model: page.log ? page.log.entries.slice().reverse() : []
                Txt {
                    required property var modelData
                    Layout.fillWidth: true
                    text: page.app.clock(modelData.at) + "　" + [modelData.program, modelData.event, modelData.path, modelData.status, modelData.code, modelData.message || modelData.raw].filter(v => v).join("　")
                }
            }
        }
        Item { height: 12 }
    }
    // ~/.local は隠しフォルダで選択画面に出ないため、入力済みの場所か ~/.local/share から開く。
    // Qtの選択画面は2回目以降の currentFolder を無視するため、開くたびに作る。
    function choose(manual) {
        const d = dir.text.trim(), at = { manual: manual }
        if (d.startsWith("/")) at.currentFolder = "file://" + d.split("/").map(encodeURIComponent).join("/")
        else if (!manual) at.currentFolder = StandardPaths.writableLocation(StandardPaths.GenericDataLocation)
        const f = picker.createObject(page, at)
        f.open()
        return f
    }
    function picked(d, manual) {
        if (!manual) { dir.text = d; return }
        page.app.call(["import", "--dir", d, "--preview"], function (ok, v) { if (ok) { page.preview = { dir: d, v: v }; confirm.open() } })
    }
    function chooseDb() {
        const d = dbPath.text.trim(), at = {}
        if (d.startsWith("/")) at.currentFolder = "file://" + d.split("/").slice(0, -1).map(encodeURIComponent).join("/")
        const f = dbPicker.createObject(page, at)
        f.open()
        return f
    }
    Component {
        id: dbPicker
        FileDialog {
            title: "株価DB"
            nameFilters: ["SQLite (*.db *.sqlite *.sqlite3)", "すべてのファイル (*)"]
            onAccepted: { dbPath.text = page.app.local(selectedFile); destroy() }
            onRejected: destroy()
        }
    }
    Component {
        id: picker
        FolderDialog {
            required property bool manual
            onAccepted: { page.picked(page.app.local(selectedFolder), manual); destroy() }
            onRejected: destroy()
        }
    }
    Dialog {
        id: confirm
        parent: Overlay.overlay
        anchors.centerIn: parent
        width: 520
        modal: true
        title: "CSVの取込確認"
        footer: DialogButtonBox {
            Button { text: "取り込む"; DialogButtonBox.buttonRole: DialogButtonBox.AcceptRole }
            Button { text: "やめる"; DialogButtonBox.buttonRole: DialogButtonBox.RejectRole }
        }
        onAccepted: page.app.job("取込", ["import", "--dir", page.preview.dir])
        Txt {
            width: parent.width
            text: page.preview ? "期間 " + (page.preview.v.from || "—") + " 〜 " + (page.preview.v.to || "—") + "（" + page.preview.v.days + "営業日）\ncalendar.csv " + (page.preview.v.counts.calendar || 0) + "行　Date, HolDiv\nmaster.csv " + (page.preview.v.counts.master || 0)
                + "行　Date, Code, CoName, Mkt, S33, ProdCat\nbars.csv " + (page.preview.v.counts.bars || 0) + "行　Date, Code, O, H, L, C, Vo, Va, AdjFactor\n"
                + (page.preview.v.incomplete.length ? "\n検査で止まる日が" + page.preview.v.incomplete.length + "日あります。最初の理由:\n" + page.preview.v.incomplete[0].error : "\n検査の問題はありません。") : ""
        }
    }
    FileDialog {
        id: report
        fileMode: FileDialog.SaveFile
        nameFilters: ["テキスト (*.txt)"]
        // 既存ファイルの上書きは、この保存画面で利用者が確認する。
        onAccepted: page.app.call(["log", "export", "--overwrite", "--output", page.app.local(selectedFile)], function (ok, v) { if (ok) page.app.say("保存しました（記録" + v.entries + "行）") })
    }
    FileDialog {
        id: restore
        title: "復元するバックアップ"
        nameFilters: ["バックアップ (*.sqlite3)"]
        onAccepted: page.app.job("復元", ["restore", "--input", page.app.local(selectedFile)])
    }
}
