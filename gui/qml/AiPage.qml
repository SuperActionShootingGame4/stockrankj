import QtQuick
import QtQuick.Controls
import QtQuick.Dialogs
import QtQuick.Layouts

Item {
    id: page
    required property var app
    property var info: ({ rows: [], slots: {}, requests: [] })
    property var diagnosis: null
    property var pending: null
    readonly property var request: info.request || null
    readonly property alias compare: panel
    readonly property alias evaluation: evalPanel
    property alias section: sections.currentIndex

    function load(cb) {
        if (!app.status.run_id) { info = { rows: [], slots: {}, requests: [] }; return }
        app.call(["ai", "compare"], function (ok, v) { if (ok) { info = v; panel.reset(v) } if (cb) cb() })
    }
    function collect(cb) { app.call(["ai", "collect"], function (ok, v) {
        if (ok && v.problems.length) app.say(v.problems[0].receipt_id + ": " + v.problems[0].message, true)
        load(cb)
    }) }
    Connections { target: page.app; function onStatusChanged() { page.load() } }
    // 画面を開いている間は、受付フォルダの変化を拾う。
    Timer { interval: 5000; repeat: true; running: page.visible && !!page.app.status.run_id && sections.currentIndex === 1; onTriggered: {
        page.app.call(["ai", "collect"], function (ok, v) { if (ok && v.added.length) page.load() })
    } }

    ColumnLayout {
        anchors { fill: parent; margins: 12 }
        TabBar {
            id: sections
            Layout.fillWidth: true
            Repeater { model: ["依頼と連携設定", "比較・承認", "精度評価"]; TabButton { required property string modelData; text: modelData } }
            onCurrentIndexChanged: { if (currentIndex === 1) page.collect(); if (currentIndex === 2) evalPanel.load() }
        }
        StackLayout {
            Layout.fillWidth: true
            Layout.fillHeight: true
            currentIndex: sections.currentIndex
            ScrollView {
                id: first
                contentWidth: availableWidth
                clip: true
                ColumnLayout {
                    width: first.availableWidth
                    spacing: 12
                    Card {
                        title: "分析依頼"
                        Txt { visible: !page.app.status.run_id; text: "有効な一次予測がありません。先に更新を実行してください。" }
                        Txt {
                            visible: !!page.app.status.run_id
                            Layout.fillWidth: true
                            text: page.request ? "依頼ID " + page.info.run_id + "　" + page.request.snapshot_id + "（" + ({ active: "公開・受付の対象", cancelled: "取消済み", reissued: "再発行済み", superseded: "失効" }[page.request.state]) + "）\n"
                                + "調査対象期間 " + page.app.clock(page.request.context.news_from) + " より後 〜 " + page.app.clock(page.request.context.news_cutoff) + "\n"
                                + "提案の受付と確定 " + page.app.clock(page.request.context.news_cutoff) + " 〜 " + page.app.clock(page.request.context.entry_at) + " の前\n"
                                + "評価予定 " + page.app.clock(page.request.context.target_at) + "　費用 " + page.request.context.fee_bp + "bp　対象 " + page.request.context.candidates.length + "件"
                                : "この一次版の分析依頼はまだ発行されていません。"
                        }
                        Txt { Layout.fillWidth: true; text: "MCP公開: " + (page.app.demo ? "デモの固定依頼" : page.info.mcp_enabled ? "有効" : "無効") + "　Codex枠: " + (page.info.slots.codex || "—") + "　Claude枠: " + (page.info.slots.claude || "—") }
                        Flow {
                            Layout.fillWidth: true
                            spacing: 8
                            Button { text: "依頼を発行"; visible: !page.request && !page.app.demo; enabled: !!page.app.status.run_id && !page.info.after_open; onClicked: page.app.call(["ai", "publish"], () => page.load()) }
                            Button { text: "再発行"; visible: !!page.request && !page.app.demo; enabled: !page.info.after_open; onClicked: ask.run("新しい依頼版を発行しますか？ 今の依頼への新しい提案と確定は受け付けなくなります。確定済みの採用版は残ります。", ["ai", "publish", "--reissue"]) }
                            Button { text: "依頼を取消"; visible: !!page.request && page.request.state === "active" && !page.app.demo; enabled: !page.info.after_open; onClicked: ask.run("この依頼を取り消しますか？ 確定済みの採用版は残ります。", ["ai", "cancel"]) }
                            Button { text: "指示文をコピー"; onClicked: page.app.copy(page.info.instruction) ; enabled: !!page.info.instruction }
                        }
                        Txt { font.bold: true; visible: !!page.request; text: "AIに渡す項目" }
                        Txt { visible: !!page.request; Layout.fillWidth: true; text: "コード、銘柄名、業種、一次順位、予測終値、費用前予測、日次変動率、依頼の各時刻、費用、リスク係数だけです。残高、保有株、日足の履歴、APIキーは含みません。AIクライアントを通じて外部サービスに送信され得るため、データの利用条件を確認してください。" }
                        Repeater {
                            model: page.request ? page.request.context.candidates : []
                            Txt {
                                required property var modelData
                                Layout.fillWidth: true
                                text: modelData.base_rank + "　" + modelData.code + "　" + modelData.name + "　" + modelData.sector + "　" + page.app.yen(modelData.base_target_yen) + "　" + modelData.base_trade_bp + "bp　σ" + modelData.sigma_bp + "bp"
                            }
                        }
                    }
                    Card {
                        title: "Markdown連携"
                        Txt { Layout.fillWidth: true; text: "MCPを使わないAIに、ファイルで依頼するための機能です。保存したファイルは自動送信しません。" }
                        Flow {
                            Layout.fillWidth: true
                            spacing: 8
                            Button { text: "AI分析用エクスポート"; enabled: !!page.app.status.run_id; onClicked: { save.currentFile = save.currentFolder + "/" + encodeURIComponent(page.info.export_name || "AI分析依頼.md"); save.open() } }
                            ComboBox { id: slot; model: ["Codex枠", "Claude枠"]; Accessible.name: "取込先の比較枠" }
                            Button { text: "AI予測インポート"; enabled: !!page.app.status.run_id; onClicked: pick.open() }
                        }
                    }
                    Card {
                        title: "MCP連携"
                        CheckBox {
                            text: "分析依頼をローカルMCPに公開する"
                            visible: !page.app.demo
                            checked: !!page.info.mcp_enabled
                            onClicked: { page.app.call(["settings", "--set", JSON.stringify({ mcp: checked })], () => page.app.refresh()) }
                        }
                        Txt { Layout.fillWidth: true; text: "交換フォルダ: " + (page.info.directory || "—") }
                        Button { text: "接続を診断"; onClicked: page.app.call(["diagnose", "--clients"], function (ok, v) { if (ok) page.diagnosis = v }) }
                        Repeater {
                            model: page.diagnosis ? ["codex", "claude"] : []
                            ColumnLayout {
                                required property string modelData
                                readonly property var d: page.diagnosis[modelData]
                                Layout.fillWidth: true
                                Txt { font.bold: true; text: modelData === "codex" ? "Codex CLI" : "Claude Code" }
                                Txt { Layout.fillWidth: true; text: "サーバーの自己診断: " + (d.server.ok ? "正常（ツール" + d.server.tools.length + "個、依頼 " + d.server.context + "）" : "異常 " + (d.server.message || "")) + "\nクライアント側の登録: " + d.registered }
                                RowLayout {
                                    TextField { Layout.fillWidth: true; readOnly: true; text: d.command; Accessible.name: "登録コマンド" }
                                    Button { text: "コピー"; onClicked: page.app.copy(d.command) }
                                }
                            }
                        }
                    }
                }
            }
            ComparePanel { id: panel; app: page.app; host: page }
            EvaluationPanel { id: evalPanel; app: page.app }
        }
    }
    FileDialog {
        id: save
        fileMode: FileDialog.SaveFile
        nameFilters: ["Markdown (*.md)"]
        // 既存ファイルの上書きは、この保存画面で利用者が確認する。
        onAccepted: page.app.call(["ai", "export-md", "--overwrite", "--output", page.app.local(selectedFile)], function (ok) { if (ok) { page.app.say("保存しました"); page.load() } })
    }
    FileDialog {
        id: pick
        nameFilters: ["Markdown (*.md *.txt)", "すべてのファイル (*)"]
        onAccepted: page.preview(page.app.local(selectedFile))
    }
    function preview(file) {
        const s = slot.currentIndex ? "claude" : "codex"
        app.call(["ai", "import-md", "--input", file, "--slot", s], function (ok, v) {
            if (!ok) return
            pending = { file: file, slot: s, v: v }
            imported.open()
        })
    }
    Dialog {
        id: imported
        anchors.centerIn: parent
        width: Math.min(page.width - 40, 760)
        height: Math.min(page.height - 40, 560)
        modal: true
        title: "取込内容の確認"
        footer: DialogButtonBox {
            Button { text: "提案として取り込む"; enabled: !!page.pending && page.pending.v.open; DialogButtonBox.buttonRole: DialogButtonBox.AcceptRole }
            Button { text: "やめる"; DialogButtonBox.buttonRole: DialogButtonBox.RejectRole }
        }
        onAccepted: page.app.call(["ai", "import-md", "--input", page.pending.file, "--slot", page.pending.slot, "--queue", "--expected-digest", page.pending.v.digest],
            function (ok) { if (ok) { page.app.say("受け付けました。比較・承認で採否を選んでください"); page.load(() => sections.currentIndex = 1) } })
        ScrollView {
            anchors.fill: parent
            contentWidth: availableWidth
            ColumnLayout {
                width: imported.availableWidth - 16
                Txt { Layout.fillWidth: true; font.bold: true; text: page.pending ? "取込先: " + page.app.slotName(page.pending.slot) + "　経路: Markdown　モデル: " + page.pending.v.review.model_label : "" }
                Txt { Layout.fillWidth: true; visible: !!page.pending && !page.pending.v.open; color: page.app.bad; text: "受付時間外のため、参考の試算だけを表示しています。" }
                Txt { Layout.fillWidth: true; text: page.pending ? page.pending.v.review.market_summary : "" }
                Repeater {
                    model: page.pending ? page.pending.v.preview.rows : []
                    Txt {
                        required property var modelData
                        required property int index
                        readonly property var b: page.pending.v.context.candidates[index]
                        Layout.fillWidth: true
                        text: b.name + "（" + b.code + "）　" + panel.decision(modelData.decision) + "　終値 " + page.app.yen(b.base_target_yen) + " → " + page.app.yen(modelData.target_yen)
                            + "　費用後 " + page.app.pct((b.base_trade_bp - page.pending.v.context.fee_bp) / 10000) + " → " + page.app.pct(modelData.net_bp / 10000)
                    }
                }
            }
        }
    }
    Dialog {
        id: ask
        property var args: []
        property string text: ""
        function run(t, a) { text = t; args = a; open() }
        anchors.centerIn: parent
        width: 460
        modal: true
        title: "確認"
        standardButtons: Dialog.Yes | Dialog.No
        onAccepted: page.app.call(args, () => page.load())
        Txt { width: parent.width; text: ask.text }
    }
}
