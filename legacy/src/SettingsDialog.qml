import QtQuick
import QtQuick.Controls
import QtQuick.Controls.Material
import QtQuick.Layouts
import Chathub

// Per-service switches: on or off, desktop notifications, sound, and
// sleeping when unused. Every change is saved at once. Then zalo-cli.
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

    // zalo-cli may have been installed or removed since.
    onAboutToShow: zaloTools.refresh()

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

        // zalo-cli: Zalo from the terminal and from Claude Code, through the
        // Zalo running here (zalo-cli starts it in Chathub when needed).
        MenuSeparator { Layout.fillWidth: true; Layout.topMargin: 8 }

        Label { text: qsTr("Zalo CLI"); font.pixelSize: 15 }

        Label {
            Layout.fillWidth: true
            wrapMode: Text.WordWrap
            opacity: 0.6
            font.pixelSize: 12
            text: qsTr("Read and send Zalo messages from the terminal or from Claude Code, through the Zalo in Chathub. zalo-cli opens Zalo here when it is not running.")
        }

        GridLayout {
            Layout.fillWidth: true
            Layout.topMargin: 4
            columns: 2
            columnSpacing: 16
            rowSpacing: 2

            component Status: Label {
                property bool ok
                Layout.fillWidth: true
                elide: Text.ElideMiddle
                opacity: ok ? 1 : 0.6
            }

            Label { text: "zalo-cli" }
            Status {
                ok: zaloTools.cliPath !== ""
                text: ok ? "✓ " + zaloTools.cliPath
                         : zaloTools.source === "" ? qsTr("Zalo for Linux is not installed")
                                                   : qsTr("Not installed")
            }
            Label { text: qsTr("Claude Code skills") }
            Status {
                ok: zaloTools.skillsInstalled
                text: ok ? "✓ zalo, zalo-history, zalo-send" : qsTr("Not installed")
            }
            Label { text: qsTr("Claude Code MCP server") }
            Status {
                ok: zaloTools.mcpRegistered
                text: ok ? "✓ zalo" : qsTr("Not added")
            }
        }

        Flow {
            Layout.fillWidth: true
            spacing: 8

            Button {
                text: qsTr("Install zalo-cli and skills")
                enabled: zaloTools.source !== "" && !zaloTools.busy
                         && (zaloTools.cliPath === "" || !zaloTools.skillsInstalled)
                onClicked: zaloTools.install()
            }
            Button {
                text: zaloTools.busy ? qsTr("Adding...") : qsTr("Add MCP server to Claude Code")
                enabled: zaloTools.cliPath !== "" && !zaloTools.mcpRegistered && !zaloTools.busy
                onClicked: zaloTools.registerMcp()
            }
            Button {
                id: copyButton
                property bool copied: false
                text: copied ? qsTr("Copied") : qsTr("Copy example commands")
                flat: true
                onClicked: {
                    zaloTools.copyExamples()
                    copied = true
                    copiedTimer.restart()
                }
                Timer { id: copiedTimer; interval: 2000; onTriggered: copyButton.copied = false }
            }
        }

        Label {
            Layout.fillWidth: true
            visible: zaloTools.error !== ""
            wrapMode: Text.WordWrap
            color: Colors.badge
            font.pixelSize: 12
            text: zaloTools.error
        }
    }
}
