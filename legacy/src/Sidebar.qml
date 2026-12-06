import QtQuick
import QtQuick.Controls
import QtQuick.Controls.Material
import QtQuick.Layouts
import Chathub

// The column of services on the left: one button each with its unread
// badge, and split view, light or dark, do-not-disturb and settings at the
// bottom.
Rectangle {
    id: sidebar

    signal settingsRequested()
    signal reloadRequested(int row)

    implicitWidth: 64
    color: Colors.sidebar

    ColumnLayout {
        anchors.fill: parent
        anchors.topMargin: 10
        anchors.bottomMargin: 10
        spacing: 6

        Repeater {
            model: services

            delegate: ServiceButton {
                Layout.alignment: Qt.AlignHCenter
                onReloadRequested: row => sidebar.reloadRequested(row)
            }
        }

        Item { Layout.fillHeight: true }

        SidebarIconButton {
            Layout.alignment: Qt.AlignHCenter
            source: "qrc:/icons/split.svg"
            highlighted: services.splitLeft >= 0
            tip: services.splitLeft >= 0 ? qsTr("Close split view (Ctrl+\\)") : qsTr("Split view (Ctrl+\\)")
            onClicked: services.toggleSplit()
        }

        SidebarIconButton {
            Layout.alignment: Qt.AlignHCenter
            source: services.lightMode ? "qrc:/icons/moon-outline.svg" : "qrc:/icons/sun.svg"
            tip: services.lightMode ? qsTr("Dark mode (Ctrl+Shift+L)") : qsTr("Light mode (Ctrl+Shift+L)")
            onClicked: services.lightMode = !services.lightMode
        }

        SidebarIconButton {
            Layout.alignment: Qt.AlignHCenter
            source: services.doNotDisturb ? "qrc:/icons/bell-off.svg" : "qrc:/icons/bell.svg"
            tip: services.doNotDisturb ? qsTr("Do not disturb is on (Ctrl+Shift+D)")
                                       : qsTr("Do not disturb (Ctrl+Shift+D)")
            onClicked: services.doNotDisturb = !services.doNotDisturb
        }

        SidebarIconButton {
            Layout.alignment: Qt.AlignHCenter
            source: "qrc:/icons/gear.svg"
            tip: qsTr("Settings (Ctrl+,)")
            onClicked: sidebar.settingsRequested()
        }
    }

    component SidebarIconButton: ItemDelegate {
        id: iconButton
        property url source
        property string tip
        implicitWidth: 44
        implicitHeight: 44
        padding: 0
        display: AbstractButton.IconOnly
        // Tinted, so the line icons read on either sidebar; the crossed bell
        // keeps its red.
        icon.source: source
        icon.width: 20
        icon.height: 20
        icon.color: source.toString().endsWith("bell-off.svg") ? Colors.badge
                  : highlighted ? theme.accent : Colors.icon
        opacity: hovered || highlighted ? 1 : 0.8
        Material.roundedScale: theme.radius
        ToolTip.visible: hovered
        ToolTip.delay: 400
        ToolTip.text: tip
    }

    component ServiceButton: Item {
        id: button

        required property int index
        required property var model
        readonly property bool active: services.current === index
        // The other pane of a split view.
        readonly property bool beside: !active && (index === services.splitLeft || index === services.splitRight)

        signal reloadRequested(int row)

        visible: model.enabled
        implicitWidth: 64
        implicitHeight: model.enabled ? 52 : 0

        // Which service is showing: a bar in the accent on the edge, fainter
        // for the other pane of a split.
        Rectangle {
            anchors.left: parent.left
            anchors.verticalCenter: parent.verticalCenter
            width: 3
            height: button.active || button.beside ? 32 : (mouse.containsMouse ? 16 : 0)
            radius: 1.5
            color: theme.accent
            opacity: button.beside ? 0.45 : 1
            Behavior on height { NumberAnimation { duration: 120 } }
        }

        Rectangle {
            id: tile
            anchors.centerIn: parent
            width: 40
            height: 40
            radius: Math.min(10, Math.max(theme.radius, 6))
            color: favicon.status === Image.Ready ? (button.active || button.beside ? Colors.surfaceActive : Colors.surface) : button.model.color
            opacity: button.model.sleeping ? 0.45 : 1

            Image {
                id: favicon
                anchors.centerIn: parent
                width: 26
                height: 26
                source: button.model.icon
                sourceSize: Qt.size(52, 52)
                smooth: true
                visible: status === Image.Ready
            }

            Label {
                anchors.centerIn: parent
                visible: favicon.status !== Image.Ready
                text: button.model.initial
                color: "white"
                font.pixelSize: 18
                font.bold: true
            }
        }

        // Asleep: a small moon on the tile.
        Image {
            visible: button.model.sleeping
            source: "qrc:/icons/moon.svg"
            sourceSize: Qt.size(16, 16)
            x: tile.x - 5
            y: tile.y + tile.height - 12
        }

        // Notifications off for this service: a small crossed bell.
        Image {
            visible: !button.model.notifications
            source: "qrc:/icons/bell-off.svg"
            sourceSize: Qt.size(13, 13)
            x: tile.x + tile.width - 9
            y: tile.y + tile.height - 9
        }

        // Unread: the count when the service gives one (up to 99+), a red dot
        // otherwise.
        Rectangle {
            visible: button.model.attention
            readonly property bool counted: button.model.badgeText !== ""
            x: tile.x + tile.width - width + 6
            y: tile.y - 5
            height: counted ? 18 : 10
            width: counted ? Math.max(18, countLabel.implicitWidth + 10) : 10
            radius: height / 2
            color: Colors.badge
            border.color: Colors.sidebar
            border.width: 2

            Label {
                id: countLabel
                anchors.centerIn: parent
                visible: parent.counted
                text: button.model.badgeText
                color: "white"
                font.pixelSize: 10
                font.bold: true
            }
        }

        MouseArea {
            id: mouse
            anchors.fill: parent
            hoverEnabled: true
            acceptedButtons: Qt.LeftButton | Qt.RightButton
            onClicked: function(event) {
                if (event.button === Qt.RightButton)
                    menu.popup()
                else if (event.modifiers & Qt.ControlModifier)
                    services.openSplit(button.index)
                else
                    services.current = button.index
            }
        }

        ToolTip.visible: mouse.containsMouse && !menu.visible
        ToolTip.delay: 400
        ToolTip.text: {
            const position = positionOf(button.index)
            return position <= 9 ? qsTr("%1 (Ctrl+%2)").arg(button.model.name).arg(position) : button.model.name
        }

        function positionOf(row) {
            for (let i = 0; i < 9; ++i)
                if (services.enabledAt(i) === row)
                    return i + 1
            return 99
        }

        Menu {
            id: menu
            Material.roundedScale: theme.radius

            MenuItem {
                text: button.model.native ? qsTr("Restart %1").arg(button.model.name) : qsTr("Reload")
                onTriggered: button.reloadRequested(button.index)
            }
            MenuItem {
                text: qsTr("Open beside (Ctrl+click)")
                enabled: !button.active && !button.beside
                onTriggered: services.openSplit(button.index)
            }
            MenuItem {
                text: qsTr("Close split view")
                visible: services.splitLeft >= 0
                height: visible ? implicitHeight : 0
                onTriggered: services.closeSplit()
            }
            MenuSeparator {}
            // The desktop apps send their own notifications (set in the app).
            MenuItem {
                text: qsTr("Notifications")
                visible: !button.model.native
                height: visible ? implicitHeight : 0
                checkable: true
                checked: button.model.notifications
                onTriggered: services.setNotifications(button.index, checked)
            }
            MenuItem {
                text: qsTr("Sound")
                visible: !button.model.native
                height: visible ? implicitHeight : 0
                checkable: true
                checked: button.model.sound
                onTriggered: services.setSound(button.index, checked)
            }
            MenuItem {
                text: qsTr("Sleep when unused for %1 minutes").arg(services.hibernateMinutes)
                checkable: true
                checked: button.model.hibernate
                onTriggered: services.setHibernate(button.index, checked)
            }
            MenuItem {
                text: qsTr("Sleep now")
                enabled: !button.active && !button.model.sleeping
                onTriggered: services.sleep(button.index)
            }
            MenuSeparator {}
            MenuItem {
                text: qsTr("Turn off %1").arg(button.model.name)
                onTriggered: services.setEnabled(button.index, false)
            }
        }
    }
}
