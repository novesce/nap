import QtQuick
import QtQuick.Controls.Basic
import QtTest
import "../qml"

Item {
    Main { id: app; bridge: mock }
    // All actions stay in memory, including device selection and GPU changes.
    QtObject {
        id: mock
        property var replies: []
        property var last
        property var state: initial()
        function initial() {
            return {
                outputs: [{id:"jack", name:"Headphones", kind:"USB", profile:"headphones"},
                          {id:"pc", name:"Speakers", kind:"Built-in", profile:"laptop"}],
                presets: ["apex", "deep", "music"].map(id => ({
                    id, name:id, curve_db:[0,1], width:1, sub_bass:1, music_eq:1, ceiling_db:-1
                })),
                preset:"apex", overrides:{jack:"deep"}, selected:"auto", active:"jack",
                live:{preset:"deep", rate:48000}, running:true, backend:"CUDA", has_zluda:true
            }
        }
        function request(raw) {
            const r = JSON.parse(raw)
            if (r.action !== "refresh") last = r
            if (r.action === "assign") {
                if (r.all) state.overrides = {}
                if (r.device) state.overrides[r.device] = r.preset
                else state.preset = r.preset
            }
            if (r.action === "reset") delete state.overrides[r.device]
            if (r.action === "route") state.active = state.selected = r.device
            if (r.action === "gpu") state.backend = r.zluda ? "ZLUDA" : "CUDA"
            replies.push(JSON.stringify(r.action === "tune"
                ? {preview:{tested:42, peak_db:-1, bass_db:3}} : {view:state}))
        }
        function poll() { return replies.shift() || "" }
    }
    TestCase {
        name: "Controls"
        when: windowShown
        function init() {
            failOnWarning(/Unable to assign|Binding loop|TypeError|ReferenceError/)
            tryCompare(app, "action", "")
            mock.last = null
            mock.state = mock.initial()
            app.initialized = false
            app.request({action:"refresh"})
            tryCompare(app, "initialized", true)
        }
        function sent(expected) {
            compare(mock.last, expected)
            tryCompare(app, "action", "")
        }
        function button(root, label) {
            if (root instanceof Button && root.visible && root.text === label) return root
            for (let child of root.children) {
                const match = button(child, label)
                if (match) return match
            }
        }
        function click(label) {
            const control = button(app.contentItem, label)
            verify(control && control.enabled, label)
            mouseClick(control)
        }
        function pick(name, index) {
            const box = findChild(app, name)
            if (box.popup) mouseClick(box)
            const list = box.popup ? box.popup.contentItem : box
            tryVerify(() => !!list.itemAtIndex(index))
            mouseClick(list.itemAtIndex(index))
        }
        function dialog(name, choice) {
            const popup = findChild(app, name)
            tryCompare(popup, "opened", true)
            mouseClick(popup.standardButton(choice))
            tryCompare(popup, "visible", false)
        }
        function test_global() {
            pick("deviceList", 0)
            compare(app.scope, "")
            pick("presetBox", 2)
            click("Set default")
            sent({action:"assign", device:"", preset:"music", all:false})
            compare(app.overrideCount, 1)
            click("Apply to all")
            dialog("replace", Dialog.Cancel)
            compare(app.overrideCount, 1)
            click("Apply to all")
            dialog("replace", Dialog.Apply)
            sent({action:"assign", device:"", preset:"music", all:true})
            compare(app.overrideCount, 0)
        }
        function test_device() {
            compare(app.scope, "jack")
            compare(app.assigned, "deep")
            click("Use default")
            sent({action:"reset", device:"jack"})
            compare(app.assigned, "apex")
            pick("deviceList", 2)
            pick("presetBox", 2)
            click("Apply to device")
            sent({action:"assign", device:"pc", preset:"music", all:false})
            compare(app.view.active, "jack")
            pick("routeBox", 2)
            sent({action:"route", device:"pc"})
            compare(app.hardware.id, "pc")
        }
        function test_bluetooth_call_mode() {
            const phone = mock.state.outputs.shift()
            mock.state.unavailable = [{id:phone.id, name:"Wireless Headset", reason:"call-mode", codec:"mSBC"}]
            mock.state.active = ""
            mock.state.selected = phone.id
            app.request({action:"refresh"})
            tryCompare(app, "action", "")
            const list = findChild(app, "deviceList")
            const picker = findChild(app, "routeBox")
            tryCompare(list, "count", 2)
            compare(picker.find("Wireless Headset"), -1)
            compare(picker.displayText, "Call mode (mSBC)")
            compare(findChild(list.footerItem, "unavailableName").text, "Wireless Headset")
            compare(findChild(list.footerItem, "unavailableReason").text, "Unavailable · Call mode (mSBC)")
            const help = findChild(list.footerItem, "unavailableHelp")
            verify(help.text.includes("mic") && help.text.includes("A2DP"))
            verify(help.mapToItem(list, 0, help.height).y <= list.height)
            mock.state.outputs.unshift(phone)
            mock.state.unavailable = []
            app.request({action:"refresh"})
            tryCompare(list, "count", 3)
            compare(picker.displayText, phone.name)
            compare(mock.last, null)
        }
        function test_tune() {
            pick("typeBox", 1)
            click("Analyze preset")
            sent({action:"tune", device:"jack", preset:"deep", profile:"earbuds", response:""})
            compare(app.preview.tested, 42)
            click("Save to device")
            sent({action:"accept", device:"jack"})
            compare(app.preview, null)
        }
        function test_gpu() {
            pick("gpuBox", 1)
            dialog("gpuDialog", Dialog.Cancel)
            compare(mock.last, null)
            compare(findChild(app, "gpuBox").currentIndex, 0)
            pick("gpuBox", 1)
            dialog("gpuDialog", Dialog.Apply)
            sent({action:"gpu", zluda:true})
            compare(app.view.backend, "ZLUDA")
        }
    }
}
