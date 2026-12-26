import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
import QtQuick.Dialogs
import Qt.labs.platform as Platform
import "ui"

ApplicationWindow {
    id: win
    width: 1360; height: 820; minimumWidth: 1120; minimumHeight: 700
    visible: true; title: "Camera Studio"; color: Theme.bg
    property bool live: backend.live
    property var scenes: JSON.parse(backend.scenes)
    property var sceneNames: scenes.map(s => s.name)
    property var layers: (scenes.find(s => s.name === Theme.s["scene"]) || scenes[0]).layers
    // Rebuild the layer editor only when the set of layers changes, so typing is not interrupted
    property string layerKey: JSON.stringify(layers.map(l => [l.id, l.kind]))
    property var layerIds: JSON.parse(layerKey)
    function layer(id) { return layers.find(l => l.id === id) || { value: "", visible: true, grouped: false, rect: [0, 0, 0, 0] } }
    function call(name, arg) { return JSON.parse(backend.call(name, JSON.stringify(arg || {}))) }
    function set(key, value) { backend.set(key, JSON.stringify(value)) }

    LayoutMirroring.enabled: Theme.rtl
    LayoutMirroring.childrenInherit: true

    Binding { target: Theme; property: "s"; value: JSON.parse(backend.state) }
    Timer { interval: 33; running: true; repeat: true; onTriggered: backend.tick() }
    onClosing: function(close) { if (Theme.s["general.tray"] && tray.available) { close.accepted = false; win.hide() } else win.call("quit") }
    function reveal() { win.show(); win.raise(); win.requestActivate() }
    Platform.SystemTrayIcon {
        id: tray
        visible: true; tooltip: "Camera Studio"; icon.source: "qrc:/cs/icon.png"
        onActivated: win.reveal()
        menu: Platform.Menu {
            Platform.MenuItem { text: Theme.tr("Show"); onTriggered: win.reveal() }
            Platform.MenuItem { text: Theme.tr("Mute") + " / " + Theme.tr("Muted"); onTriggered: win.set("muted", !Theme.s["muted"]) }
            Platform.MenuItem { text: Theme.tr("Quit"); onTriggered: win.call("quit") }
        }
    }

    Shortcut { sequence: "Ctrl+R"; onActivated: win.set("record", !Theme.s["record"]) }
    Shortcut { sequence: "Ctrl+M"; onActivated: win.set("muted", !Theme.s["muted"]) }

    component Title: Text { property string label; text: Theme.tr(label); color: Theme.text; font.pixelSize: 15; font.weight: Font.DemiBold; topPadding: 6 }
    component Panel: Rectangle { color: Theme.panel; radius: Theme.radiusL; border.color: Theme.border }
    component Page: ScrollView {
        default property alias items: col.data
        contentWidth: availableWidth; clip: true
        ColumnLayout { id: col; width: parent.width; spacing: 8 }
    }
    component Wide: Btn { Layout.fillWidth: true }
    component Note: Text { color: Theme.muted; wrapMode: Text.Wrap; Layout.fillWidth: true }
    component Field: TextField { Layout.fillWidth: true; color: Theme.text; placeholderTextColor: Theme.muted
        background: Rectangle { radius: Theme.radius; color: Theme.surfaceHigh; border.color: parent.activeFocus ? Theme.primary : Theme.border } }

    RowLayout {
        anchors.fill: parent; anchors.margins: 12; spacing: 12

        Panel {
            Layout.preferredWidth: 230; Layout.fillHeight: true
            ColumnLayout {
                anchors.fill: parent; anchors.margins: 14; spacing: 8
                Title { label: "Sources" }
                Tgl { text: "Phone, USB"; key: "source.usb" }
                Tgl { text: "Phone, Wi-Fi"; key: "source.wifi" }
                Tgl { text: "Mirrorless or DSLR"; key: "source.dslr" }
                Tgl { text: "Webcam"; key: "source.webcam" }
                Tgl { text: "Screen capture"; key: "source.screen" }
                Wide { text: "Pair a phone"; onClicked: { pair.code = win.call("pair"); pair.open() } }
                Title { label: "Scenes" }
                ListView {
                    Layout.fillWidth: true; Layout.fillHeight: true; clip: true; spacing: 6
                    model: win.sceneNames
                    delegate: Btn {
                        required property string modelData
                        width: ListView.view.width; text: modelData
                        checked: Theme.s["scene"] === modelData; onClicked: win.set("scene", modelData)
                        TapHandler { acceptedButtons: Qt.RightButton; onTapped: win.call("removeScene", { name: modelData }) }
                    }
                }
                Wide { text: "New scene"; onClicked: win.call("newScene") }
                Tgl { text: "Virtual camera"; key: "virtualCamera" }
                Wide { text: "Settings"; onClicked: settings.open() }
            }
        }

        Viewfinder {
            Layout.fillWidth: true; Layout.fillHeight: true; live: win.live
            hint: backend.has_video ? "" : Theme.tr("No video yet. Plug in your phone or pick a webcam.")
            Image {
                id: picture
                anchors.fill: parent; anchors.margins: 3
                fillMode: Image.PreserveAspectFit; cache: false
                visible: backend.has_video
                source: backend.has_video ? "image://preview/" + backend.frame : ""
                // Drag text, image and other overlays on the picture to place them
                MouseArea {
                    anchors.centerIn: parent; width: picture.paintedWidth; height: picture.paintedHeight
                    property var target: null
                    property point last
                    onPressed: function(m) {
                        const x = m.x / width, y = m.y / height
                        target = null
                        for (const l of win.layers)
                            if (l.visible && l.kind !== "background" && x >= l.rect[0] && x <= l.rect[0] + l.rect[2] && y >= l.rect[1] && y <= l.rect[1] + l.rect[3]
                                && !(l.rect[2] >= 1 && l.rect[3] >= 1)) target = l.id
                        last = Qt.point(x, y)
                    }
                    onPositionChanged: function(m) {
                        if (target === null) return
                        const x = m.x / width, y = m.y / height
                        win.call("moveLayer", { id: target, dx: x - last.x, dy: y - last.y })
                        last = Qt.point(x, y)
                    }
                    onReleased: if (target !== null) win.call("moveLayer", { id: target, dx: 0, dy: 0, done: true })
                }
            }
            Rectangle {
                anchors.top: parent.top; anchors.topMargin: 18; anchors.horizontalCenter: parent.horizontalCenter
                width: status.width + 28; height: 30; radius: Theme.radius; color: Theme.surface
                Row {
                    id: status; anchors.centerIn: parent; spacing: 8
                    Rectangle { width: 8; height: 8; radius: 4; anchors.verticalCenter: parent.verticalCenter; color: win.live || Theme.s["record"] ? Theme.live : Theme.ok }
                    Text { text: backend.status; color: Theme.text; font.pixelSize: 12 }
                }
            }
            Rectangle {
                visible: backend.notice !== ""
                anchors.top: parent.top; anchors.topMargin: 56; anchors.horizontalCenter: parent.horizontalCenter
                width: Math.min(note.implicitWidth + 24, parent.width - 40); height: 28; radius: Theme.radius; color: Theme.surface
                Text { id: note; anchors.fill: parent; anchors.margins: 6; text: backend.notice; color: Theme.textMuted; elide: Text.ElideRight; horizontalAlignment: Text.AlignHCenter }
            }
            Rectangle {
                anchors.bottom: parent.bottom; anchors.bottomMargin: 20; anchors.horizontalCenter: parent.horizontalCenter
                width: bar.width + 32; height: bar.height + 20; radius: Theme.radiusL
                color: Theme.surface; border.color: Theme.border
                Row {
                    id: bar; anchors.centerIn: parent; spacing: 8
                    Level { value: backend.level; anchors.verticalCenter: parent.verticalCenter }
Dock { text: checked ? "Muted" : "Mute"; checked: Theme.s["muted"] === true; onClicked: win.set("muted", !Theme.s["muted"]); path: "M12 3a3 3 0 0 1 3 3v5a3 3 0 0 1-6 0V6a3 3 0 0 1 3-3zM5 11a7 7 0 0 0 14 0M12 18v3"; tint: Theme.live }
Dock { text: "Recordings"; path: "M4 5h16v14H4zM10 9l5 3-5 3z"; onClicked: { gallery.files = win.call("recordings"); gallery.open() } }
Dock { text: checked ? "Stop" : "Record"; checked: Theme.s["record"] === true; onClicked: win.set("record", !Theme.s["record"]); path: "M12 5a7 7 0 1 0 0 14a7 7 0 1 0 0-14zM12 10a2 2 0 1 0 0 4a2 2 0 1 0 0-4z"; tint: Theme.live }
Dock { text: win.live ? "End stream" : "Go live"; path: "M12 11v2M8 8a6 6 0 0 0 0 8M16 8a6 6 0 0 1 0 8M5 5a10 10 0 0 0 0 14M19 5a10 10 0 0 1 0 14"; emphasis: true; tint: Theme.live; checked: Theme.s["live"] === true; onClicked: win.set("live", !Theme.s["live"]) }
                }
            }
        }

        Panel {
            Layout.preferredWidth: 310; Layout.fillHeight: true
            ColumnLayout {
                anchors.fill: parent; anchors.margins: 12; spacing: 10
                Tabs { id: tabs; names: ["Image", "Effects", "Layers", "Audio", "Live"] }
                StackLayout {
                    currentIndex: tabs.current
                    Page {
                        Pick { label: "Preset"; key: "image.preset"; model: { Theme.s["image.preset"]; return win.call("presets") } }
                        Pick { label: "Lens"; key: "image.lens"; model: ["Main 1×", "Ultra wide 0.5×", "Telephoto 3×", "Front"] }
                        Sld { label: "Zoom"; key: "image.zoom"; from: 1; to: 5; value: 1 }
                        Tgl { text: "Auto focus"; key: "image.autoFocus" }
                        Sld { label: "Manual focus"; key: "image.focus"; from: 0; to: 1; value: 0.5; enabled: !Theme.s["image.autoFocus"] }
                        Sld { label: "Exposure"; key: "image.exposure"; from: -2; to: 2 }
                        Sld { label: "White balance"; key: "image.whiteBalance" }
                        Sld { label: "Saturation"; key: "image.saturation" }
                        Sld { label: "Contrast"; key: "image.contrast" }
                        Tgl { text: "Auto framing"; key: "image.autoFraming" }
                        Tgl { text: "Mirror image"; key: "image.mirror" }
                        Wide { text: "Rotate 90°"; onClicked: win.call("rotate") }
                        Wide { text: "Save as preset"; onClicked: win.call("savePreset") }
                    }
                    Page {
                        Pick { label: "Background"; key: "fx.background"; model: ["Original", "Blur", "Replace", "Remove"] }
                        Wide { text: "Choose background image"; onClicked: chooser.pick(f => win.call("backgroundImage", { path: f })) }
                        Sld { label: "Portrait depth"; key: "fx.depth"; from: 0; to: 10 }
                        Sld { label: "Retouch"; key: "fx.retouch"; from: 0; to: 10 }
                        Sld { label: "Fill light"; key: "fx.fill"; from: 0; to: 10 }
                        Tgl { text: "Spotlight"; key: "fx.spotlight" }
                        Tgl { text: "Low-light compensation"; key: "fx.lowLight" }
                        Pick { label: "AR effect"; key: "fx.ar"; model: ["None", "Glasses", "Warm film", "Sparkle"] }
                    }
                    Page {
                        Title { label: "Add to scene" }
                        Wide { text: "Add camera"; onClicked: win.call("addLayer", { kind: "camera", value: "0" }) }
                        Wide { text: "Add text"; onClicked: win.call("addLayer", { kind: "text", value: "Text" }) }
                        Wide { text: "Add image or gif"; onClicked: chooser.pick(f => win.call("addLayer", { kind: "image", value: f })) }
                        Wide { text: "Add web overlay"; onClicked: win.call("addLayer", { kind: "web", value: "https://" }) }
                        Wide { text: "Add chat"; onClicked: win.call("addLayer", { kind: "chat", value: "" }) }
                        Wide { text: "Add background"; onClicked: chooser.pick(f => win.call("addLayer", { kind: "background", value: f })) }
                        Wide { text: "Add lower third"; onClicked: win.call("addLayer", { kind: "lowerthird", value: "Name, title" }) }
                        Title { label: "Layers" }
                        Repeater {
                            model: win.layerIds
                            ColumnLayout {
                                id: row
                                required property var modelData
                                readonly property int lid: modelData[0]
                                readonly property string kind: modelData[1]
                                Layout.fillWidth: true; spacing: 2
                                RowLayout {
                                    Tgl { text: row.kind; checked: win.layer(row.lid).visible; onToggled: win.call("layerVisible", { id: row.lid, on: checked }) }
                                    CheckBox { visible: Theme.s["layout.group"] === true; checked: win.layer(row.lid).grouped; onToggled: win.call("layerGrouped", { id: row.lid, on: checked }) }
                                    Btn { text: "✕"; onClicked: win.call("removeLayer", { id: row.lid }) }
                                }
                                Field {
                                    visible: row.kind !== "screen"
                                    text: win.layer(row.lid).value
                                    placeholderText: row.kind === "camera" ? "0, 1" : row.kind
                                    onEditingFinished: win.call("layerValue", { id: row.lid, value: text })
                                }
                            }
                        }
                        Field { placeholderText: Theme.tr("Twitch channel for chat"); text: Theme.s["chat.channel"] || ""; onEditingFinished: win.set("chat.channel", text) }
                        Title { label: "Layout" }
                        Tgl { text: "Picture in picture"; key: "layout.pip" }
                        Tgl { text: "Split video"; key: "layout.split" }
                        Tgl { text: "Group selected layers"; key: "layout.group" }
                        Pick { label: "Transition"; key: "layout.transition"; model: ["Cut", "Fade", "Slide"] }
                    }
                    Page {
                        Pick { label: "Microphone"; key: "audio.mic"; model: ["Phone", "USB microphone", "Bluetooth", "Built-in"] }
                        Sld { label: "Mic volume"; key: "audio.micVolume"; from: 0; to: 10; value: 7 }
                        Sld { label: "Desktop audio"; key: "audio.desktopVolume"; from: 0; to: 10; value: 5 }
                        Tgl { text: "Noise reduction"; key: "audio.noise" }
                        Tgl { text: "Monitor audio"; key: "audio.monitor" }
                        Sld { label: "Audio delay (ms)"; key: "audio.delay"; from: 0; to: 500 }
                    }
                    Page {
                        Title { label: "Destinations" }
                        Repeater {
                            model: ["Twitch", "YouTube", "Kick", "Instagram", "Facebook", "Custom RTMP"]
                            Tgl { required property string modelData; text: modelData; key: "dest." + modelData }
                        }
                        Note { text: Theme.tr("Stream keys are set in Settings, Stream.") }
                        Title { label: "Output" }
                        Tgl { text: "Landscape and portrait together"; key: "out.both" }
                        Tgl { text: "Record each source separately"; key: "out.separate" }
                    }
                }
            }
        }
    }

    FileDialog {
        id: chooser
        property var done
        function pick(f) { done = f; open() }
        nameFilters: ["Images (*.png *.jpg *.jpeg *.gif *.webp)"]
        onAccepted: done(selectedFile.toString())
    }
    FolderDialog { id: folderChooser; onAccepted: win.call("folder", { path: selectedFolder.toString() }) }

    Popup {
        id: settings
        parent: win.contentItem; anchors.centerIn: parent; width: 640; height: 560; modal: true; padding: 20
        background: Panel { border.color: Theme.raised }
        property var plan: ({ enforced: false, pro: true })
        onAboutToShow: { plan = win.call("planInfo"); destination.load() }
        ColumnLayout {
            anchors.fill: parent; spacing: 12
            LayoutMirroring.enabled: Theme.rtl; LayoutMirroring.childrenInherit: true
            Tabs { id: st; names: ["General", "Video", "Recording", "Stream", "Devices", "Plan"] }
            StackLayout {
                currentIndex: st.current
                Page {
                    Pick { label: "Language"; key: "general.language"; model: ["English", "فارسی"] }
                    Pick { label: "Color theme"; key: "general.theme"; model: Object.keys(Theme.themes) }
                    Tgl { text: "Start with the computer"; key: "general.autostart" }
                    Tgl { text: "Keep running in the tray"; key: "general.tray" }
                    Tgl { text: "Check for updates"; key: "general.updates" }
                    Wide { text: "Quit"; onClicked: win.call("quit") }
                }
                Page {
                    Pick { label: "Resolution"; key: "video.resolution"; model: ["720p", "1080p (Pro)", "4K (Pro)"] }
                    Pick { label: "Frame rate"; key: "video.fps"; model: ["30 fps", "24 fps", "60 fps"] }
                    Pick { label: "Codec"; key: "video.codec"; model: ["H.264", "HEVC"] }
                    Tgl { text: "Hardware encoding"; key: "video.hardware" }
                }
                Page {
                    Pick { label: "Format"; key: "rec.format"; model: ["MP4", "MOV", "MKV"] }
                    Pick { label: "Quality"; key: "rec.quality"; model: ["High", "Medium", "Small file"] }
                    Note { text: Theme.tr("Save to:") + " " + (Theme.s["rec.folder"] || "") }
                    Wide { text: "Change folder"; onClicked: folderChooser.open() }
                }
                Page {
                    Pick { label: "Bitrate"; key: "stream.bitrate"; model: ["6000 kbps", "4500 kbps", "2500 kbps"] }
                    ComboBox {
                        id: destination
                        Layout.fillWidth: true
                        model: ["Twitch", "YouTube", "Kick", "Instagram", "Facebook", "Custom RTMP"]
                        function load() {
                            const d = win.call("streamGet", { name: currentText })
                            server.text = d.url; server.placeholderText = d.default || Theme.tr("RTMP server URL"); streamKey.text = d.key
                        }
                        onActivated: load()
                    }
                    Field { id: server; onTextEdited: win.call("streamSet", { name: destination.currentText, field: "url", value: text }) }
                    Field { id: streamKey; placeholderText: Theme.tr("Stream key"); echoMode: TextInput.Password
                        onTextEdited: win.call("streamSet", { name: destination.currentText, field: "key", value: text }) }
                }
                Page {
                    Tgl { text: "Connect paired phones automatically"; key: "devices.autoconnect" }
                    Tgl { text: "Elgato Stream Deck"; key: "devices.streamdeck" }
                    Wide { text: "Forget paired phones"; onClicked: win.call("forgetPhones") }
                    Wide { text: "Reinstall virtual camera"; onClicked: win.call("installCamera") }
                }
                Page {
                    Title { label: settings.plan.pro ? "Pro" : "Free plan" }
                    Note { text: Theme.tr(settings.plan.enforced ? "Pro adds resolutions up to 4K and priority support." : "All features are unlocked in this build.") }
                    Field { visible: settings.plan.enforced; placeholderText: Theme.tr("Licence key"); text: Theme.s["license.key"] || ""
                        onEditingFinished: { win.set("license.key", text); settings.plan = win.call("planInfo") } }
                    Wide { text: "Upgrade to Pro"; visible: settings.plan.enforced && !settings.plan.pro; onClicked: win.call("upgrade") }
                }
            }
            Btn { text: "Done"; Layout.alignment: Qt.AlignRight; onClicked: settings.close() }
        }
    }

    Popup {
        id: gallery
        property var files: []
        parent: win.contentItem; anchors.centerIn: parent; width: 460; modal: true; padding: 20
        background: Panel {}
        ColumnLayout {
            anchors.fill: parent
            Title { label: "Recordings" }
            Note { visible: gallery.files.length === 0; text: Theme.tr("No recordings yet. Press Record to make one.") }
            ListView {
                Layout.fillWidth: true; Layout.preferredHeight: Math.min(300, gallery.files.length * 42); clip: true; spacing: 6
                model: gallery.files
                delegate: RowLayout {
                    required property string modelData
                    width: ListView.view.width
                    Btn { text: modelData; Layout.fillWidth: true; onClicked: win.call("openRecording", { name: modelData }) }
                    Btn { text: "✕"; onClicked: { win.call("deleteRecording", { name: modelData }); gallery.files = win.call("recordings") } }
                }
            }
            RowLayout {
                Btn { text: "Open folder"; onClicked: win.call("openFolder") }
                Btn { text: "Close"; onClicked: gallery.close() }
            }
        }
    }
    Popup {
        id: pair
        property var code: null
        parent: win.contentItem; anchors.centerIn: parent; modal: true; padding: 24
        background: Panel {}
        ColumnLayout {
            spacing: 14
            Title { label: "Scan with your phone" }
            Rectangle {
                width: 280; height: 280; radius: 8; color: "white"
                Canvas {
                    id: qr
                    anchors.fill: parent; anchors.margins: 16
                    onPaint: {
                        const g = getContext("2d"); g.reset()
                        if (!pair.code) return
                        const n = pair.code.n, k = Math.floor(width / n), o = (width - k * n) / 2
                        g.fillStyle = "black"
                        for (let i = 0; i < n * n; i++) if (pair.code.bits[i]) g.fillRect(o + (i % n) * k, o + Math.floor(i / n) * k, k, k)
                    }
                }
            }
            TextEdit { Layout.preferredWidth: 280; readOnly: true; selectByMouse: true; wrapMode: TextEdit.WrapAnywhere; color: Theme.textMuted; font.pixelSize: 10; text: pair.code ? pair.code.url : "" }
            Wide { text: "Close"; onClicked: pair.close() }
        }
        onOpened: qr.requestPaint()
    }
}
