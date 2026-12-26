import QtQuick
// Camera preview with tally frame and corner marks.
// Put a VideoOutput as a child to show real video.
Rectangle {
    id: v
    property bool live: false
    property string hint: "No video yet. Plug in your phone or pick a webcam."
    radius: Theme.radiusL; clip: true
    color: "#000000"
    border.width: live ? 3 : 1
    border.color: live ? Theme.live : Theme.border
    Text { anchors.centerIn: parent; text: v.hint; width: v.width - 48; wrapMode: Text.Wrap; horizontalAlignment: Text.AlignHCenter; color: "#A2A8A9" }
}
