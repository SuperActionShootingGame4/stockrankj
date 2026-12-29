import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

GroupBox {
    default property alias items: body.data
    Layout.fillWidth: true
    id: card
    label: Label { text: card.title; textFormat: Text.PlainText; font.bold: true; font.pixelSize: 15 }
    ColumnLayout {
        id: body
        anchors.fill: parent
        spacing: 8
    }
}
