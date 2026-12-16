pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import QtQuick.Dialogs as Dialogs

ApplicationWindow {
    id: win
    // The Rust launcher sets the controller context property before loading QML.
    property var bridge: controller // qmllint disable unqualified
    visible: true
    width: 1040
    height: 742
    minimumWidth: 850
    minimumHeight: 630
    title: "NAP — Novesce Audio Processor"
    color: Desk.face
    font.family: Desk.family
    font.pixelSize: 14
    background: Rectangle { color: Desk.face }
    palette.window: Desk.face
    palette.windowText: Desk.ink
    palette.buttonText: Desk.ink
    palette.button: Desk.face
    palette.base: Desk.paper
    palette.highlight: Desk.accent
    palette.text: Desk.text
    palette.highlightedText: Desk.selected

    readonly property bool compact: height < 695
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
            const data = win.bridge.poll()
            if (!data) return
            const previous = win.pending.shift()
            win.action = win.pending.length ? win.pending[0] : ""
            win.complete(JSON.parse(data),previous)
        }
    }
    Timer { interval: 3200; repeat: true; running: win.visible; onTriggered: win.request({action:"refresh"}) }
    Timer { id: clearNotice; interval: 3500; onTriggered: if (!win.failure) win.notice = "" }

    component LabelText: Text {
        color: Desk.ink
        textFormat: Text.PlainText
        font.family: Desk.family
        font.pixelSize: 14
        renderType: Text.NativeRendering
        elide: Text.ElideRight
        verticalAlignment: Text.AlignVCenter
    }
    component Caption: LabelText {
        font.pixelSize: 13
        font.bold: true
    }
    component Groove: Item {
        Layout.fillWidth: true
        implicitHeight: 2
        Rectangle { width: parent.width; height: 1; color: Desk.shade }
        Rectangle { y: 1; width: parent.width; height: 1; color: Desk.light }
    }
    component StepKey: ActionButton {
        required property int step
        glyph: step > 0 ? "next" : "previous"
        Accessible.name: step > 0 ? "Next preset" : "Previous preset"
        ToolTip.text: Accessible.name
        ToolTip.visible: hovered
        ToolTip.delay: 450
        implicitHeight: 38
        implicitWidth: 40
        horizontalPadding: 0
        enabled: !win.busy && win.initialized && win.catalog.length > 1
        onClicked: {
            const i = presetBox.currentIndex
            const n = win.catalog.length
            win.selectPreset(i < 0 ? 0 : (i + step + n) % n)
        }
    }

    header: Rectangle {
        height: win.compact ? 57 : 66
        color: Desk.face
        Rectangle { anchors.bottom: parent.bottom; width: parent.width; height: 4; color: Desk.accent }
        Rectangle { anchors.bottom: parent.bottom; anchors.bottomMargin: 4; width: parent.width; height: 1; color: Desk.outline }
        RowLayout {
            anchors.fill: parent
            anchors.leftMargin: 17
            anchors.rightMargin: 17
            anchors.bottomMargin: 4
            spacing: 12
            Bevel {
                accent: true
                Layout.preferredWidth: 38
                Layout.preferredHeight: 38
                Glyph { kind: "logo"; ink: Desk.selected; anchors.centerIn: parent; width: 26; height: 26 }
            }
            LabelText { text: "NAP"; font.bold: true; font.pixelSize: 28 }
            LabelText {
                text: "Novesce Audio Processor"
                font.pixelSize: 15
                Layout.fillWidth: true
            }
            ColumnLayout {
                spacing: 1
                Layout.maximumWidth: Math.min(350, win.width * 0.39)
                LabelText {
                    text: !win.online ? (win.view.running ? "Waiting for output" : "Service offline")
                        : win.applying ? "Switching…" : !win.onRoute ? "Other default output" :
                          win.bypassed ? "Bypassed" : "Processing"
                    font.bold: true
                    Layout.alignment: Qt.AlignRight
                }
                LabelText {
                    text: win.online ? win.presetName(win.view.live.preset) + "  ·  " + (win.view.live.rate/1000) + " kHz  ·  " + (win.view.live.backend === "zluda" ? "ZLUDA" : "CUDA") : "PipeWire"
                    color: Desk.muted
                    font.pixelSize: 13
                    Layout.fillWidth: true
                    horizontalAlignment: Text.AlignRight
                }
            }
            ActionButton {
                text: win.bypassed ? "Restore" : "Bypass"
                primary: win.bypassed
                enabled: win.online && !win.busy && (!win.bypassed || (win.view.overrides[win.view.active] || win.view.preset) !== "bypass")
                onClicked: win.request({action:"compare",bypass:!win.bypassed})
            }
        }
    }

    // The inset strips separate the two panes just like the CDE workspace.
    Rectangle { anchors.fill: parent; color: Desk.panel }
    RowLayout {
        anchors.fill: parent
        anchors.leftMargin: 8
        anchors.rightMargin: 8
        spacing: 8
        Bevel {
            Layout.preferredWidth: Math.max(232, Math.min(285,win.width*0.27))
            Layout.fillHeight: true
            ColumnLayout {
                anchors.fill: parent
                anchors.margins: 12
                spacing: win.compact ? 7 : 10
                Caption { text: "Preset scope"; font.pixelSize: 16; Layout.topMargin: 3 }
                Bevel {
                    sunken: true
                    Layout.fillWidth: true
                    Layout.fillHeight: true
                    color: Desk.paper
                    ListView {
                        id: deviceList
                        objectName: "deviceList"
                        anchors.fill: parent
                        anchors.margins: 2
                        clip: true
                        spacing: 1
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
                                    color: Desk.face
                                    border.color: Desk.shade
                                    Column {
                                        id: explanation
                                        x: 12; y: 11
                                        width: parent.width - 24
                                        spacing: 5
                                        LabelText {
                                            objectName: "unavailableName"
                                            width: parent.width
                                            text: blocked.modelData.name
                                            font.bold: true
                                        }
                                        LabelText {
                                            objectName: "unavailableReason"
                                            width: parent.width
                                            text: "Unavailable · " + win.blockedReason(blocked.modelData)
                                            font.pixelSize: 12
                                            color: Desk.ink
                                            wrapMode: Text.WordWrap
                                        }
                                        LabelText {
                                            objectName: "unavailableHelp"
                                            width: parent.width
                                            font.pixelSize: 12
                                            color: Desk.muted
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
                            readonly property string preset: win.view.overrides[modelData.id] || ""
                            width: ListView.view.width
                            height: win.compact ? 51 : 62
                            enabled: !win.busy
                            hoverEnabled: true
                            Accessible.name: modelData.name
                            onClicked: win.choose(modelData.id)
                            ToolTip.visible: hovered
                            ToolTip.delay: 650
                            ToolTip.text: modelData.name
                            background: Rectangle {
                                color: device.current ? Desk.accent : device.hovered ? Desk.hover : Desk.paper
                                border.color: device.visualFocus ? Desk.focus : "transparent"
                            }
                            contentItem: RowLayout {
                                spacing: win.width < 940 ? 5 : 9
                                Item { implicitWidth: 1 }
                                Glyph {
                                    kind: device.modelData.profile
                                    Layout.preferredWidth: 21
                                    Layout.preferredHeight: 21
                                    ink: device.current ? Desk.selected : Desk.muted
                                }
                                ColumnLayout {
                                    Layout.fillWidth: true
                                    spacing: 4
                                    LabelText {
                                        Layout.fillWidth: true
                                        text: win.pretty(device.modelData)
                                        font.pixelSize: win.width < 940 ? 13 : 14
                                        color: device.current ? Desk.selected : Desk.text
                                        font.bold: true
                                    }
                                    LabelText {
                                        Layout.fillWidth: true
                                        text: !device.modelData.id ? win.presetName(win.view.preset) :
                                              device.preset ? win.presetName(device.preset) : "Follows default"
                                        font.pixelSize: 13
                                        color: device.current ? Desk.selected : Desk.muted
                                    }
                                }
                                Glyph {
                                    visible: win.onRoute && device.modelData.id === win.view.active
                                    kind: "playing"
                                    ink: device.current ? Desk.selected : Desk.text
                                    Layout.preferredWidth: 16
                                    Layout.preferredHeight: 16
                                }
                                Item { implicitWidth: 1 }
                            }
                        }
                    }
                }
                Groove {}
                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: win.compact ? 6 : 8
                    Caption { text: "Playback output" }
                    Picker {
                        id: routeBox
                        objectName: "routeBox"
                        Layout.fillWidth: true
                        model: win.playback
                        currentIndex: win.playback.findIndex(o => o.value === win.view.selected)
                        displayText: currentIndex >= 0 ? currentText :
                            win.blockedPin ? win.blockedReason(win.blockedPin) : "Pinned device offline"
                        enabled: !win.busy
                        onActivated: i => {
                            currentIndex = Qt.binding(() => win.playback.findIndex(o => o.value === win.view.selected))
                            win.request({action:"route",device:win.playback[i].value})
                        }
                    }
                    LabelText {
                        Layout.fillWidth: true
                        text: win.hardware ? win.hardware.kind + "  ·  " + win.pretty(win.hardware) : "No active NAP output"
                        color: Desk.muted
                        font.pixelSize: 12
                    }
                    Caption { visible: !!win.view.has_zluda; text: "Processing GPU"; Layout.topMargin: 4 }
                    Picker {
                        id: gpuBox
                        objectName: "gpuBox"
                        Layout.fillWidth: true
                        visible: !!win.view.has_zluda
                        model: [{label:"NVIDIA  ·  CUDA",value:"CUDA"},{label:"AMD  ·  ZLUDA",value:"ZLUDA"}]
                            .concat(win.view.has_auto_gpu ? [{label:"Automatic",value:"auto"}] : [])
                        readonly property int selectedIndex: win.view.auto_gpu ? 2 : win.view.backend === "ZLUDA" ? 1 : 0
                        currentIndex: selectedIndex
                        displayText: win.action === "gpu" ? "Checking GPU…" : win.view.auto_gpu ?
                            "Auto  ·  " + win.view.backend : win.view.backend === "ZLUDA" ? "AMD  ·  ZLUDA" : "NVIDIA  ·  CUDA"
                        enabled: !win.busy
                        onActivated: i => {
                            currentIndex = Qt.binding(() => gpuBox.selectedIndex)
                            if (i !== selectedIndex) {
                                gpuDialog.targetGpu = model[i].value
                                gpuDialog.open()
                            }
                        }
                    }
                    CheckBox {
                        id: service
                        text: "Start NAP at login"
                        checked: !!win.view.login
                        enabled: !win.busy && win.initialized
                        nextCheckState: function() {return checkState}
                        onClicked: win.request({action:"service",enabled:!win.view.login})
                        spacing: 8
                        padding: 2
                        Layout.topMargin: 4
                        indicator: Bevel {
                            implicitWidth: 19
                            implicitHeight: 19
                            x: service.leftPadding
                            y: Math.round((service.height-height)/2)
                            color: Desk.paper
                            sunken: true
                            focused: service.visualFocus
                            Glyph {
                                kind: "check"
                                visible: service.checked
                                anchors.centerIn: parent
                                width: 16; height: 16
                            }
                        }
                        contentItem: LabelText {
                            text: service.text
                            leftPadding: service.indicator.width + service.spacing
                        }
                        ToolTip.visible: hovered
                        ToolTip.delay: 500
                        ToolTip.text: "Starts or stops routing now, and changes startup at login."
                    }
                    ActionButton {
                        visible: !!win.view.login && !win.view.running
                        text: "Start service"
                        enabled: !win.busy
                        onClicked: win.request({action:"service",enabled:true})
                    }
                }
            }
        }
        Bevel {
            Layout.fillHeight: true
            Layout.fillWidth: true
            ColumnLayout {
                anchors.fill: parent
                anchors.margins: win.compact ? 13 : 20
                spacing: win.compact ? 10 : 15
                RowLayout {
                    Layout.fillWidth: true
                    spacing: 8
                    ColumnLayout {
                        Layout.fillWidth: true
                        spacing: 3
                        LabelText {
                            text: win.scope ? win.pretty(win.output) : "All devices"
                            font.pixelSize: win.compact ? 24 : 28
                            font.bold: true
                            Layout.fillWidth: true
                        }
                        LabelText {
                            text: !win.scope ? "Default for current and future outputs" :
                                !win.currentScope ? "Changes are saved for this device" :
                                !win.onRoute ? "Select this output to hear changes" :
                                win.custom ? "Changes play immediately on this device" : "Using the default preset"
                            color: Desk.muted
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
                Rectangle { Layout.fillWidth: true; implicitHeight: 3; color: Desk.accent }
                ColumnLayout {
                    Layout.fillWidth: true
                    Layout.fillHeight: true
                    spacing: win.compact ? 8 : 12
                    RowLayout {
                        Layout.fillWidth: true
                        spacing: 10
                        RowLayout {
                            spacing: 3
                            StepKey { objectName: "previousPreset"; step: -1 }
                            StepKey { objectName: "nextPreset"; step: 1 }
                        }
                        Picker {
                            id: presetBox
                            objectName: "presetBox"
                            Layout.fillWidth: true
                            size: 20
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
                            font.bold: true
                            color: Desk.ink
                            Layout.leftMargin: 6
                            Layout.rightMargin: 6
                        }
                        ActionButton {
                            visible: !!win.scope && (!win.currentScope || !win.onRoute) && !!win.view.running
                            text: "Play here"
                            primary: true
                            enabled: !win.busy
                            onClicked: win.request({action:"route",device:win.scope})
                        }
                        ActionButton {
                            visible: !win.scope && win.overrideCount > 0
                            text: "Apply to all"
                            primary: true
                            enabled: !!win.selected && !win.busy
                            onClicked: replace.open()
                        }
                    }
                    Bevel {
                        Layout.fillWidth: true
                        Layout.fillHeight: true
                        Layout.minimumHeight: 125
                        color: Desk.panel
                        framed: true
                        sunken: true
                        ColumnLayout {
                            anchors.fill: parent
                            anchors.margins: 6
                            spacing: 0
                            RowLayout {
                                Layout.leftMargin: 9
                                Layout.rightMargin: 9
                                Layout.topMargin: 3
                                Layout.fillWidth: true
                                spacing: 14
                                Caption { text: "Static EQ"; color: "white" }
                                LabelText { text: "L/R average  ·  dB / Hz"; font.pixelSize: 13; color: "white" }
                                Item { Layout.fillWidth: true }
                                LabelText {
                                    text: !win.selected ? "" : (win.selected.built_in ? "Built-in" : "Local")
                                          + (win.selected.oadec_scene > 0 ? "   ·   oadec" : "")
                                          + (win.selected.tactile_spatial ? "   ·   Tactile Spatial" : "")
                                    font.pixelSize: 13
                                    color: "white"
                                }
                            }
                            Curve {
                                Layout.fillWidth: true
                                Layout.fillHeight: true
                                samples: win.selected ? win.selected.curve_db : []
                            }
                        }
                    }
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
                                id: metric
                                required property int index
                                required property string modelData
                                width: (metricRow.width - 12) / 4
                                spacing: 4
                                LabelText { text: metric.modelData; font.pixelSize: 13; font.bold: true }
                                Bevel {
                                    Layout.fillWidth: true
                                    Layout.preferredHeight: 27
                                    color: Desk.value
                                    sunken: true
                                    LabelText {
                                        anchors.centerIn: parent
                                        color: "white"
                                        font.family: Desk.mono
                                        font.pixelSize: 15
                                        text: !win.selected ? "—" : [
                                            Math.round(win.selected.sub_bass*100)+"%",
                                            win.selected.width.toFixed(2)+"×",
                                            Math.round((win.selected.dialogue || win.selected.clarity || win.selected.music_eq)*100)+"%",
                                            win.selected.ceiling_db.toFixed(1)+" dBTP"
                                        ][metric.index]
                                    }
                                }
                            }
                        }
                    }
                }
                Groove {}
                ColumnLayout {
                    Layout.fillWidth: true
                    spacing: win.compact ? 6 : 9
                    RowLayout {
                        Layout.fillWidth: true
                        Glyph { kind: "gpu"; Layout.preferredWidth: 21; Layout.preferredHeight: 21 }
                        LabelText { text: win.view.backend + " tuning"; font.pixelSize: 16; font.bold: true; Layout.fillWidth: true }
                        ActionButton {
                            visible: !!win.scope && win.canAnalyze && !win.preview
                            enabled: !win.busy
                            quiet: true
                            text: win.response ? "Remove CSV" : "Add response CSV"
                            horizontalPadding: 10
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
                        color: Desk.muted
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
                            primary: true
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
        color: win.failure ? Desk.accent : Desk.value
        border.color: Desk.outline
        LabelText {
            id: message
            color: win.failure ? Desk.selected : "white"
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
    component Confirm: Dialog {
        id: confirmDialog
        background: Bevel { framed: true }
        header: Bevel {
            accent: true
            implicitHeight: 32
            LabelText {
                anchors.centerIn: parent
                width: parent.width - 18
                horizontalAlignment: Text.AlignHCenter
                text: confirmDialog.title
                color: Desk.selected
                font.bold: true
            }
        }
        footer: DialogButtonBox {
            spacing: 8
            background: Item {}
            delegate: ActionButton { primary: DialogButtonBox.buttonRole === DialogButtonBox.ApplyRole }
        }
    }
    Confirm {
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
            text: "Apply to all replaces " + win.overrideCount + " saved device " +
                (win.overrideCount === 1 ? "preset" : "presets") + ", including settings for disconnected outputs. Default only keeps them."
            wrapMode: Text.WordWrap
        }
        width: 430
    }
    Confirm {
        id: gpuDialog
        objectName: "gpuDialog"
        modal: true
        anchors.centerIn: parent
        property string targetGpu: ""
        title: targetGpu === "auto" ? "Switch GPUs automatically?" :
            targetGpu === "CUDA" ? "Switch to native CUDA?" : "Switch to AMD with ZLUDA?"
        width: 425
        standardButtons: Dialog.Cancel | Dialog.Apply
        onApplied: {
            close()
            win.request(targetGpu === "auto" ? {action:"gpu",zluda:false,automatic:true}
                : {action:"gpu",zluda:targetGpu === "ZLUDA"})
        }
        contentItem: LabelText {
            text: (gpuDialog.targetGpu === "auto" ?
                "NAP will use NVIDIA on AC and AMD on battery. " :
                "NAP will use this GPU on both AC and battery. ") +
                "Changing this setting restarts the running audio service and briefly interrupts playback."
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
