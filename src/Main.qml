import QtQuick
import QtQuick.Controls
import QtQuick.Controls.Material
import Chatdock
import QtQuick.Layouts

ApplicationWindow {
    id: win

    width: 1280
    height: 820
    minimumWidth: 720
    minimumHeight: 480
    visible: !startHidden
    title: services.totalUnread > 0 ? "(%1) Chatdock".arg(services.totalUnread) : "Chatdock"
    color: Colors.window

    Material.theme: Colors.light ? Material.Light : Material.Dark
    Material.accent: theme.accent
    Material.roundedScale: theme.radius

    property bool quitting: false

    function bringForward() {
        win.show()
        win.raise()
        win.requestActivate()
    }

    function currentView() {
        return views.itemAt(services.current)
    }

    // Closing hides the window; the chats keep running in the background so
    // their notifications still arrive. Launching Chatdock again shows it.
    onClosing: function(close) {
        if (!win.quitting) {
            close.accepted = false
            win.hide()
        }
    }

    Connections {
        target: instance
        function onShowRequested() { win.bringForward() }
    }

    Connections {
        target: notifier
        function onActivated(serviceId) {
            services.current = services.indexOf(serviceId)
            win.bringForward()
        }
    }

    // Every shortcut has Ctrl, so nothing typed into a chat triggers one.
    Shortcut { sequence: "Ctrl+Q"; context: Qt.ApplicationShortcut; onActivated: { win.quitting = true; Qt.quit() } }
    Shortcut { sequence: "Ctrl+W"; context: Qt.ApplicationShortcut; onActivated: win.close() }
    Shortcut { sequence: "F1"; context: Qt.ApplicationShortcut; onActivated: help.visible ? help.close() : help.open() }
    Shortcut { sequence: "Ctrl+,"; context: Qt.ApplicationShortcut; onActivated: settings.open() }
    Shortcut { sequence: "Ctrl+Shift+D"; context: Qt.ApplicationShortcut; onActivated: services.doNotDisturb = !services.doNotDisturb }
    Shortcut { sequence: "Ctrl+Shift+L"; context: Qt.ApplicationShortcut; onActivated: services.lightMode = !services.lightMode }
    Shortcut { sequences: ["Ctrl+Tab", "Ctrl+PgDown"]; context: Qt.ApplicationShortcut; onActivated: services.step(1) }
    Shortcut { sequences: ["Ctrl+Shift+Tab", "Ctrl+Backtab", "Ctrl+PgUp"]; context: Qt.ApplicationShortcut; onActivated: services.step(-1) }
    Shortcut { sequences: ["Ctrl+R", "F5"]; context: Qt.ApplicationShortcut; onActivated: win.currentView().reload() }
    Shortcut { sequences: ["Ctrl+=", "Ctrl++"]; context: Qt.ApplicationShortcut; onActivated: win.currentView().zoomBy(0.1) }
    Shortcut { sequence: "Ctrl+-"; context: Qt.ApplicationShortcut; onActivated: win.currentView().zoomBy(-0.1) }
    Shortcut { sequence: "Ctrl+0"; context: Qt.ApplicationShortcut; onActivated: win.currentView().zoomBy(0) }

    Repeater {
        model: 9
        delegate: Item {
            required property int index
            Shortcut {
                sequence: "Ctrl+" + (index + 1)
                context: Qt.ApplicationShortcut
                onActivated: {
                    const row = services.enabledAt(index)
                    if (row >= 0)
                        services.current = row
                }
            }
        }
    }

    // Right-to-left languages mirror the window; the Translator sets the
    // application's layout direction.
    Item {
        anchors.fill: parent
        LayoutMirroring.enabled: Qt.application.layoutDirection === Qt.RightToLeft
        LayoutMirroring.childrenInherit: true

        RowLayout {
            anchors.fill: parent
            spacing: 0

            Sidebar {
                Layout.fillHeight: true
                visible: win.visibility !== Window.FullScreen
                onSettingsRequested: settings.open()
                onReloadRequested: row => views.itemAt(row).reload()
            }

            StackLayout {
                Layout.fillWidth: true
                Layout.fillHeight: true
                currentIndex: services.current

                Repeater {
                    id: views
                    model: services

                    delegate: ServiceView {
                        windowActive: win.active
                        onFullScreenChanged: on => on ? win.showFullScreen() : win.showNormal()
                    }
                }
            }
        }
    }

    SettingsDialog { id: settings; objectName: "settings" }
    HelpOverlay { id: help; objectName: "help" }
}
