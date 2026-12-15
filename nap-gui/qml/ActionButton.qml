import QtQuick
import QtQuick.Controls.Basic

Button {
    id: root
    property bool primary: false
    property bool quiet: false
    property string glyph: ""
    implicitHeight: 36
    horizontalPadding: 15
    opacity: enabled ? 1 : 0.55
    hoverEnabled: true
    contentItem: Item {
        implicitWidth: root.glyph ? 18 : label.implicitWidth
        implicitHeight: 19
        Text {
            id: label
            anchors.centerIn: parent
            anchors.verticalCenterOffset: root.down ? 1 : 0
            text: root.text
            textFormat: Text.PlainText
            color: root.primary ? Desk.selected : Desk.ink
            font.family: Desk.family
            font.pixelSize: 14
            font.bold: true
            renderType: Text.NativeRendering
        }
        Glyph {
            visible: !!root.glyph
            kind: root.glyph
            ink: Desk.ink
            anchors.centerIn: parent
            width: 18; height: 18
        }
    }
    background: Bevel {
        accent: root.primary
        color: accent ? (root.hovered ? Qt.darker(Desk.accent, 1.12) : Desk.accent) :
               root.hovered ? Desk.hover : Desk.face
        sunken: root.down
        framed: !root.primary && !root.quiet
        focused: root.visualFocus
    }
}
