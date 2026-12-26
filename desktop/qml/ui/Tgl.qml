import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
Switch {
    id: s
    // Name of the engine setting this switch shows and changes
    property string key
    onToggled: if (key) backend.set(key, JSON.stringify(checked))
    Binding { target: s; property: "checked"; when: s.key !== ""; value: Theme.s[s.key] === true; restoreMode: Binding.RestoreNone }
    Layout.fillWidth: true; implicitHeight: 34
    indicator: Rectangle {
        x: s.width - width; y: (s.height - height) / 2; width: 40; height: 22; radius: 11
        color: s.checked ? Theme.primary : Theme.outline
        border.width: s.visualFocus ? 2 : 0; border.color: Theme.text
        Rectangle { x: s.checked ? 21 : 3; y: 3; width: 16; height: 16; radius: 8; color: s.checked ? Theme.primaryText : Theme.text }
    }
    contentItem: Text { text: Theme.tr(s.text); color: Theme.text; verticalAlignment: Text.AlignVCenter; rightPadding: 48; elide: Text.ElideRight }
}
