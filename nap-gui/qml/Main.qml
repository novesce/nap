import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import QtQuick.Dialogs as Dialogs

ApplicationWindow {
    id: win
    property var bridge: controller
    visible: true
    width: 1040
    height: 742
    minimumWidth: 850
    minimumHeight: 630
    title: "NAP — Novesce Audio Processor"
    color: "#10151d"
    font.pixelSize: 14
    background: Rectangle { color: "#10151d" }
    palette.window: "#19212c"
    palette.windowText: "#eef3f9"
    palette.buttonText: "#eef3f9"
    palette.button: "#222c39"
    palette.base: "#17202a"
    palette.highlight: "#74e5c4"
    palette.text: "#eef3f9"
    palette.highlightedText: "#11191e"

    readonly property color muted: "#a2b0c3"
    readonly property color mint: "#74e5c4"
    readonly property color line: "#2b3542"
    property var view: ({outputs:[],presets:[],selected:"auto",active:"",preset:"",overrides:{},live:{},backend:"CUDA"})
    property string action: ""
    property string scope: ""
    // Keep following playback across a disconnect, unless the user explicitly
    // selected All devices or is configuring another device.
    property bool followPlayback: true
    property string staged: ""
    property string profile: ""
    property string response: ""
    property var preview: null
    property string notice: ""
    property bool failure: false
    property bool failedRefresh: false
    property bool initialized: false
    readonly property bool busy: action !== "" && action !== "refresh"
    readonly property var output: view.outputs.find(o => o.id === scope)
    readonly property var hardware: view.outputs.find(o => o.id === view.active)
    readonly property bool custom: !!scope && !!view.overrides[scope]
    readonly property int overrideCount: Object.keys(view.overrides).length
    readonly property string assigned: view.overrides[scope] || view.preset
    readonly property string desired: staged || assigned
    readonly property var selected: view.presets.find(p => p.id === desired)
    readonly property bool online: !!hardware && !!view.live.preset
    readonly property bool currentScope: !!scope && scope === view.active
    readonly property bool onRoute: online && view.is_default !== false
    readonly property bool applying: action === "assign" || action === "reset" || action === "accept" || action === "compare" || view.live.switching === "1"
    readonly property bool liveSelection: onRoute && !applying && desired === view.live.preset
    readonly property bool inScope: scope ? currentScope : !view.overrides[view.active]
    readonly property bool bypassed: view.live.preset === "bypass"
    readonly property var profiles: [
        {value:"headphones",label:"Headphones"}, {value:"earbuds",label:"Earbuds"},
        {value:"laptop",label:"Laptop speakers"}, {value:"speakers",label:"Speakers"}
    ]
    readonly property var devices: [{id:"",name:"All devices",profile:"all"}].concat(view.outputs)
    readonly property var unavailable: view.unavailable || []
    readonly property var blockedPin: unavailable.find(o => o.id === view.selected)
    function blockedReason(o) {
        const reason = o.reason === "call-mode" ? "Call mode" : "Stereo required"
        return reason + (o.codec ? " (" + o.codec + ")" : "")
    }
    readonly property var playback: [{label:"Automatic",value:"auto"}].concat(
        view.outputs.map(o => ({label:pretty(o),value:o.id})))
    readonly property var catalog: view.presets.map(p => ({label:presetName(p.id),value:p.id}))
    readonly property bool canAnalyze: !!selected && !selected.bypass && !selected.name.startsWith("NAP Tune")
    function pretty(o) {
        if (!o) return ""
        if (o.profile === "laptop") return "Laptop speakers"
        const name = o.name.split(" · ")[0]
        return name.replace(" Analog Stereo","").replace(" Digital Stereo (HDMI)","")
    }
    function presetName(id) {
        const p = view.presets.find(p => p.id === id)
        if (!p) return id || "—"
        const basic = p.name.replace(/^NAP /,"")
        return p.id.startsWith("tuned-") ? basic + "  ·  " + id.slice(-4) : basic
    }
    function choose(id, follow = false) {
        scope = id
        followPlayback = follow || currentScope
        staged = ""
        profile = output && output.profile !== "unknown" ? output.profile : ""
        response = ""
        preview = null
        notice = ""
    }
    function assign(all) {
        request({action:"assign",device:scope,preset:desired,all:all})
    }
    function selectPreset(index) {
        if (index < 0 || index >= catalog.length || busy) return
        staged = catalog[index].value
        preview = null
        if (!scope && overrideCount) replace.open()
        else assign(false)
    }
    function complete(result, previous) {
        // A queued action will return a newer snapshot. Retain its target.
        if (previous === "refresh" && (busy || replace.visible)) return
        if (result.error) {
            if (previous === "assign") staged = ""
            failedRefresh = previous === "refresh"
            failure = true
            notice = result.error
            return
        }
        if (result.preview) {
            preview = result.preview
            return
        }
        if (JSON.stringify(result.view) !== JSON.stringify(view)) view = result.view
        if (!initialized || previous === "route" || (scope && !output) ||
                (followPlayback && !staged && !preview && view.active && scope !== view.active)) {
            choose(view.active || "", true)
            initialized = true
        }
        if (previous === "refresh") {
            if (failure && failedRefresh) notice = ""
            return
        }
        if (["assign","reset","accept"].includes(previous)) {
            staged = ""
            preview = null
        }
        failure = false
        const saved = inScope && liveSelection ? "Now using " + presetName(view.live.preset) :
            scope ? "Saved for " + pretty(output) :
            overrideCount ? "Default saved · device overrides kept" : "Default saved"
        const messages = {assign:saved, reset:saved, route:"Playback selection saved",
            service:view.login ? "Login service enabled" : "Login service disabled",
            gpu:"GPU settings saved",accept:"Tuning saved for this device",compare:bypassed ? "Bypass enabled" : "Processing restored"}
        notice = messages[previous] || ""
        clearNotice.restart()
    }
    // The worker serializes requests. A click can queue behind a background refresh.
    property var pending: []
    function request(data) {
        if (busy || (data.action === "refresh" && (action || replace.visible || presetBox.popup.visible || routeBox.popup.visible || typeBox.popup.visible || gpuBox.popup.visible))) return
        pending.push(data.action)
        action = data.action
        if (busy) notice = ""
        bridge.request(JSON.stringify(data))
    }
    Component.onCompleted: request({action:"refresh"})
    Timer {
        id: poll
        interval: 45
        repeat: true
        running: !!win.action
        onTriggered: {
            const data = bridge.poll()
            if (!data) return
            const previous = win.pending.shift()
            win.action = win.pending.length ? win.pending[0] : ""
            win.complete(JSON.parse(data),previous)
        }
    }
    Timer { interval: 3200; repeat: true; running: win.visible; onTriggered: win.request({action:"refresh"}) }
    Timer { id: clearNotice; interval: 3500; onTriggered: if (!win.failure) win.notice = "" }

    component LabelText: Text {
        color: "#edf2fa"
        textFormat: Text.PlainText
        font.pixelSize: 14
        elide: Text.ElideRight
        verticalAlignment: Text.AlignVCenter
    }
    component Caption: LabelText {
        color: win.muted
        font.pixelSize: 11
        font.letterSpacing: 1.3
        font.weight: Font.DemiBold
    }
    component Panel: Rectangle {
        radius: 15
        color: "#19212c"
        border.color: win.line
        Layout.fillWidth: true
    }

    header: Rectangle {
        height: 76
        color: "#151c26"
        Rectangle { anchors.bottom: parent.bottom; width: parent.width; height: 1; color: win.line }
        RowLayout {
            anchors.fill: parent
            anchors.leftMargin: 25
            anchors.rightMargin: 24
            spacing: 13
            Glyph { kind: "logo"; Layout.preferredWidth: 36; Layout.preferredHeight: 36 }
            LabelText { text: "NAP"; font.weight: Font.Bold; font.pixelSize: 26; font.letterSpacing: 1 }
            Rectangle { width: 1; height: 22; color: "#384352" }
            LabelText { text: "Novesce Audio Processor"; color: win.muted; font.pixelSize: 14; Layout.fillWidth: true }
            Rectangle { width: 8; height: 8; radius: 4; color: !win.online ? "#8390a2" : win.bypassed ? "#ffd289" : win.mint }
            ColumnLayout {
                spacing: 2
                Layout.maximumWidth: 260
                LabelText {
                    text: !win.online ? (view.running ? "Waiting for output" : "Service offline")
                        : win.applying ? "Switching…" : !win.onRoute ? "Other default output" :
                          win.bypassed ? "Bypassed" : "Processing"
                    font.weight: Font.DemiBold
                    color: win.online && !win.bypassed ? win.mint : "#e3e9ef"
                }
                LabelText {
                    text: win.online ? win.presetName(view.live.preset) + "  ·  " + (view.live.rate/1000) + " kHz  ·  " + (view.live.backend === "zluda" ? "ZLUDA" : "CUDA") : "PipeWire"
                    color: win.muted
                    font.pixelSize: 12
                    Layout.fillWidth: true
                }
            }
            Item { width: 4 }
            ActionButton {
                text: win.bypassed ? "Restore" : "Bypass"
                enabled: win.online && !win.busy && (!win.bypassed || (view.overrides[view.active] || view.preset) !== "bypass")
                onClicked: win.request({action:"compare",bypass:!win.bypassed})
            }
        }
    }

    RowLayout {
        anchors.fill: parent
        spacing: 0
        Rectangle {
            Layout.preferredWidth: Math.max(235, Math.min(282,win.width*0.27))
            Layout.fillHeight: true
            color: "#151c26"
            Rectangle { anchors.right: parent.right; height: parent.height; width: 1; color: win.line }
            ColumnLayout {
                anchors.fill: parent
                anchors.margins: 15
                spacing: 11
                Caption { text: "PRESET SCOPE"; Layout.leftMargin: 10; Layout.topMargin: 12; Layout.bottomMargin: 4 }
                ListView {
                    id: deviceList
                    objectName: "deviceList"
                    Layout.fillWidth: true
                    Layout.fillHeight: true
                    clip: true
                    spacing: 6
                    model: win.devices
                    ScrollIndicator.vertical: ScrollIndicator {}
                    footer: Column {
                        width: deviceList.width
                        spacing: 6
                        Repeater {
                            model: win.unavailable
                            delegate: Rectangle {
                                id: blocked
                                required property var modelData
                                width: deviceList.width
                                height: explanation.implicitHeight + 22
                                radius: 10
                                color: "#302a24"
                                border.color: "#604932"
                                Column {
                                    id: explanation
                                    x: 12; y: 11
                                    width: parent.width - 24
                                    spacing: 5
                                    LabelText {
                                        objectName: "unavailableName"
                                        width: parent.width
                                        text: blocked.modelData.name
                                        font.weight: Font.DemiBold
                                    }
                                    LabelText {
                                        objectName: "unavailableReason"
                                        width: parent.width
                                        text: "Unavailable · " + win.blockedReason(blocked.modelData)
                                        font.pixelSize: 12
                                        color: "#ffd289"
                                        wrapMode: Text.WordWrap
                                    }
                                    LabelText {
                                        objectName: "unavailableHelp"
                                        width: parent.width
                                        font.pixelSize: 12
                                        color: "#dbcec1"
                                        wrapMode: Text.WordWrap
                                        text: (blocked.modelData.reason === "call-mode"
                                            ? "Use a different mic or close apps using the headset mic. " : "")
                                            + "Select Stereo (A2DP) in Sound settings."
                                    }
                                }
                            }
                        }
                    }
                    delegate: AbstractButton {
                        id: device
                        required property var modelData
                        readonly property bool current: modelData.id === win.scope
                        width: ListView.view.width
                        height: 68
                        enabled: !win.busy
                        hoverEnabled: true
                        Accessible.name: modelData.name
                        onClicked: win.choose(modelData.id)
                        ToolTip.visible: hovered
                        ToolTip.delay: 650
                        ToolTip.text: modelData.name
                        background: Rectangle {
                            radius: 10
                            color: device.current ? "#203a3c" : device.hovered ? "#202936" : "transparent"
                            border.color: device.visualFocus ? win.mint : device.current ? "#345c5b" : "transparent"
                        }
                        contentItem: RowLayout {
                            spacing: 12
                            Item { width: 1 }
                            Glyph {
                                kind: modelData.profile
                                Layout.preferredWidth: 21
                                Layout.preferredHeight: 21
                                ink: device.current ? win.mint : win.muted
                            }
                            ColumnLayout {
                                Layout.fillWidth: true
                                spacing: 4
                                LabelText {
                                    Layout.fillWidth: true
                                    text: win.pretty(modelData)
                                    color: device.current ? win.mint : "#e8eef7"
                                    font.weight: Font.DemiBold
                                }
                                LabelText {
                                    Layout.fillWidth: true
                                    text: modelData.id ? (view.overrides[modelData.id] ? win.presetName(view.overrides[modelData.id]) : "Follows default") : win.presetName(view.preset)
                                    font.pixelSize: 12
                                    color: win.muted
                                }
                            }
                            Glyph {
                                visible: win.online && modelData.id === view.active
                                kind: "playing"
                                Layout.preferredWidth: 16
                                Layout.preferredHeight: 16
                            }
                            Item { width: 1 }
                        }
                    }
                }
                Rectangle { Layout.fillWidth: true; height: 1; color: win.line }
                ColumnLayout {
                    Layout.leftMargin: 8
                    Layout.rightMargin: 8
                    Layout.fillWidth: true
                    spacing: 10
                    Caption { text: "PLAYBACK OUTPUT"; Layout.topMargin: 9 }
                    Picker {
                        id: routeBox
                        objectName: "routeBox"
                        Layout.fillWidth: true
                        model: win.playback
                        currentIndex: win.playback.findIndex(o => o.value === view.selected)
                        displayText: currentIndex >= 0 ? currentText :
                            win.blockedPin ? win.blockedReason(win.blockedPin) : "Pinned device offline"
                        enabled: !win.busy
                        onActivated: i => {
                            currentIndex = Qt.binding(() => win.playback.findIndex(o => o.value === view.selected))
                            win.request({action:"route",device:win.playback[i].value})
                        }
                    }
                    LabelText {
                        Layout.fillWidth: true
                        text: win.hardware ? win.hardware.kind + "  ·  " + win.pretty(win.hardware) : "No active NAP output"
                        color: win.muted
                        font.pixelSize: 12
                    }
                    Caption { visible: !!view.has_zluda; text: "PROCESSING GPU"; Layout.topMargin: 6 }
                    Picker {
                        id: gpuBox
                        objectName: "gpuBox"
                        Layout.fillWidth: true
                        visible: !!view.has_zluda
                        model: [{label:"NVIDIA  ·  CUDA",value:"CUDA"},{label:"AMD  ·  ZLUDA",value:"ZLUDA"}]
                        currentIndex: view.backend === "ZLUDA" ? 1 : 0
                        displayText: win.action === "gpu" ? "Checking GPU…" : view.backend === "ZLUDA" ? "AMD  ·  ZLUDA" : "NVIDIA  ·  CUDA"
                        enabled: !win.busy
                        onActivated: i => {
                            currentIndex = Qt.binding(() => view.backend === "ZLUDA" ? 1 : 0)
                            if (model[i].value !== view.backend) gpuDialog.open()
                        }
                    }
                    CheckBox {
                        id: service
                        text: "Start NAP at login"
                        checked: !!view.login
                        enabled: !win.busy && win.initialized
                        nextCheckState: function() {return checkState}
                        onClicked: win.request({action:"service",enabled:!view.login})
                        palette.text: "#e1e8f1"
                        ToolTip.visible: hovered
                        ToolTip.delay: 500
                        ToolTip.text: "Starts or stops routing now, and changes startup at login."
                    }
                    ActionButton {
                        visible: !!view.login && !view.running
                        text: "Start service"
                        enabled: !win.busy
                        onClicked: win.request({action:"service",enabled:true})
                    }
                }
            }
        }
        ColumnLayout {
            Layout.fillHeight: true
            Layout.fillWidth: true
            Layout.margins: win.width < 950 ? 18 : 26
            spacing: 15
            RowLayout {
                Layout.fillWidth: true
                spacing: 8
                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: 3
                    LabelText {
                        text: win.scope ? win.pretty(win.output) : "All devices"
                        font.pixelSize: 25
                        font.weight: Font.DemiBold
                        Layout.fillWidth: true
                    }
                    LabelText {
                        text: !win.scope ? "Default for current and future outputs" :
                            !win.currentScope ? "Changes are saved for this device" :
                            !win.onRoute ? "Select this output to hear changes" :
                            win.custom ? "Changes play immediately on this device" : "Using the default preset"
                        color: win.muted
                        font.pixelSize: 13
                        Layout.fillWidth: true
                    }
                }
                ActionButton {
                    text: "Use default"
                    visible: win.custom
                    quiet: true
                    enabled: !win.busy
                    onClicked: win.request({action:"reset",device:win.scope})
                }
            }
            Panel {
                Layout.fillHeight: true
                ColumnLayout {
                    anchors.fill: parent
                    anchors.margins: 19
                    spacing: 12
                    RowLayout {
                        Layout.fillWidth: true
                        spacing: 10
                        Picker {
                            id: presetBox
                            objectName: "presetBox"
                            Layout.fillWidth: true
                            size: 19
                            model: win.catalog
                            currentIndex: win.catalog.findIndex(p => p.value === win.desired)
                            displayText: win.selected ? win.presetName(win.desired) : "Choose preset"
                            enabled: !win.busy && win.initialized
                            onActivated: i => {
                                win.selectPreset(i)
                                currentIndex = Qt.binding(() => win.catalog.findIndex(p => p.value === win.desired))
                            }
                        }
                        LabelText {
                            objectName: "presetState"
                            visible: win.scope ? win.currentScope && win.onRoute : !win.overrideCount
                            text: win.applying ? "Switching…" : !win.onRoute || !win.inScope ? "Saved" :
                                  win.bypassed ? "Bypassed" : win.liveSelection ? "Active" : "Not active"
                            font.pixelSize: 14
                            font.weight: Font.DemiBold
                            color: win.liveSelection && !win.bypassed ? win.mint : win.muted
                            Layout.leftMargin: 6
                            Layout.rightMargin: 6
                        }
                        ActionButton {
                            visible: !!win.scope && (!win.currentScope || !win.onRoute) && !!view.running
                            text: "Play here"
                            enabled: !win.busy
                            onClicked: win.request({action:"route",device:win.scope})
                        }
                        ActionButton {
                            visible: !win.scope && win.overrideCount > 0
                            text: "Apply to all"
                            enabled: !!win.selected && !win.busy
                            onClicked: replace.open()
                        }
                    }
                    RowLayout {
                        Layout.topMargin: 4
                        Caption { text: "STATIC EQ"; color: win.mint }
                        LabelText { text: "L/R average   ·   dB / Hz"; font.pixelSize: 12; color: win.muted }
                        Item { Layout.fillWidth: true }
                        LabelText {
                            text: !win.selected ? "" : (win.selected.built_in ? "Built-in" : "Local") + (win.selected.tactile_spatial ? "   ·   Tactile Spatial" : "")
                            font.pixelSize: 12
                            color: win.muted
                        }
                    }
                    Curve {
                        Layout.fillWidth: true
                        Layout.fillHeight: true
                        Layout.minimumHeight: 85
                        samples: win.selected ? win.selected.curve_db : []
                    }
                    Rectangle { height: 1; color: win.line; Layout.fillWidth: true }
                    Row {
                        id: metricRow
                        visible: !!win.selected && !win.selected.bypass
                        Layout.fillWidth: true
                        spacing: 4
                        Repeater {
                            model: ["Sub-bass", "Stereo width",
                                    win.selected && win.selected.dialogue > 0 ? "Dialogue" :
                                    win.selected && win.selected.clarity > 0 ? "Clarity" : "Music EQ",
                                    "Peak ceiling"]
                            delegate: ColumnLayout {
                                required property int index
                                required property string modelData
                                width: (metricRow.width - 12) / 4
                                spacing: 2
                                LabelText { text: modelData; color: win.muted; font.pixelSize: 12 }
                                LabelText {
                                    font.weight: Font.DemiBold
                                    font.pixelSize: 16
                                    text: !win.selected ? "—" : [
                                        Math.round(win.selected.sub_bass*100)+"%",
                                        win.selected.width.toFixed(2)+"×",
                                        Math.round((win.selected.dialogue || win.selected.clarity || win.selected.music_eq)*100)+"%",
                                        win.selected.ceiling_db.toFixed(1)+" dBTP"
                                    ][index]
                                }
                            }
                        }
                    }
                }
            }
            Panel {
                Layout.preferredHeight: tuning.implicitHeight + 34
                ColumnLayout {
                    id: tuning
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.top: parent.top
                    anchors.margins: 17
                    spacing: 9
                    RowLayout {
                        Layout.fillWidth: true
                        Glyph { kind: "gpu"; Layout.preferredWidth: 21; Layout.preferredHeight: 21 }
                        LabelText { text: view.backend + " tuning"; font.pixelSize: 16; font.weight: Font.DemiBold; Layout.fillWidth: true }
                        ActionButton {
                            visible: !!win.scope && win.canAnalyze && !win.preview
                            enabled: !win.busy
                            quiet: true
                            text: win.response ? "Remove CSV" : "Add response CSV"
                            horizontalPadding: 5
                            implicitHeight: 27
                            onClicked: {
                                if (win.response) win.response = ""
                                else fileDialog.open()
                            }
                            ToolTip.visible: hovered
                            ToolTip.text: "Frequency in Hz, error in dB. Positive means louder than the target."
                        }
                    }
                    LabelText {
                        Layout.fillWidth: true
                        color: win.muted
                        font.pixelSize: 13
                        text: !win.scope ? "Select a device on the left to tune its response." :
                            !win.canAnalyze ? "Select an original processing preset to start a new analysis." :
                            win.preview ? (win.preview.measured ? "Response CSV" : "Device type") + "   ·   " + win.preview.tested + " candidates   ·   " + win.preview.peak_db.toFixed(1) + " dBFS probe peak" :
                            win.response ? "Using " + win.response.split("/").pop() + "  ·  No sound will play." :
                            "Estimates from device type. No microphone or audible test tones."
                    }
                    RowLayout {
                        Layout.fillWidth: true
                        visible: !!win.scope && win.canAnalyze && !win.preview
                        spacing: 10
                        Picker {
                            id: typeBox
                            objectName: "typeBox"
                            Layout.fillWidth: true
                            model: win.profiles
                            currentIndex: win.profiles.findIndex(p => p.value === win.profile)
                            displayText: currentIndex < 0 ? "Choose device type" : currentText
                            enabled: !win.busy
                            onActivated: i => win.profile = win.profiles[i].value
                        }
                        ActionButton {
                            text: win.action === "tune" ? "Analyzing…" : "Analyze preset"
                            enabled: !win.busy && !!win.profile
                            onClicked: win.request({action:"tune",device:win.scope,preset:win.desired,profile:win.profile,response:win.response})
                        }
                    }
                    RowLayout {
                        visible: !!win.preview
                        Layout.fillWidth: true
                        LabelText {
                            Layout.fillWidth: true
                            text: win.preview ? "Bass vs mids   " + win.preview.bass_db.toFixed(1) + " dB" : ""
                        }
                        ActionButton { text: "Discard"; enabled: !win.busy; onClicked: win.preview = null }
                        ActionButton { text: "Save to device"; primary: true; enabled: !win.busy; onClicked: win.request({action:"accept",device:win.scope}) }
                    }
                }
            }
        }
    }
    Rectangle {
        visible: !!win.notice
        anchors.bottom: parent.bottom
        anchors.bottomMargin: 16
        anchors.horizontalCenter: parent.horizontalCenter
        width: Math.min(win.width-48,message.implicitWidth+66)
        height: message.height+24
        color: win.failure ? "#512c34" : "#22433f"
        border.color: win.failure ? "#9e5864" : "#468477"
        radius: 10
        LabelText {
            id: message
            anchors.verticalCenter: parent.verticalCenter
            anchors.left: parent.left
            anchors.leftMargin: 15
            text: win.notice
            width: parent.width-56
            maximumLineCount: 4
            wrapMode: Text.Wrap
        }
        ActionButton { anchors.right: parent.right; anchors.verticalCenter: parent.verticalCenter; text: "×"; quiet: true; onClicked: win.notice = "" }
    }
    Dialog {
        id: replace
        objectName: "replace"
        modal: true
        anchors.centerIn: parent
        title: "Use " + win.presetName(win.desired) + "?"
        standardButtons: Dialog.Cancel | Dialog.Save | Dialog.Apply
        onOpened: {
            standardButton(Dialog.Save).text = "Default only"
            standardButton(Dialog.Apply).text = "Apply to all"
        }
        onAccepted: win.assign(false)
        onApplied: { close(); win.assign(true) }
        onRejected: win.staged = ""
        contentItem: LabelText {
            text: "Apply to all replaces " + win.overrideCount + " saved device preset(s), including disconnected outputs. Default only keeps those settings."
            wrapMode: Text.WordWrap
        }
        width: 430
    }
    Dialog {
        id: gpuDialog
        objectName: "gpuDialog"
        modal: true
        anchors.centerIn: parent
        title: view.backend === "ZLUDA" ? "Switch to native CUDA?" : "Switch to AMD with ZLUDA?"
        width: 425
        standardButtons: Dialog.Cancel | Dialog.Apply
        onApplied: {close(); win.request({action:"gpu",zluda:view.backend !== "ZLUDA"})}
        contentItem: LabelText {
            text: "NAP will test both processing graphs first. Switching restarts the running audio service and briefly interrupts playback."
            wrapMode: Text.WordWrap
        }
    }
    Dialogs.FileDialog {
        id: fileDialog
        title: "Open response error CSV"
        nameFilters: ["Response data (*.csv *.txt)"]
        onAccepted: win.response = decodeURIComponent(selectedFile.toString().replace(/^file:\/\//,""))
    }

    // Optional headless smoke test. Rendering a snapshot never issues a mutation.
    Timer {
        running: win.initialized && Qt.application.arguments.indexOf("--screenshot") >= 0
        interval: 400
        onTriggered: win.header.parent.grabToImage(function(img) {
            const file = Qt.application.arguments[Qt.application.arguments.indexOf("--screenshot")+1]
            if (!img.saveToFile(file)) console.error("Could not write snapshot")
            Qt.quit()
        })
    }
}
