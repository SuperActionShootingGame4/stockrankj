import QtQuick
import QtQuick.Controls

// 銘柄名やAIの文章を含むため、書式を解釈しない文字だけの表示にする。
Label {
    textFormat: Text.PlainText
    wrapMode: Text.Wrap
}
