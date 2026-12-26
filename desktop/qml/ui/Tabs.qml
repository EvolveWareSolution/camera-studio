import QtQuick
import QtQuick.Controls.Basic
import QtQuick.Layouts
Rectangle {
    id: t
    property var names: []
    property int current: 0
    Layout.fillWidth: true; implicitHeight: 44; radius: Theme.radiusL; color: Theme.bg; border.color: Theme.border
    RowLayout {
        anchors.fill: parent; anchors.margins: 3; spacing: 0
        Repeater {
            model: t.names
            AbstractButton {
                id: tab
                required property int index
                required property string modelData
                Layout.fillWidth: true; Layout.fillHeight: true
                onClicked: t.current = index
                background: Rectangle { radius: Theme.radius; color: t.current === tab.index ? Theme.primary : "transparent"; border.width: tab.visualFocus ? 1 : 0; border.color: Theme.accent }
                contentItem: Text { text: Theme.tr(tab.modelData); font.pixelSize: 12; color: t.current === tab.index ? Theme.primaryText : Theme.textMuted; horizontalAlignment: Text.AlignHCenter; verticalAlignment: Text.AlignVCenter }
            }
        }
    }
}
