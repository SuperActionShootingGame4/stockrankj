import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

Item {
    id: panel
    required property var app
    required property var host
    readonly property var info: host.info
    property var choices: ({})
    property var checked: ({})
    property var trial: null
    property string opId: ""
    readonly property bool dirty: JSON.stringify(choices) !== JSON.stringify(info.choices || {})
    readonly property bool closed: !!info.after_open && !app.demo

    function decision(d) { return ({ adjust: "補正", exclude: "見送り提案", unchanged: "確認済み・据え置き", unverified: "未確認" })[d] || d }
    function reset(v) {
        // 編集中は、受付の自動更新で選択を失わない。
        if (dirty && trial === null && Object.keys(choices).length && v.request && v.request.context.run_id === lastRun && v.request.snapshot_id === lastSnap) return
        lastRun = v.run_id || ""; lastSnap = v.request ? v.request.snapshot_id : ""
        choices = Object.assign({}, v.choices || {})
        const c = {}
        for (const k of v.verified || []) c[k] = true
        checked = c
        trial = null
    }
    property string lastRun: ""
    property string lastSnap: ""
    function pick(code, slot) { const c = Object.assign({}, choices); c[code] = slot; choices = c; trial = null }
    function verify(code, on) { const c = Object.assign({}, checked); c[code] = on; checked = c }
    function body(all) {
        const c = {}
        for (const k in info.choices) c[k] = all ? "base" : choices[k]
        return { op_id: opId, run_id: info.run_id, snapshot_id: info.request ? info.request.snapshot_id : null, seq: info.seq, parent: trial ? trial.parent : info.parent,
            choices: c, verified: Object.keys(checked).filter(k => checked[k]).sort(), rounding_ack: ack.checked, digest: trial ? trial.digest : "" }
    }
    function calculate(all, cb) {
        opId = Date.now().toString(36) + "-" + Math.random().toString(36).substring(2)
        ack.checked = false
        app.call(["ai", "try"], function (ok, v) { if (ok) { trial = v; trial.all = all; trialChanged(); if (cb) cb() } }, JSON.stringify(body(all)))
    }
    function confirm() {
        app.call(["ai", "confirm"], function (ok, v) {
            if (!ok) return
            app.say("確定しました（残り" + v.remaining + "件）")
            trial = null
            choices = ({})
            app.refresh()
        }, JSON.stringify(body(trial.all)))
    }
    readonly property var unread: (info.rows || []).filter(r => {
        const s = choices[r.code]
        if (!s || s === "base" || !r[s]) return false
        return ["adjust", "exclude"].indexOf(r[s].review.decision) >= 0 && !checked[r.code]
    })

    ColumnLayout {
        anchors.fill: parent
        spacing: 8
        Txt {
            Layout.fillWidth: true
            text: panel.info.request ? "依頼版 " + panel.info.request.snapshot_id + "　Codex枠: " + panel.info.slots.codex + "　Claude枠: " + panel.info.slots.claude
                + (panel.info.confirmed ? "　確定済み: " + (panel.info.confirmed.kind === "ai" ? "AI見直し版（依頼版 " + panel.info.confirmed.snapshot_id + "）" : "一次版全体") + " " + panel.app.clock(panel.info.confirmed.decided_at) : "　まだ確定していません（一次版を使用）")
                : "分析依頼がありません。"
        }
        Txt { visible: panel.closed; Layout.fillWidth: true; color: panel.app.bad; text: "締切を過ぎました。比較と参考計算だけができます。" }
        ListView {
            id: list
            Layout.fillWidth: true
            Layout.fillHeight: true
            clip: true
            spacing: 6
            model: panel.info.rows
            ScrollBar.vertical: ScrollBar { }
            delegate: Frame {
                id: item
                required property var modelData
                readonly property string choice: panel.choices[modelData.code] || "base"
                readonly property var warnings: (panel.info.warnings || []).filter(w => w.code === modelData.code)
                width: list.width - 14
                background: Rectangle { color: palette.base; border.color: item.choice !== "base" ? palette.highlight : palette.mid; border.width: item.choice !== "base" ? 2 : 1; radius: 4 }
                ColumnLayout {
                    width: parent.width
                    RowLayout {
                        Txt { Layout.fillWidth: true; font.bold: true; text: (item.choice !== "base" ? "● " : "") + item.modelData.base_rank + "位　" + item.modelData.name + "（" + item.modelData.code + "）" }
                        Txt { text: "採用元" }
                        ComboBox {
                            readonly property var slots: ["base"].concat(["codex", "claude"].filter(s => item.modelData[s] && panel.info.proposals[s].state !== "quarantined" && panel.info.proposals[s].state !== "stale"))
                            model: slots.map(panel.app.slotName)
                            currentIndex: Math.max(0, slots.indexOf(item.choice))
                            onActivated: panel.pick(item.modelData.code, slots[currentIndex])
                            Accessible.name: item.modelData.name + "の採用元"
                        }
                        CheckBox {
                            text: "原典を確認した"
                            enabled: item.choice !== "base"
                            checked: !!panel.checked[item.modelData.code]
                            onClicked: panel.verify(item.modelData.code, checked)
                        }
                    }
                    Txt { text: "一次: 予測終値 " + panel.app.yen(item.modelData.base_target_yen) + "　費用後 " + (panel.info.request ? panel.app.pct((item.modelData.base_trade_bp - panel.info.request.context.fee_bp) / 10000) : "") + "　日次変動率 " + (item.modelData.sigma_bp / 100).toFixed(2) + "%" }
                    Repeater {
                        model: ["codex", "claude"]
                        ColumnLayout {
                            id: one
                            required property string modelData
                            readonly property var p: item.modelData[modelData]
                            Layout.fillWidth: true
                            spacing: 2
                            Txt {
                                Layout.fillWidth: true
                                text: panel.app.slotName(one.modelData) + ": " + (one.p ? panel.decision(one.p.review.decision) + "　予測終値 " + panel.app.yen(one.p.preview.target_yen) + "　費用後 " + panel.app.pct(one.p.preview.net_bp / 10000) + "\n　" + one.p.review.reason : panel.info.slots[one.modelData] === "受付済み" ? "受付済み・検査前" : "未提出")
                            }
                            Repeater {
                                model: one.p ? one.p.review.sources : []
                                RowLayout {
                                    required property var modelData
                                    Layout.fillWidth: true
                                    Button { text: "原典を開く"; enabled: !panel.app.demo; onClicked: Qt.openUrlExternally(modelData.url) }
                                    Txt { Layout.fillWidth: true; text: modelData.title + "　" + panel.app.clock(modelData.published_at) + "\n" + modelData.url }
                                }
                            }
                        }
                    }
                    Repeater { model: item.warnings; Txt { required property var modelData; color: panel.app.bad; text: "警告: " + modelData.warning } }
                }
            }
        }
        Frame {
            Layout.fillWidth: true
            visible: !!panel.trial
            ColumnLayout {
                width: parent.width
                Txt {
                    Layout.fillWidth: true
                    font.bold: true
                    text: panel.trial ? "再計算の結果: " + panel.trial.label + "　対象" + panel.trial.targets + "件 → 残り" + panel.trial.remaining + "件" + (panel.trial.kind === "ai" ? "（一次順位31位以下は補充しません）" : "") : ""
                }
                ScrollView {
                    Layout.fillWidth: true
                    Layout.preferredHeight: Math.min(150, result.implicitHeight)
                    clip: true
                    Txt {
                        id: result
                        text: panel.trial ? panel.trial.rows.slice(0, 30).map(r => (r.rank ? r.rank + "位" : "圏外") + "　" + r.name + "　" + panel.app.slotName(r.source) + "　" + panel.app.yen(r.target) + "　費用後 " + panel.app.pct(r.net) + "　スコア " + panel.app.num(r.score)
                            + (r.base_rank !== undefined && r.base_rank !== r.rank ? "　（一次 " + r.base_rank + "位）" : "")).join("\n") : ""
                    }
                }
                CheckBox {
                    id: ack
                    visible: !!panel.trial && panel.trial.rounding.length > 0
                    text: visible ? "丸めの影響で公開値の試算と順位が異なる銘柄を確認した: " + panel.trial.rounding.map(r => r.code + "（" + (r.rank || "圏外") + "／公開値では" + (r.public_rank || "圏外") + "）").join("、") : ""
                }
            }
        }
        Flow {
            Layout.fillWidth: true
            spacing: 8
            Button { text: "選択内容で再計算"; enabled: !!panel.info.request; onClicked: panel.calculate(false) }
            Button {
                text: "この版を確定"
                highlighted: true
                enabled: !!panel.trial && panel.trial.open && !panel.closed && (panel.trial.all || panel.unread.length === 0) && (!ack.visible || ack.checked)
                onClicked: panel.confirm()
            }
            Button { text: "確定前の変更を破棄"; enabled: panel.dirty || !!panel.trial; onClicked: { panel.trial = null; panel.choices = ({}); panel.reset(panel.info) } }
            Button { text: "一次版全体に戻して確定"; enabled: !panel.closed && !!panel.info.confirmed && panel.info.confirmed.kind === "ai"; onClicked: panel.calculate(true, () => panel.confirm()) }
            Txt { visible: panel.unread.length > 0; color: panel.app.bad; text: "原典が未確認: " + panel.unread.map(r => r.name).join("、") }
        }
    }
}
