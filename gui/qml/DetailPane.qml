import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

ScrollView {
    id: pane
    required property var app
    required property var info
    property var row: null
    property var detail: null
    property bool expanded: false
    signal closed()
    contentWidth: availableWidth
    clip: true

    function open(run) {
        app.call(["detail", "--run-id", run, "--code", row.code], function (ok, v) { if (ok) { detail = v; expanded = true } })
    }
    onRowChanged: if (!row || detail && detail.row.code !== row.code) { detail = null; expanded = false }

    ColumnLayout {
        width: pane.availableWidth
        spacing: 6
        RowLayout {
            Txt { font.bold: true; font.pixelSize: 16; Layout.fillWidth: true; text: pane.row ? "選択中　" + pane.row.name + "（" + pane.row.code + "）" : "銘柄を選択してください" }
            Button {
                visible: !!pane.row
                text: pane.expanded ? "一覧に戻る" : "詳細を表示"
                onClicked: { if (pane.expanded) { pane.expanded = false; pane.detail = null; pane.closed() } else pane.open(pane.info.run_id) }
            }
        }
        Txt {
            visible: !!pane.row
            Layout.fillWidth: true
            text: pane.row ? "1単元の概算は" + pane.app.yen(pane.row.cost) + "（終値×100株。翌朝の約定額は未確定）。費用前予測 " + pane.app.pct(pane.row.trade)
                + "、費用後 " + pane.app.pct(pane.row.net) + "、リスク控除後のスコア " + pane.app.num(pane.row.score)
                + "。20日売買代金の中央値 " + pane.app.yen(pane.row.median) + "。" + (pane.row.reason ? "候補外の理由: " + pane.row.reason + "。" : "")
                + "決算発表や寄り付きの価格変動は別途確認してください。" : ""
        }
        GridLayout {
            visible: pane.expanded && !!pane.detail
            columns: pane.width < 900 ? 1 : 2
            columnSpacing: 16
            Layout.fillWidth: true
            Candles {
                Layout.fillWidth: true
                Layout.preferredHeight: 280
                Layout.preferredWidth: 640
                app: pane.app
                candles: pane.detail ? pane.detail.candles : []
                target: pane.detail ? pane.row.target : 0
                note: pane.detail ? pane.detail.note : ""
            }
            ColumnLayout {
                Layout.alignment: Qt.AlignTop
                Layout.preferredWidth: 420
                Txt { font.bold: true; text: "売買期間の予測に寄与した3要因" }
                Txt { visible: !!pane.detail && !pane.detail.explain; text: "学習係数: デモデータなし" }
                Repeater {
                    model: pane.detail && pane.detail.explain ? pane.detail.explain.B.terms.slice(0, all.checked ? 9 : 3) : []
                    Txt { required property var modelData; text: modelData.name + "　" + (modelData.value * 100).toFixed(4).replace(/^(?!-)/, "+") + "ポイント" }
                }
                Txt {
                    visible: all.checked && !!pane.detail && !!pane.detail.explain
                    text: visible ? "切片　" + (pane.detail.explain.B.intercept * 100).toFixed(4) + "\n合計　" + (pane.detail.explain.B.total * 100).toFixed(4) + "%（費用前予測）" : ""
                }
                CheckBox { id: all; visible: !!pane.detail && !!pane.detail.explain; text: "全要因と切片を表示" }
                Txt { text: "寄与は計算上の内訳で、因果関係を示すものではありません。"; Layout.fillWidth: true }
                Txt { font.bold: true; text: "過去の予測と実績" }
                Repeater {
                    model: pane.detail ? pane.detail.history.slice(0, 8) : []
                    Txt {
                        required property var modelData
                        text: modelData.day + "　" + (modelData.rank ? modelData.rank + "位" : "圏外") + "　費用後予測 " + pane.app.pct(modelData.net)
                            + "　実績 " + (modelData.outcome.trade !== null ? pane.app.pct(modelData.outcome.trade) : modelData.outcome.trade_state)
                    }
                }
            }
        }
    }
}
