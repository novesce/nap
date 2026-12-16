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
        property bool failNext: false
        property var state: initial()
        function initial() {
            return {
                outputs: [{id:"jack", name:"Headphones", kind:"USB", profile:"headphones"},
                          {id:"pc", name:"Speakers", kind:"Built-in", profile:"laptop"}],
                presets: ["apex", "deep", "music"].map(id => ({
                    id, name:id, curve_db:[0,1], width:1, sub_bass:1, music_eq:1, ceiling_db:-1
                })),
                preset:"apex", overrides:{jack:"deep"}, selected:"auto", active:"jack",
                live:{preset:"deep", rate:48000}, is_default:true, running:true, backend:"CUDA", has_zluda:true
            }
        }
        function request(raw) {
            const r = JSON.parse(raw)
            if (r.action !== "refresh") last = r
            if (r.action === "assign") {
                if (failNext) {
                    failNext = false
                    replies.push(JSON.stringify({error:"Preset unavailable"}))
                    return
                }
                if (r.all) state.overrides = {}
                if (r.device) state.overrides[r.device] = r.preset
                else state.preset = r.preset
            }
            if (r.action === "reset") delete state.overrides[r.device]
            if (r.action === "route") {
                state.active = state.selected = r.device
                state.is_default = true
            }
            if (["assign","reset","route"].includes(r.action) && state.active)
                state.live.preset = state.overrides[state.active] || state.preset
            if (r.action === "compare")
                state.live.preset = r.bypass ? "bypass" : state.overrides[state.active] || state.preset
            if (r.action === "gpu") {
                state.auto_gpu = !!r.automatic
                state.backend = r.zluda || r.automatic ? "ZLUDA" : "CUDA"
            }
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
            mock.failNext = false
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
            const control = button(app.contentItem, label) || button(app.header, label)
            verify(control && control.enabled, label)
            mouseClick(control)
        }
        function pick(name, index) {
            const box = findChild(app, name)
            // Switching scopes changes the tuning row's visibility and position.
            verify(waitForPolish(app))
            verify(box.visible && box.enabled, name)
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
            dialog("replace", Dialog.Cancel)
            compare(app.desired, "apex")
            compare(mock.last, null)
            pick("presetBox", 2)
            dialog("replace", Dialog.Save)
            sent({action:"assign", device:"", preset:"music", all:false})
            compare(app.overrideCount, 1)
            compare(app.view.live.preset, "deep")
            click("Apply to all")
            dialog("replace", Dialog.Apply)
            sent({action:"assign", device:"", preset:"music", all:true})
            compare(app.overrideCount, 0)
            compare(app.view.live.preset, "music")
            pick("presetBox", 1)
            sent({action:"assign", device:"", preset:"deep", all:false})
            compare(app.view.live.preset, "deep")
        }
        function test_device() {
            compare(app.scope, "jack")
            compare(app.assigned, "deep")
            pick("presetBox", 2)
            sent({action:"assign", device:"jack", preset:"music", all:false})
            compare(app.view.live.preset, "music")
            compare(findChild(app, "presetState").text, "Active")
            click("Use default")
            sent({action:"reset", device:"jack"})
            compare(app.assigned, "apex")
            compare(app.view.live.preset, "apex")
            pick("deviceList", 2)
            pick("presetBox", 2)
            sent({action:"assign", device:"pc", preset:"music", all:false})
            compare(app.view.active, "jack")
            compare(app.view.live.preset, "apex")
            click("Play here")
            sent({action:"route", device:"pc"})
            compare(app.hardware.id, "pc")
            compare(app.view.live.preset, "music")
            pick("routeBox", 1)
            sent({action:"route", device:"jack"})
            compare(app.scope, "jack")
            compare(app.view.live.preset, "apex")
        }
        function test_failed_selection() {
            mock.failNext = true
            pick("presetBox", 2)
            sent({action:"assign", device:"jack", preset:"music", all:false})
            compare(app.notice, "Preset unavailable")
            compare(app.desired, "deep")
            compare(findChild(app, "presetBox").currentIndex, 1)
            compare(app.view.live.preset, "deep")
        }
        function test_step_keys() {
            const next = findChild(app, "nextPreset")
            const previous = findChild(app, "previousPreset")
            mouseClick(next)
            sent({action:"assign", device:"jack", preset:"music", all:false})
            mouseClick(next)
            sent({action:"assign", device:"jack", preset:"apex", all:false})
            mouseClick(previous)
            sent({action:"assign", device:"jack", preset:"music", all:false})
            compare(app.view.live.preset, "music")
            pick("deviceList", 0)
            mock.last = null
            mouseClick(next)
            dialog("replace", Dialog.Cancel)
            compare(mock.last, null)
            compare(app.desired, "apex")
            compare(app.view.live.preset, "music")
        }
        function test_select_while_bypassed() {
            click("Bypass")
            sent({action:"compare", bypass:true})
            compare(findChild(app, "presetState").text, "Bypassed")
            pick("presetBox", 2)
            sent({action:"assign", device:"jack", preset:"music", all:false})
            compare(findChild(app, "presetState").text, "Active")
        }
        function test_other_default() {
            mock.state.is_default = false
            app.request({action:"refresh"})
            tryCompare(app, "action", "")
            compare(app.liveSelection, false)
            click("Play here")
            sent({action:"route", device:"jack"})
            compare(app.liveSelection, true)
        }
        function test_explicit_global_scope() {
            pick("deviceList", 0)
            mock.state.active = "pc"
            app.request({action:"refresh"})
            tryCompare(app, "action", "")
            compare(app.scope, "")
            compare(mock.last, null)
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
            mock.state.active = phone.id
            app.request({action:"refresh"})
            tryCompare(list, "count", 3)
            compare(picker.displayText, phone.name)
            compare(app.scope, phone.id)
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
        function test_automatic_gpu() {
            mock.state.has_auto_gpu = true
            mock.state.auto_gpu = true
            mock.state.backend = "ZLUDA"
            app.request({action:"refresh"})
            const box = findChild(app, "gpuBox")
            tryCompare(box, "currentIndex", 2)
            compare(box.displayText, "Auto  ·  ZLUDA")
            // Explicitly pin the same GPU, then re-enable automatic changes.
            pick("gpuBox", 1)
            dialog("gpuDialog", Dialog.Apply)
            sent({action:"gpu", zluda:true})
            compare(box.currentIndex, 1)
            pick("gpuBox", 2)
            dialog("gpuDialog", Dialog.Apply)
            sent({action:"gpu", zluda:false, automatic:true})
            compare(box.currentIndex, 2)
        }
    }
}
