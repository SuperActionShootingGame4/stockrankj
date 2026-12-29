import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import StockRank

Item {
    id: page
    required property var app
    property var info: ({ rows: [] })
    property string kind: "base"
    property string runId: ""
    property int selection: 0
    property string code: ""
    property string sortText: "順位順"
    readonly property bool empty: !info.run_id
    readonly property bool narrow: width < 900
    readonly property bool free: !app.demo && !!app.settings.settings && app.settings.settings.source === "jquants-free"

    signal loaded()
    function load() {
        const a = ["view", "--kind", kind]
        if (runId) a.push("--run-id", runId)
        if (selection) a.push("--selection", String(selection))
        const y = table.contentY, x = table.contentX
        app.call(a, function (ok, v) {
            if (!ok) return
            info = v
            model.load(JSON.stringify(v.rows))
            const s = JSON.parse(model.sectors())
            sector.model = ["全業種"].concat(s)
            if (!top.touched && v.settings) {
                top.currentIndex = Math.max(0, top.values.indexOf(v.settings.top))
                budget.text = v.settings.budget ? String(v.settings.budget) : ""
            }
            apply()
            // 選択行とスクロール位置を復元する。
            select(Math.max(0, model.findCode(code)))
            table.contentY = y
            table.contentX = x
            loaded()
        })
    }
    function apply() {
        const m = ["", "0111", "0112", "0113"][market.currentIndex]
        model.filter(search.text, m, sector.currentIndex > 0 ? sector.currentText : "", Number(budget.text) || 0,
            star.checked, top.values[top.currentIndex], outside.checked)
        select(model.findCode(code))
    }
    function reset() {
        search.clear(); market.currentIndex = 0; sector.currentIndex = 0; budget.clear()
        star.checked = false; top.touched = true; top.currentIndex = 3; outside.checked = false
        apply()
    }
    function select(row) {
        const r = JSON.parse(model.rowJson(row))
        table.current = r ? row : -1
        code = r ? r.code : code
        pane.row = r
    }
    function show(run, sel, k) { runId = run || ""; selection = sel || 0; kind = k; load(); app.page = 0 }
    function openDetail() { if (pane.row) pane.open(info.run_id) }
    Connections { target: page.app; function onChanged() { page.runId = ""; page.selection = 0; page.load() } }
    RankModel { id: model }

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: 12
        spacing: 8
        RowLayout {
            spacing: 12
            ButtonGroup { id: kinds }
            Button { text: "一次"; visible: !page.empty; checkable: true; checked: page.kind === "base"; ButtonGroup.group: kinds; onClicked: { page.kind = "base"; page.selection = 0; page.load() } }
            Button { text: "最終"; visible: !page.empty; checkable: true; checked: page.kind === "final"; ButtonGroup.group: kinds; onClicked: { page.kind = "final"; page.load() } }
            Txt {
                Layout.fillWidth: true
                font.bold: true
                text: page.empty ? "" : [page.info.day.replace(/-/g, "/") + " 基準", "買付想定 " + page.info.buy_day.substring(5).replace("-", "/"),
                    "評価予定 " + page.info.eval_day.substring(5).replace("-", "/"), "更新完了 " + page.info.decided_at.substring(11, 16),
                    "候補" + page.info.count + "件"].join("　｜　")
            }
            Button {
                visible: !page.app.demo && !page.free
                text: "今すぐ更新"
                enabled: !page.app.jobTag
                onClicked: page.app.job("更新", ["daily"])
            }
        }
        Txt {
            Layout.fillWidth: true
            visible: !page.empty
            color: page.info.state === "寄り付き経過・参考" || page.runId ? page.app.bad : palette.windowText
            text: page.empty ? "" : [page.runId ? "過去の版を表示中" : page.info.state, page.info.label]
                .concat(page.kind === "final" && page.info.final_kind === "ai"
                    ? ["確定 " + page.app.clock(page.info.selection_at), "依頼版 " + page.info.selection_snapshot, "未確認" + page.info.unverified + "件"]
                    : page.kind === "final" && page.info.final_kind === "base" ? ["一次版を使用"] : [])
                .concat(["提案受付 " + page.app.clock(page.info.window.news_cutoff) + "〜" + page.info.window.entry_at.substring(11, 16)])
                .concat(page.info.status.warnings.filter(w => !w.startsWith("寄り付き"))).join("　｜　")
        }
        Flow {
            Layout.fillWidth: true
            visible: !page.empty
            spacing: 8
            TextField { id: search; placeholderText: "コード・銘柄名"; width: 160; onTextEdited: page.apply(); Accessible.name: "検索" }
            ComboBox { id: market; width: 140; model: ["全市場", "プライム", "スタンダード", "グロース"]; onActivated: page.apply(); Accessible.name: "市場" }
            ComboBox { id: sector; width: 170; model: ["全業種"]; onActivated: page.apply(); Accessible.name: "業種" }
            TextField { id: budget; placeholderText: "予算（円／1単元）"; width: 150; validator: IntValidator { bottom: 1 } onTextEdited: page.apply(); Accessible.name: "予算" }
            ComboBox {
                id: top
                property bool touched: false
                readonly property var values: [10, 20, 50, 0]
                width: 110
                model: ["上位10件", "上位20件", "上位50件", "全候補"]
                onActivated: { touched = true; page.apply() }
                Accessible.name: "表示件数"
            }
            CheckBox { id: star; text: "お気に入り"; onToggled: page.apply() }
            CheckBox { id: outside; text: "圏外も表示"; onToggled: page.apply() }
            Txt { text: "並び: " + page.sortText; height: search.height; verticalAlignment: Text.AlignVCenter }
        }

        // 初回の案内
        Item {
            visible: page.empty
            Layout.fillWidth: true
            Layout.fillHeight: true
            ColumnLayout {
            anchors.centerIn: parent
            spacing: 12
            Txt { text: "まだ順位がありません"; font.pixelSize: 22 }
            Txt {
                text: page.free ? "J-Quants Freeは過去検証専用で、買い候補は作れません。\n「設定」で履歴を同期し、「履歴・検証」の「過去検証」を使ってください。"
                    : "画面の確認だけならデモを、実際に使うにはデータ源を選んでください。"
            }
            RowLayout {
                Button { text: "デモを見る"; onClicked: page.app.enterDemo(true) }
                Button { text: "CSV・APIを設定"; onClicked: page.app.page = 3 }
            }
            }
        }
        SplitView {
            visible: !page.empty
            Layout.fillWidth: true
            Layout.fillHeight: true
            orientation: Qt.Vertical
            Item {
                SplitView.fillHeight: true
                clip: true
                SplitView.minimumHeight: 140
                Rectangle { anchors.fill: parent; color: palette.base; border.color: palette.mid }
                Row {
                    id: head
                    x: 1 - table.contentX
                    z: 2
                    Repeater {
                        model: table.widths.length
                        Button {
                            required property int index
                            visible: table.widthOf(index) > 0
                            width: table.widthOf(index)
                            height: 32
                            flat: false
                            text: model_title(index)
                            function model_title(i) { return model.title(i) }
                            onClicked: page.sortText = model.sortBy(index)
                            Accessible.name: text + "で並べ替え"
                        }
                    }
                }
                TableView {
                    id: table
                    property int current: -1
                    readonly property var widths: [36, 48, 72, 150, 104, 150, 96, 104, 108, 100, 76, 84, 116, 104, 84, 76, 130]
                    function widthOf(c) { return (c === 14 || c === 15) && page.kind !== "final" ? 0 : c === 16 && !outside.checked ? 0 : widths[c] }
                    anchors { fill: parent; topMargin: 32; margins: 1 }
                    clip: true
                    model: model
                    boundsBehavior: Flickable.StopAtBounds
                    columnWidthProvider: widthOf
                    rowHeightProvider: () => 30
                    ScrollBar.vertical: ScrollBar { }
                    ScrollBar.horizontal: ScrollBar { }
                    focus: true
                    activeFocusOnTab: true
                    Accessible.role: Accessible.Table
                    Accessible.name: "買い候補の順位表"
                    Keys.onDownPressed: move(1)
                    Keys.onUpPressed: move(-1)
                    Keys.onReturnPressed: page.openDetail()
                    Keys.onEnterPressed: page.openDetail()
                    function move(d) {
                        const r = Math.max(0, Math.min(rows - 1, current + d))
                        page.select(r)
                        positionViewAtRow(r, TableView.Contain)
                    }
                    Connections { target: page; function onKindChanged() { table.forceLayout() } }
                    Connections { target: outside; function onCheckedChanged() { table.forceLayout() } }
                    delegate: Rectangle {
                        required property int row
                        required property int column
                        required property string display
                        required property int sign
                        readonly property bool picked: row === table.current
                        implicitHeight: 30
                        color: picked ? palette.highlight : row % 2 ? palette.alternateBase : palette.base
                        Txt {
                            anchors { fill: parent; leftMargin: 8; rightMargin: 8 }
                            text: parent.display
                            elide: Text.ElideRight
                            wrapMode: Text.NoWrap
                            verticalAlignment: Text.AlignVCenter
                            horizontalAlignment: parent.column === 1 || (parent.column >= 6 && parent.column <= 13) || parent.column === 15 ? Text.AlignRight : Text.AlignLeft
                            color: parent.picked ? palette.highlightedText : parent.sign > 0 ? page.app.good : parent.sign < 0 ? page.app.bad : palette.text
                        }
                        TapHandler {
                            onTapped: {
                                table.forceActiveFocus()
                                page.select(row)
                                if (column === 0) {
                                    const r = pane.row
                                    page.app.call(["favorite", "--code", r.code, r.favorite ? "--off" : "--on"], () => page.load())
                                }
                            }
                            onDoubleTapped: if (column !== 0) page.openDetail()
                        }
                    }
                }
                ColumnLayout {
                    anchors.centerIn: parent
                    visible: table.rows === 0
                    Txt {
                        Layout.alignment: Qt.AlignHCenter
                        font.pixelSize: 18
                        text: model.total > 0 ? "絞り込み結果0件" : page.kind === "final" && page.info.final_kind === "ai" ? "最終候補なし" : page.info.final_kind === "none" && page.kind === "final" ? page.info.label : "本日の候補なし"
                    }
                    Button { Layout.alignment: Qt.AlignHCenter; visible: model.total > 0; text: "条件解除"; onClicked: page.reset() }
                }
            }
            DetailPane {
                id: pane
                app: page.app
                info: page.info
                SplitView.preferredHeight: expanded ? 460 : 150
                SplitView.minimumHeight: 100
                onClosed: table.forceActiveFocus()
            }
        }
    }
    property alias searchText: search.text
}
