import QtQuick
import QtQuick.Controls

// 直近60営業日。陽線は白抜き、陰線は塗り、予測終値はひし形で区別する。
Rectangle {
    id: root
    required property var app
    property var candles: []
    property real target: 0
    property string note: ""
    color: palette.base
    border.color: palette.mid
    Accessible.role: Accessible.Graphic
    Accessible.name: "直近60日のローソク足と予測終値"
    onCandlesChanged: canvas.requestPaint()
    onTargetChanged: canvas.requestPaint()
    Canvas {
        id: canvas
        anchors { fill: parent; margins: 8; bottomMargin: 26 }
        visible: root.candles.length > 0
        onWidthChanged: requestPaint()
        onHeightChanged: requestPaint()
        onPaint: {
            const g = getContext("2d")
            g.reset()
            const c = root.candles, ok = c.filter(v => v.o !== null)
            if (!ok.length) return
            let hi = Math.max(root.target, ...ok.map(v => v.h)), lo = Math.min(root.target, ...ok.map(v => v.l))
            const pad = (hi - lo || hi * 0.01) * 0.06
            hi += pad; lo -= pad
            const right = 78, bottom = height - 20, w = (width - right) / (c.length + 6), y = v => (hi - v) / (hi - lo) * bottom
            g.font = "12px sans-serif"
            g.fillStyle = g.strokeStyle = palette.text
            for (let i = 0; i <= 4; i++) {
                const v = lo + (hi - lo) * i / 4
                g.globalAlpha = 0.15; g.beginPath(); g.moveTo(0, y(v)); g.lineTo(width - right, y(v)); g.stroke()
                g.globalAlpha = 1; g.fillText(root.app.yen(Math.round(v)), width - right + 6, Math.min(bottom, Math.max(11, y(v) + 4)))
            }
            // 横軸の日付。最新日から、文字が重ならない間隔でさかのぼる。年は下の期間に出す。
            g.textAlign = "center"
            for (let i = c.length - 1, step = Math.max(1, Math.ceil(48 / w)); i >= 0; i -= step) {
                const x = (i + 0.5) * w
                g.globalAlpha = 0.15; g.beginPath(); g.moveTo(x, 0); g.lineTo(x, bottom + 4); g.stroke()
                g.globalAlpha = 1; g.fillText(c[i].day.substring(5).replace("-", "/"), Math.max(18, x), height - 3)
            }
            c.forEach((v, i) => {
                if (v.o === null) return
                const x = (i + 0.5) * w, up = v.c >= v.o
                g.strokeStyle = g.fillStyle = up ? root.app.good : root.app.bad
                g.beginPath(); g.moveTo(x, y(v.h)); g.lineTo(x, y(Math.max(v.o, v.c))); g.moveTo(x, y(Math.min(v.o, v.c))); g.lineTo(x, y(v.l)); g.stroke()
                const h = Math.max(1, Math.abs(y(v.o) - y(v.c))), b = Math.max(2, w * 0.6)
                if (up) g.strokeRect(x - b / 2, y(Math.max(v.o, v.c)), b, h); else g.fillRect(x - b / 2, y(Math.max(v.o, v.c)), b, h)
            })
            const x = (c.length + 4.5) * w, t = y(root.target)
            g.fillStyle = palette.text
            g.beginPath(); g.moveTo(x, t - 7); g.lineTo(x + 7, t); g.lineTo(x, t + 7); g.lineTo(x - 7, t); g.fill()
        }
    }
    Txt {
        anchors { bottom: parent.bottom; horizontalCenter: parent.horizontalCenter; bottomMargin: 6 }
        visible: canvas.visible
        text: visible ? root.candles[0].day + " 〜 " + root.candles[root.candles.length - 1].day + "　□陽線　■陰線　◆予測終値 " + root.app.yen(root.target) : ""
    }
    Txt { anchors.centerIn: parent; visible: !canvas.visible; text: "ローソク足: " + (root.note || "データなし") }
}
