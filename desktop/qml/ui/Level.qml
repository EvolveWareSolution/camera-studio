import QtQuick
Row {
    property real value: 0.6
    spacing: 3
    Repeater {
        model: 16
        Rectangle {
            required property int index
            width: 5; height: 18; radius: 2
            color: index / 16 >= value ? Theme.raised : index > 12 ? Theme.live : Theme.ok
        }
    }
}
