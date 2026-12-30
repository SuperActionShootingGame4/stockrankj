import QtQuick
import QtQuick.Controls
import QtQuick.Dialogs
import QtQuick.Layouts

Item {
    id: page
    required property var app
    property var info: null
    property var result: null
    property alias section: tabs.currentIndex
    function load() {
        const a = ["history", "--top", String(top.value)]
        if (from.text) a.push("--from", from.text)
        if (to.text) a.push("--to", to.text)
        app.call(a, function (ok, v) { if (ok) info = v })
    }
    function summary(s) {
        if (!s) return ""
        return "費用後勝率 " + app.rate(s.win_rate) + "（評価済み" + s.evaluated + "／対象" + s.count + "件）　日別平均 " + app.pct(s.mean) + "　最悪の日 " + app.pct(s.worst_day)
            + "\n比較対象との差 " + app.pct(s.difference) + "（" + s.difference_days + "日）　予測終値の誤差 " + (s.mape === null ? "算出不可" : s.mape.toFixed(2) + "%（終値のままの予測 " + s.naive_mape.toFixed(2) + "%）")
            + "\n対象" + s.days + "日　候補0件 " + s.empty_days + "日　" + Object.keys(s.states).map(k => k + " " + s.states[k] + "件").join("　")
    }
    // 変動率の下限を使った検証だけ、一覧と結果で区別できるようにする。
    function limit(p) {
        const m = /min_sigma=([^;]+)/.exec(p.conditions || "")
        return m ? "　変動率の下限 " + Number((Number(m[1]) * 100).toFixed(4)) + "%" : ""
    }
    Connections { target: page.app; function onChanged() { page.load() } }
    ColumnLayout {
        anchors { fill: parent; margins: 12 }
        spacing: 8
        RowLayout {
            TextField { id: from; Layout.preferredWidth: 140; placeholderText: "開始 YYYY-MM-DD" }
            TextField { id: to; Layout.preferredWidth: 140; placeholderText: "終了 YYYY-MM-DD" }
            Txt { text: "上位" }
            SpinBox { id: top; from: 1; to: 100; value: 10; editable: true; Accessible.name: "上位件数" }
            Button { text: "表示"; onClicked: page.load() }
            Item { Layout.fillWidth: true }
        }
        TabBar { id: tabs; Layout.fillWidth: true; Repeater { model: ["実運用", "過去検証"]; TabButton { required property string modelData; text: modelData } } }
        StackLayout {
            currentIndex: tabs.currentIndex
            Layout.fillWidth: true
            Layout.fillHeight: true
            ColumnLayout {
                Txt { Layout.fillWidth: true; text: page.info ? page.summary(page.info.live.summary) : "" }
                Txt { font.bold: true; text: "保存した版（選ぶと当時の順位を表示）" }
                ListView {
                    id: runs
                    Layout.fillWidth: true
                    Layout.fillHeight: true
                    clip: true
                    model: page.info ? page.info.runs : []
                    ScrollBar.vertical: ScrollBar { }
                    delegate: ItemDelegate {
                        required property var modelData
                        readonly property var sels: page.info.selections.filter(s => s.run_id === modelData.run_id)
                        readonly property var day: page.info.live.days.find(d => d.day === modelData.day && modelData.fixed_run === modelData.run_id)
                        width: runs.width - 14
                        height: line.implicitHeight + chips.implicitHeight + 16
                        onClicked: page.app.ranking.show(modelData.run_id, 0, "base")
                        contentItem: ColumnLayout {
                            Txt {
                                id: line
                                Layout.fillWidth: true
                                text: modelData.day + "　確定 " + page.app.clock(modelData.decided_at) + "　候補" + modelData.candidates + "件　" + (modelData.mode === "late" ? "締切後・検証用" : modelData.active ? "有効版" : "旧版")
                                    + (modelData.fixed_run === modelData.run_id ? "　【評価対象】" : "") + (day ? "　日別平均 " + page.app.pct(day.mean) + "（評価済み" + day.evaluated + "／" + day.count + "件）" : "")
                            }
                            Flow {
                                id: chips
                                Layout.fillWidth: true
                                spacing: 6
                                Repeater {
                                    model: sels
                                    Button {
                                        required property var modelData
                                        text: (modelData.kind === "ai" ? "AI見直し版" : "一次へ復元") + " " + page.app.clock(modelData.decided_at).substring(11) + "・残り" + modelData.remaining + "件"
                                        onClicked: page.app.ranking.show(modelData.run_id, modelData.id, "final")
                                    }
                                }
                            }
                        }
                    }
                }
                Txt { visible: !!page.info && page.info.missing.length > 0; Layout.fillWidth: true; text: page.info ? "実運用版のない日: " + page.info.missing.map(m => m.day + (m.state === "held" ? "（復元のため評価保留）" : "")).join("、") : "" }
            }
            ScrollView {
                id: back
                contentWidth: availableWidth
                clip: true
                ColumnLayout {
                    width: back.availableWidth
                    Txt { Layout.fillWidth: true; text: page.app.demo ? "デモでは過去検証を利用できません。" : page.info && page.info.backtest_range ? "検証できる基準日: " + page.info.backtest_range[0] + " 〜 " + page.info.backtest_range[1] : "過去検証には322営業日以上の市場データが必要です。" }
                    Flow {
                        Layout.fillWidth: true
                        spacing: 8
                        enabled: !!page.info && !!page.info.backtest_range
                        TextField { id: bf; width: 130; placeholderText: "開始基準日" }
                        TextField { id: bt; width: 130; placeholderText: "終了基準日" }
                        TextField { id: split; width: 190; placeholderText: "条件選択の終了日（任意）" }
                        TextField { id: fee; width: 110; placeholderText: "費用 bp"; validator: IntValidator { bottom: 0; top: 500 } }
                        TextField { id: still; width: 160; placeholderText: "変動率の下限 %（任意）"; validator: DoubleValidator { bottom: 0; top: 10 } Accessible.name: "日次変動率の下限" }
                        Button {
                            text: "検証を実行"
                            onClicked: {
                                const a = ["backtest", "--from", bf.text || page.info.backtest_range[0], "--to", bt.text || page.info.backtest_range[1], "--top", String(top.value)]
                                if (split.text) a.push("--select-until", split.text)
                                if (fee.text) a.push("--fee", fee.text)
                                if (still.text) a.push("--min-volatility", still.text)
                                page.app.job("過去検証", a, function (ok, v) { if (ok) page.result = v })
                            }
                        }
                    }
                    Card {
                        visible: !!page.result
                        title: page.result ? "検証結果 " + page.result.params.from + " 〜 " + page.result.params.to + page.limit(page.result.params) + (page.result.exploratory ? "（探索用: 評価期間を見た後の条件変更）" : "") : ""
                        Txt { Layout.fillWidth: true; text: page.result ? page.summary(page.result.summary) : "" }
                        Button {
                            text: "AI分析用に保存"
                            onClicked: {
                                const p = page.result.params
                                save.resultId = page.result.id
                                save.currentFile = save.currentFolder + "/backtest_" + p.from + "_" + p.to + ".json"
                                save.open()
                            }
                        }
                        Txt { Layout.fillWidth: true; text: "日別の成績と上位銘柄の予測・実績をJSONで保存します。自動送信はしません。外部のAIに渡す前に、データの利用条件を確認してください。" }
                        Txt { Layout.fillWidth: true; visible: !!page.result && !!page.result.evaluation_period; text: visible ? "【条件を選ぶ期間】\n" + page.summary(page.result.selection_period) + "\n【最終評価の期間】\n" + page.summary(page.result.evaluation_period) : "" }
                        Txt { Layout.fillWidth: true; text: page.result ? "後日取得したデータを使った日: " + page.result.later_version_days + "日。" + page.result.note + "。" : "" }
                        Repeater {
                            model: page.result ? page.result.days.slice(0, 120) : []
                            Txt { required property var modelData; Layout.fillWidth: true; text: modelData.day + "　" + (modelData.metrics ? "候補" + modelData.metrics.count + "件　日別平均 " + page.app.pct(modelData.metrics.mean) + "　差 " + page.app.pct(modelData.metrics.difference) : "計算不能: " + modelData.message) }
                        }
                    }
                    Card {
                        title: "以前の検証"
                        visible: !!page.info && page.info.backtests.length > 0
                        Repeater {
                            model: page.info ? page.info.backtests : []
                            Button {
                                required property var modelData
                                readonly property var p: JSON.parse(modelData.params)
                                text: page.app.clock(modelData.at) + "　" + p.from + " 〜 " + p.to + "　上位" + p.top + "件" + page.limit(p) + (modelData.exploratory ? "　探索用" : "")
                                onClicked: page.app.call(["backtest-result", "--id", String(modelData.id)], function (ok, v) { if (ok) page.result = v })
                            }
                        }
                    }
                }
            }
        }
    }
    FileDialog {
        id: save
        property int resultId: 0
        fileMode: FileDialog.SaveFile
        defaultSuffix: "json"
        nameFilters: ["JSON (*.json)"]
        // 既存ファイルの上書きは、この保存画面で利用者が確認する。
        onAccepted: page.app.call(["backtest-result", "--id", String(resultId), "--overwrite", "--output", page.app.local(selectedFile)], function (ok, v) { if (ok) page.app.say("保存しました（" + v.days + "日分）") })
    }
}
