import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
ColumnLayout {
    id: r
    property string label
    property string key
    property real from: -5
    property real to: 5
    property real value: 0
    Layout.fillWidth: true; spacing: 0
    RowLayout {
        Text { text: Theme.tr(r.label); color: Theme.muted; Layout.fillWidth: true }
        Text { text: s.value.toFixed(1); color: Theme.text }
    }
    Slider {
        id: s; Layout.fillWidth: true; from: r.from; to: r.to; value: r.value
        onMoved: if (r.key) backend.set(r.key, JSON.stringify(value))
        Binding { target: s; property: "value"; when: r.key !== "" && !s.pressed && Theme.s[r.key] !== undefined; value: Theme.s[r.key]; restoreMode: Binding.RestoreNone }
        background: Rectangle {
            y: s.height / 2 - 2; width: s.width; height: 4; radius: 2; color: Theme.outline
            Rectangle { width: s.visualPosition * parent.width; height: 4; radius: 2; color: Theme.accent }
        }
        handle: Rectangle {
            x: s.visualPosition * (s.width - width); y: s.height / 2 - 8
            width: 16; height: 16; radius: 8; color: Theme.text
        }
    }
}
