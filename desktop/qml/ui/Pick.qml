import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
ColumnLayout {
    property string label
    property string key
    // Text fields of the chosen row stay in English; only the display is translated
    property alias model: c.model
    Layout.fillWidth: true; spacing: 4
    Text { text: Theme.tr(parent.label); color: Theme.muted }
    ComboBox {
        id: c; Layout.fillWidth: true; implicitHeight: Theme.control
        displayText: Theme.tr(currentText)
        delegate: ItemDelegate {
            required property var modelData
            required property int index
            width: c.width; text: Theme.tr(modelData); highlighted: c.highlightedIndex === index
        }
        onActivated: if (parent.key) backend.set(parent.key, JSON.stringify(currentText))
        Binding { target: c; property: "currentIndex"; when: c.parent.key !== ""; value: c.model ? Math.max(0, c.model.indexOf(Theme.s[c.parent.key])) : 0; restoreMode: Binding.RestoreNone }
        background: Rectangle { radius: Theme.radius; color: Theme.surfaceHigh; border.color: c.visualFocus ? Theme.primary : Theme.border }
        palette.button: Theme.raised; palette.buttonText: Theme.text
        palette.window: Theme.raised; palette.text: Theme.text
        palette.highlightedText: Theme.bg; palette.highlight: Theme.accent
        palette.light: Theme.accent; palette.mid: Theme.raised; palette.dark: Theme.text
    }
}
