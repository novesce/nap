import QtQuick

// A one-pixel highlight and shadow exchange places when a key is pressed.
Rectangle {
    id: frame
    property bool sunken: false
    property bool framed: false
    property bool accent: false
    property bool focused: false
    readonly property color light: accent ? Qt.tint(Desk.accent, "#96ffffff") : Desk.light
    readonly property color shade: accent ? Qt.darker(Desk.accent, 2.1) : Desk.shade
    readonly property color leading: sunken ? shade : light
    readonly property color trailing: sunken ? light : shade
    color: accent ? Desk.accent : Desk.face
    border.color: Desk.outline
    border.width: framed ? 1 : 0
    Item {
        anchors.fill: parent
        anchors.margins: frame.border.width
        Rectangle { width: parent.width; height: 1; color: frame.leading }
        Rectangle { width: 1; height: parent.height; color: frame.leading }
        Rectangle { anchors.bottom: parent.bottom; width: parent.width; height: 1; color: frame.trailing }
        Rectangle { anchors.right: parent.right; height: parent.height; width: 1; color: frame.trailing }
    }
    Rectangle {
        anchors.fill: parent
        anchors.margins: -3
        visible: frame.focused
        color: "transparent"
        border.color: Desk.focus
        border.width: 2
    }
}
