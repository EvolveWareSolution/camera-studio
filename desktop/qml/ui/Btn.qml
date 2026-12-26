import QtQuick
import QtQuick.Controls.Basic
Button {
    id: b
    property color tint: Theme.accent
    implicitHeight: Theme.control; leftPadding: Theme.s4; rightPadding: Theme.s4
    font.pixelSize: 14; font.weight: Font.Medium
    contentItem: Text {
        text: Theme.tr(b.text); font: b.font; elide: Text.ElideRight
        color: b.checked ? (b.tint == Theme.danger ? Theme.dangerText : Theme.primaryText) : Theme.text
        horizontalAlignment: Text.AlignHCenter; verticalAlignment: Text.AlignVCenter
    }
    background: Rectangle {
        radius: Theme.radius
        color: b.checked ? b.tint : (b.hovered ? Qt.lighter(Theme.raised, 1.2) : Theme.raised)
        border.width: b.visualFocus ? 2 : 0; border.color: Theme.accent
        opacity: b.down ? 0.75 : 1
    }
}
