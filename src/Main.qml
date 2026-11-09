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
    Shortcut { sequence: "Ctrl+\\"; context: Qt.ApplicationShortcut; onActivated: services.toggleSplit() }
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

            // One service, or two side by side in split view. Every view
            // stays loaded; the ones not on screen are only hidden.
            Item {
                id: content
                Layout.fillWidth: true
                Layout.fillHeight: true

                readonly property bool split: services.splitLeft >= 0 && fullScreenRow < 0
                readonly property int dividerWidth: 6
                readonly property int leftWidth: Math.round((width - dividerWidth) * services.splitRatio)
                // A video or call gone full screen takes the whole window.
                property int fullScreenRow: -1

                Repeater {
                    id: views
                    model: services

                    delegate: ServiceView {
                        id: view
                        readonly property bool onLeft: content.split && index === services.splitLeft
                        readonly property bool onRight: content.split && index === services.splitRight

                        visible: content.fullScreenRow >= 0 ? content.fullScreenRow === index
                               : content.split ? onLeft || onRight
                               : services.current === index
                        x: onRight ? content.leftWidth + content.dividerWidth : 0
                        width: onLeft ? content.leftWidth
                             : onRight ? content.width - content.leftWidth - content.dividerWidth
                             : content.width
                        height: content.height
                        windowActive: win.active
                        onFullScreenChanged: on => {
                            content.fullScreenRow = on ? index : -1
                            on ? win.showFullScreen() : win.showNormal()
                        }
                    }
                }

                // Drag to share the width between the two panes.
                Rectangle {
                    visible: content.split
                    x: content.leftWidth
                    width: content.dividerWidth
                    height: content.height
                    color: dividerMouse.containsMouse || dividerMouse.pressed ? Colors.border : Colors.sidebar

                    MouseArea {
                        id: dividerMouse
                        anchors.fill: parent
                        anchors.leftMargin: -3
                        anchors.rightMargin: -3
                        hoverEnabled: true
                        cursorShape: Qt.SplitHCursor
                        onPositionChanged: function(mouse) {
                            if (!pressed)
                                return
                            const x = mapToItem(content, mouse.x, 0).x
                            services.splitRatio = (x - content.dividerWidth / 2) / (content.width - content.dividerWidth)
                        }
                        onDoubleClicked: services.splitRatio = 0.5
                    }
                }

                // Which pane the keyboard and shortcuts act on.
                Rectangle {
                    visible: content.split
                    z: 1
                    x: services.current === services.splitRight ? content.leftWidth + content.dividerWidth : 0
                    width: services.current === services.splitRight ? content.width - x : content.leftWidth
                    height: 2
                    color: theme.accent
                }
            }
        }
    }

    SettingsDialog { id: settings; objectName: "settings" }
    HelpOverlay { id: help; objectName: "help" }
}
