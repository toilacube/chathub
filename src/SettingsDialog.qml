import QtQuick
import QtQuick.Controls
import QtQuick.Controls.Material
import QtQuick.Layouts
import Chathub

// Per-service switches: on or off, desktop notifications, sound, and
// sleeping when unused. Every change is saved at once.
Dialog {
    id: dialog

    modal: true
    anchors.centerIn: parent
    width: Math.min(parent.width - 48, 720)
    title: qsTr("Settings")
    Material.roundedScale: theme.radius

    background: Rectangle {
        color: Colors.surface
        radius: theme.radius
        border.color: Colors.border
    }

    Overlay.modal: Rectangle { color: Colors.overlay }

    // Material gives the header and footer panels of their own; keep the
    // dialog one flat surface.
    header: Label {
        text: dialog.title
        padding: 24
        bottomPadding: 8
        font.pixelSize: 20
    }

    footer: DialogButtonBox {
        background: null
        Button {
            text: qsTr("Close")
            flat: true
            DialogButtonBox.buttonRole: DialogButtonBox.RejectRole
        }
    }

    ColumnLayout {
        anchors.fill: parent
        spacing: 4

        GridLayout {
            Layout.fillWidth: true
            columns: 5
            columnSpacing: 8
            rowSpacing: 0

            Label { text: qsTr("Service"); opacity: 0.6; Layout.fillWidth: true }
            Label { text: qsTr("On"); opacity: 0.6; Layout.alignment: Qt.AlignHCenter }
            Label { text: qsTr("Notifications"); opacity: 0.6; Layout.alignment: Qt.AlignHCenter }
            Label { text: qsTr("Sound"); opacity: 0.6; Layout.alignment: Qt.AlignHCenter }
            Label { text: qsTr("Sleep when unused"); opacity: 0.6; Layout.alignment: Qt.AlignHCenter }

            Repeater {
                model: services

                delegate: Label {
                    required property var model
                    Layout.row: model.index + 1
                    Layout.column: 0
                    Layout.fillWidth: true
                    text: model.name
                    font.pixelSize: 15
                }
            }
            Repeater {
                model: services
                delegate: Switch {
                    required property var model
                    Layout.row: model.index + 1
                    Layout.column: 1
                    Layout.alignment: Qt.AlignHCenter
                    checked: model.enabled
                    onToggled: services.setEnabled(model.index, checked)
                }
            }
            Repeater {
                model: services
                delegate: Switch {
                    required property var model
                    Layout.row: model.index + 1
                    Layout.column: 2
                    Layout.alignment: Qt.AlignHCenter
                    // The desktop apps notify by themselves.
                    visible: !model.native
                    enabled: model.enabled
                    checked: model.notifications
                    onToggled: services.setNotifications(model.index, checked)
                }
            }
            Repeater {
                model: services
                delegate: Switch {
                    required property var model
                    Layout.row: model.index + 1
                    Layout.column: 3
                    Layout.alignment: Qt.AlignHCenter
                    // The desktop apps notify by themselves.
                    visible: !model.native
                    enabled: model.enabled
                    checked: model.sound
                    onToggled: services.setSound(model.index, checked)
                }
            }
            Repeater {
                model: services
                delegate: Switch {
                    required property var model
                    Layout.row: model.index + 1
                    Layout.column: 4
                    Layout.alignment: Qt.AlignHCenter
                    enabled: model.enabled
                    checked: model.hibernate
                    onToggled: services.setHibernate(model.index, checked)
                }
            }
        }

        MenuSeparator { Layout.fillWidth: true }

        Switch {
            text: qsTr("Do not disturb: no desktop notifications from any service")
            checked: services.doNotDisturb
            onToggled: services.doNotDisturb = checked
        }

        Label {
            Layout.fillWidth: true
            Layout.topMargin: 8
            wrapMode: Text.WordWrap
            opacity: 0.6
            font.pixelSize: 12
            text: qsTr("A sleeping service frees its memory after %1 minutes out of sight and gets no messages until you open it again, so leave it off for chats you need notifications from. Turning a service off unloads it entirely; you stay signed in.").arg(services.hibernateMinutes)
        }
    }
}
