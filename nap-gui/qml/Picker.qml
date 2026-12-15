import QtQuick
import QtQuick.Controls.Basic

ComboBox {
    id: root
    property int size: 14
    textRole: "label"
    valueRole: "value"
    implicitHeight: size > 16 ? 54 : 41
    implicitWidth: 180
    leftPadding: 14
    rightPadding: 35
    opacity: enabled ? 1 : 0.6
    contentItem: Text {
        text: root.displayText
        textFormat: Text.PlainText
        font.pixelSize: root.size
        font.weight: root.size > 16 ? Font.DemiBold : Font.Medium
        color: "#f1f5fa"
        elide: Text.ElideRight
        verticalAlignment: Text.AlignVCenter
    }
    background: Rectangle {
        color: root.hovered ? "#27313c" : "#202833"
        border.color: root.visualFocus || root.down ? "#72e4c4" : "#354050"
        radius: 9
    }
    indicator: Glyph {
        anchors.right: parent.right
        anchors.rightMargin: 12
        anchors.verticalCenter: parent.verticalCenter
        kind: "down"
        ink: "#aab8ca"
        width: 18
        height: 18
    }
    delegate: ItemDelegate {
        required property int index
        required property var modelData
        width: ListView.view.width
        height: 40
        highlighted: root.highlightedIndex === index
        contentItem: Text {
            text: modelData.label
            textFormat: Text.PlainText
            font.pixelSize: 14
            color: index === root.currentIndex ? "#80e7cb" : "#e6edf4"
            verticalAlignment: Text.AlignVCenter
            elide: Text.ElideRight
        }
        background: Rectangle {
            color: parent.highlighted ? "#32404b" : "transparent"
            radius: 6
        }
    }
    popup: Popup {
        y: root.height + 5
        width: root.width
        padding: 5
        margins: 8
        implicitHeight: Math.min(356, contentItem.implicitHeight + 2*padding)
        contentItem: ListView {
            clip: true
            implicitHeight: contentHeight
            model: root.popup.visible ? root.delegateModel : null
            currentIndex: root.highlightedIndex
            ScrollIndicator.vertical: ScrollIndicator {}
        }
        background: Rectangle {
            color: "#202833"
            border.color: "#44505c"
            radius: 10
        }
    }
}
