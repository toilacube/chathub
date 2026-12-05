import QtQuick
import QtQuick.Controls
import QtQuick.Controls.Material
import QtQuick.Layouts
import Chathub

// Every shortcut, shown with F1. They all use Ctrl so typing in a chat is
// never taken for a command.
Popup {
    id: overlay

    modal: true
    anchors.centerIn: parent
    padding: 24
    Material.roundedScale: theme.radius

    background: Rectangle {
        color: Colors.surface
        radius: theme.radius
        border.color: Colors.border
    }

    Overlay.modal: Rectangle { color: Colors.overlay }

    readonly property var shortcuts: [
        ["Ctrl+1 … Ctrl+9", qsTr("Open a service")],
        ["Ctrl+Tab / Ctrl+Shift+Tab", qsTr("Next / previous service")],
        ["Ctrl+\\ · Ctrl+click", qsTr("Split view")],
        ["Ctrl+R", qsTr("Reload the service")],
        ["Ctrl+= / Ctrl+- / Ctrl+0", qsTr("Zoom in / out / reset")],
        ["Ctrl+Shift+D", qsTr("Do not disturb")],
        ["Ctrl+Shift+L", qsTr("Light or dark")],
        ["Ctrl+,", qsTr("Settings")],
        ["Ctrl+W", qsTr("Hide the window (chats keep running)")],
        ["Ctrl+Q", qsTr("Quit")],
        ["F1", qsTr("Show this list")],
        ["Telegram · Slack · Zalo", qsTr("Only Ctrl+1 … 9, Ctrl+Tab, Ctrl+W, Ctrl+Q and F1: other keys go to the app")],
    ]

    ColumnLayout {
        spacing: 12

        Label {
            text: qsTr("Keyboard shortcuts")
            font.pixelSize: 18
            font.bold: true
        }

        GridLayout {
            columns: 2
            columnSpacing: 24
            rowSpacing: 8

            Repeater {
                model: overlay.shortcuts.length * 2
                delegate: Label {
                    required property int index
                    readonly property var entry: overlay.shortcuts[Math.floor(index / 2)]
                    text: entry[index % 2]
                    color: index % 2 === 0 ? theme.accent : Material.foreground
                    font.bold: index % 2 === 0
                }
            }
        }
    }
}
