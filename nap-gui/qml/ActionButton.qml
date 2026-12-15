import QtQuick
import QtQuick.Controls.Basic

Button {
    id: root
    property bool primary: false
    property bool quiet: false
    implicitHeight: 40
    horizontalPadding: 17
    opacity: enabled ? 1 : 0.5
    contentItem: Text {
        text: root.text
        textFormat: Text.PlainText
        color: root.primary ? "#09221e" : (root.quiet ? "#77e0c7" : "#e6ecf3")
        font.pixelSize: 14
        font.weight: Font.DemiBold
        horizontalAlignment: Text.AlignHCenter
        verticalAlignment: Text.AlignVCenter
    }
    background: Rectangle {
        color: root.primary ? (root.down ? "#4ec1a6" : root.hovered ? "#9df6db" : "#74e5c4")
            : root.down ? "#303b46" : root.hovered ? "#293440" : root.quiet ? "transparent" : "#222a36"
        border.width: root.visualFocus ? 2 : root.primary || root.quiet ? 0 : 1
        border.color: root.visualFocus ? "#e5fff9" : "#384453"
        radius: 9
    }
}
