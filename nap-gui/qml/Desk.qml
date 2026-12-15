pragma Singleton
import QtQuick

// Qt supplies the active desktop palette, including runtime color changes.
// The CDE scheme also has a workspace color outside QPalette's roles.
QtObject {
    readonly property SystemPalette system: SystemPalette { colorGroup: SystemPalette.Active }
    readonly property bool solaris: system.window.toString() === "#adb5c6" &&
                                    system.highlight.toString() === "#b24d7a"
    readonly property var families: Qt.fontFamilies()
    readonly property string family: solaris && families.includes("Solaris CDE Pixel")
        ? "Solaris CDE Pixel" : Qt.font({}).family
    readonly property string mono: solaris && families.includes("Solaris CDE Pixel Mono")
        ? "Solaris CDE Pixel Mono" : "monospace"
    readonly property color face: system.window
    readonly property color ink: system.windowText
    readonly property color paper: system.base
    readonly property color text: system.text
    readonly property color muted: solaris ? "#343447" : Qt.tint(face, Qt.alpha(ink, 0.78))
    readonly property color accent: solaris ? "#b54a7b" : system.highlight
    readonly property color selected: system.highlightedText
    readonly property color hover: solaris ? "#c5cbda" : Qt.tint(face, Qt.alpha(accent, 0.16))
    readonly property color light: solaris ? "#dedee7" : system.light
    readonly property color shade: solaris ? "#5a636b" : system.dark
    readonly property color outline: solaris ? "#29294a" : system.shadow
    readonly property color panel: solaris ? "#63639c" : Qt.darker(system.highlight, 1.8)
    readonly property color focus: solaris ? "#342661" : ink
    readonly property color value: solaris ? "#29294a" : Qt.darker(panel, 1.7)
}
