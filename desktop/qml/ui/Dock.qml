import QtQuick
import QtQuick.Controls.Basic
// Round icon button with a caption, for floating control bars
AbstractButton {
    id: b
    property string path
    property color tint: Theme.primary
    property bool emphasis: false
    implicitWidth: 66; implicitHeight: 68
    contentItem: Item {
        Rectangle {
            id: c
            width: 46; height: 46; radius: Theme.radiusL; anchors.horizontalCenter: parent.horizontalCenter
            color: b.checked || b.emphasis ? b.tint : b.hovered ? Qt.lighter(Theme.surfaceHigh, 1.2) : Theme.surfaceHigh
            scale: b.down ? 0.92 : 1
            border.width: b.visualFocus ? 2 : 0; border.color: Theme.accent
            Behavior on scale { NumberAnimation { duration: 90 } }
            Image {
                anchors.centerIn: parent; sourceSize: Qt.size(22, 22)
                source: "data:image/svg+xml;utf8,<svg xmlns='http://www.w3.org/2000/svg' width='24' height='24' viewBox='0 0 24 24' fill='none' stroke='" + String(b.checked || b.emphasis ? (b.tint == Theme.danger ? Theme.dangerText : Theme.primaryText) : Theme.text).replace("#", "%23") + "' stroke-width='1.8' stroke-linecap='round' stroke-linejoin='round'><path d='" + b.path + "'/></svg>"
            }
        }
        Text { text: Theme.tr(b.text); color: Theme.text; font.pixelSize: 11; anchors.bottom: parent.bottom; anchors.horizontalCenter: parent.horizontalCenter }
    }
}
