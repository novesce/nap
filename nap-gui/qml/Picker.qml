pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Controls.Basic

ComboBox {
    id: root
    property int size: 14
    textRole: "label"
    valueRole: "value"
    implicitHeight: size > 16 ? 44 : 36
    implicitWidth: 180
    leftPadding: 11
    rightPadding: height + 4
    opacity: enabled ? 1 : 0.65
    contentItem: Text {
        text: root.displayText
        textFormat: Text.PlainText
        font.family: Desk.family
        font.pixelSize: root.size
        font.bold: root.size > 16
        color: Desk.text
        renderType: Text.NativeRendering
        elide: Text.ElideRight
        verticalAlignment: Text.AlignVCenter
    }
    background: Bevel {
        color: Desk.paper
        sunken: true
        focused: root.visualFocus
    }
    indicator: Bevel {
        anchors.right: parent.right
        anchors.top: parent.top
        anchors.bottom: parent.bottom
        anchors.margins: 2
        width: root.height - 5
        sunken: root.down
        color: root.hovered ? Desk.hover : Desk.face
        Glyph {
            anchors.centerIn: parent
            kind: "down"
            ink: Desk.ink
            width: 18; height: 18
        }
    }
    delegate: ItemDelegate {
        id: entry
        required property int index
        required property var modelData
        width: ListView.view.width
        height: 32
        highlighted: root.highlightedIndex === index
        contentItem: Text {
            text: entry.modelData.label
            textFormat: Text.PlainText
            font.family: Desk.family
            font.pixelSize: 14
            font.bold: entry.index === root.currentIndex
            renderType: Text.NativeRendering
            color: entry.highlighted ? Desk.selected : Desk.text
            verticalAlignment: Text.AlignVCenter
            elide: Text.ElideRight
        }
        background: Rectangle { color: entry.highlighted ? Desk.accent : Desk.paper }
    }
    popup: Popup {
        y: root.height
        width: root.width
        padding: 3
        margins: 8
        implicitHeight: Math.min(360, contentItem.implicitHeight + 2*padding)
        contentItem: ListView {
            clip: true
            implicitHeight: contentHeight
            model: root.popup.visible ? root.delegateModel : null
            currentIndex: root.highlightedIndex
            ScrollIndicator.vertical: ScrollIndicator {}
        }
        background: Bevel { framed: true }
    }
}
