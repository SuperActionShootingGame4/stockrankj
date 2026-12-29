import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

ScrollView {
    id: panel
    required property var app
    property var data_: null
    contentWidth: availableWidth
    clip: true
    function load() {
        const a = ["ai", "evaluate", "--top", String(top.value)]
        for (const [k, f] of [["--from", from], ["--to", to], ["--sector", sector]]) if (f.text) a.push(k, f.text)
        if (model_.currentIndex > 0) a.push("--model", model_.currentText)
        app.call(a, function (ok, v) {
            if (!ok) return
            data_ = v
            const now = model_.currentText
            model_.model = ["全モデル"].concat(v.models.map(m => m.model))
            model_.currentIndex = Math.max(0, model_.find(now))
        })
    }
    readonly property var names: ({ base: "一次", codex: "Codex枠", claude: "Claude枠", final: "確定版" })
    readonly property var lines: [
        ["評価済み／対象", s => s.evaluated + "／" + s.count + "件"], ["費用後勝率", s => app.rate(s.win_rate)], ["日別平均", s => app.pct(s.mean)],
        ["一次との差（同じ日）", s => app.pct(s.vs_base) + "・" + s.vs_base_days + "日"], ["最悪の日", s => app.pct(s.worst_day)], ["最悪の1銘柄", s => app.pct(s.worst)],
        ["予測終値の誤差", s => s.mape === null ? "算出不可" : s.mape.toFixed(2) + "%"], ["上昇・非上昇の一致率", s => app.rate(s.direction)],
        ["候補0件の日", s => s.empty_days + "日"], ["評価可能日数", s => s.mean_days + "／" + s.days + "日"],
        ["調査済み比率", s => s.researched_rate === undefined ? "—" : app.rate(s.researched_rate)], ["補正比率", s => s.adjust_rate === undefined ? "—" : app.rate(s.adjust_rate)],
        ["見送り比率", s => s.exclude_rate === undefined ? "—" : app.rate(s.exclude_rate)]]
    ColumnLayout {
        width: panel.availableWidth
        spacing: 10
        Flow {
            Layout.fillWidth: true
            spacing: 8
            TextField { id: from; width: 130; placeholderText: "開始 YYYY-MM-DD" }
            TextField { id: to; width: 130; placeholderText: "終了 YYYY-MM-DD" }
            ComboBox { id: model_; width: 160; model: ["全モデル"]; Accessible.name: "モデル" }
            TextField { id: sector; width: 120; placeholderText: "業種" }
            SpinBox { id: top; from: 1; to: 30; value: 10; editable: true; Accessible.name: "上位件数" }
            Button { text: "集計"; onClicked: panel.load() }
            Button { visible: panel.app.demo; text: "実績を表示（デモ）"; onClicked: panel.app.call(["demo", "outcomes"], () => { panel.app.refresh(); panel.load() }) }
        }
        GridLayout {
            visible: !!panel.data_
            columns: 5
            columnSpacing: 20
            rowSpacing: 6
            Txt { text: "" }
            Repeater { model: ["base", "codex", "claude", "final"]; Txt { required property string modelData; font.bold: true; text: panel.names[modelData] } }
            Repeater {
                model: panel.data_ ? panel.lines.length * 5 : 0
                Txt {
                    required property int index
                    readonly property var line: panel.lines[Math.floor(index / 5)]
                    readonly property var s: index % 5 ? panel.data_.table[["base", "codex", "claude", "final"][index % 5 - 1]] : null
                    text: index % 5 === 0 ? line[0] : s ? line[1](s) : "比較対象なし"
                }
            }
        }
        Txt {
            Layout.fillWidth: true
            visible: !!panel.data_
            text: panel.data_ ? "AI依頼のない日: " + panel.data_.days_without_request + "日" + Object.keys(panel.data_.absent_days).map(k => "　" + panel.names[k] + "の未提出・無効: " + panel.data_.absent_days[k] + "日").join("") : ""
        }
        Card {
            title: "補正した行だけの比較"
            visible: !!panel.data_ && Object.keys(panel.data_.adjust_effect).length > 0
            Repeater {
                model: panel.data_ ? Object.keys(panel.data_.adjust_effect) : []
                Txt {
                    required property string modelData
                    readonly property var e: panel.data_.adjust_effect[modelData]
                    Layout.fillWidth: true
                    text: panel.names[modelData] + "　" + e.count + "行　予測終値の誤差 " + (e.base_error === null ? "算出不可" : e.base_error.toFixed(2) + "% → " + e.adjusted_error.toFixed(2) + "%") + "　方向の一致率 " + panel.app.rate(e.base_direction) + " → " + panel.app.rate(e.adjusted_direction)
                }
            }
        }
        Card {
            title: "見送り提案の銘柄を購入したと仮定した場合"
            visible: !!panel.data_ && panel.data_.excluded.length > 0
            Repeater {
                model: panel.data_ ? panel.data_.excluded : []
                Txt { required property var modelData; text: modelData.day + "　" + panel.names[modelData.slot] + "　" + modelData.name + "　" + (modelData.outcome.trade === null ? modelData.outcome.trade_state : panel.app.pct(modelData.outcome.trade)) }
            }
        }
        Txt { Layout.fillWidth: true; text: "Codex枠・Claude枠の列は、提案をすべて採用したと仮定した成績です。保有期間が重なるため、累積や年率は計算しません。" + (panel.app.demo ? "デモの数値は架空データ1日分の計算例で、AIの予測精度を示すものではありません。" : "") }
    }
}
