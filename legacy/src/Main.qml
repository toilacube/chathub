import QtQuick
import QtQuick.Controls
import QtQuick.Controls.Material
import Chathub
import QtQuick.Layouts
import QtWayland.Compositor
import QtWayland.Compositor.XdgShell

// Chathub is a small Wayland compositor: Telegram, Slack and Zalo run as its
// clients (see NativeHost) and draw into its one window, next to the web chats.
HubCompositor {
    id: comp
    socketName: nativeHost.socketName
    retainedSelection: true
    // Clients share GPU buffers through linux-dmabuf (see main.cpp).
    useHardwareIntegrationExtension: false
    Component.onCompleted: nativeHost.attach(comp, win)

    // Every app window and popup in the scene, to find a popup's parent.
    property var surfaceItems: []

    function track(item) {
        surfaceItems = surfaceItems.concat([item])
        item.surfaceDestroyed.connect(() => surfaceItems = surfaceItems.filter(i => i !== item))
    }

    XdgShell {
        onToplevelCreated: (toplevel, xdgSurface) => {
            const id = nativeHost.serviceForClient(xdgSurface.surface.client.processId)
            const row = services.indexOf(id)
            const pane = row >= 0 ? views.itemAt(row) : null
            if (!pane || !pane.view || !pane.view.addToplevel) {
                console.warn("Chathub: a window from an unknown client", xdgSurface.surface.client.processId)
                return
            }
            comp.track(pane.view.addToplevel(xdgSurface, toplevel))
        }
        onPopupCreated: (popup, xdgSurface) => {
            const parentItem = comp.surfaceItems.find(i => i.shellSurface === popup.parentXdgSurface)
            if (parentItem)
                comp.track(popupComponent.createObject(parentItem, { shellSurface: xdgSurface, popup: popup }))
        }
    }
    XdgDecorationManagerV1 { preferredMode: XdgToplevel.ServerSideDecoration }
    // Typing with an input method: text-input v3 for Slack (Chromium), Qt's
    // own protocol and v2 for the others.
    TextInputManagerV3 {}
    TextInputManager {}
    QtTextInputMethodManager {}
    IdleInhibitManagerV1 {}

    // Menus and tooltips. Qt reports where the app asked for the popup
    // (unconstrainedPosition, in surface units relative to the parent's window
    // geometry); item units are surface units * f.
    Component {
        id: popupComponent
        HubSurfaceItem {
            property var popup
            readonly property real f: parent && parent.surface && parent.surface.destinationSize.width > 0
                                      ? parent.width / parent.surface.destinationSize.width : 1
            autoCreatePopupItems: false
            x: popup ? f * (popup.unconstrainedPosition.x + (parent.shellSurface ? parent.shellSurface.windowGeometry.x : 0)
                            - (shellSurface && shellSurface.windowGeometry ? shellSurface.windowGeometry.x : 0)) : 0
            y: popup ? f * (popup.unconstrainedPosition.y + (parent.shellSurface ? parent.shellSurface.windowGeometry.y : 0)
                            - (shellSurface && shellSurface.windowGeometry ? shellSurface.windowGeometry.y : 0)) : 0
            z: 100
            // A menu you typed in (a search box, an emoji picker) gives the
            // keyboard back to its window when it closes.
            onSurfaceDestroyed: {
                if (activeFocus && Window.active && parent && parent.surface && parent.takeFocus) {
                    parent.takeFocus()
                    parent.forceActiveFocus()
                }
                destroy()
            }
        }
    }

    WaylandOutput {
        id: output
        sizeFollowsWindow: true
        // An integer scale (Qt's compositor has no fractional scaling): on a
        // 1.25x monitor the apps draw at 2x and the scene scales them down.
        scaleFactor: win.appScale

    window: ApplicationWindow {
    id: win
    objectName: "chathubWindow"

    width: 1280
    height: 820
    minimumWidth: 720
    minimumHeight: 480
    visible: !startHidden
    title: services.totalUnread > 0 ? "(%1) Chathub".arg(services.totalUnread) : "Chathub"
    color: Colors.window

    Material.theme: Colors.light ? Material.Light : Material.Dark
    Material.accent: theme.accent
    Material.roundedScale: theme.radius

    property bool quitting: false

    // The window's scale, kept by hand: moved to a monitor with another
    // scale, the window's devicePixelRatio did not always say it had changed,
    // which left the apps' output scale behind and drew them at half size.
    property real hostScale: devicePixelRatio
    function checkScale() {
        if (hostScale === devicePixelRatio)
            return
        console.warn("Chathub: window scale %1 -> %2 on %3".arg(hostScale).arg(devicePixelRatio).arg(screen ? screen.name : "?"))
        hostScale = devicePixelRatio
    }
    // The scale the apps draw at: the largest of all monitors', not the
    // window's, so moving Chathub between monitors does not change it.
    // Telegram does not follow a change of its output's scale: after a move
    // from a 2x to a 1x monitor it drew for 1x but still said 2x, at half
    // size. On a monitor with a smaller scale the scene scales the apps down.
    // It only ever goes up: unplugging that monitor, or lowering its scale,
    // would be the same step down for Telegram.
    readonly property int screensScale: {
        let s = Math.ceil(hostScale)
        for (const screen of Qt.application.screens)
            s = Math.max(s, Math.ceil(screen.devicePixelRatio))
        return s
    }
    property int appScale: 1
    function raiseAppScale() { appScale = Math.max(appScale, screensScale) }
    onScreensScaleChanged: raiseAppScale()
    Component.onCompleted: raiseAppScale()
    onScreenChanged: checkScale()
    onDevicePixelRatioChanged: checkScale()
    Timer {
        interval: 1000
        running: true
        repeat: true
        onTriggered: win.checkScale()
    }

    function bringForward() {
        win.show()
        win.raise()
        win.requestActivate()
    }

    function currentView() {
        return views.itemAt(services.current)
    }

    // Reload and zoom are the web views'; in a desktop app those keys are the
    // app's own (Ctrl+= zooms Slack, Ctrl+R is Telegram's...).
    readonly property bool currentNative: {
        const view = views.count > services.current ? views.itemAt(services.current) : null
        return view ? view.model.native === true : false
    }
    // One of the desktop apps' windows or menus has the keyboard.
    readonly property bool appHasKeyboard: activeFocusItem instanceof HubSurfaceItem

    // Closing hides the window; the chats keep running in the background so
    // their notifications still arrive. Launching Chathub again shows it.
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
    // While Telegram, Slack or Zalo has the keyboard (appHasKeyboard, also in
    // split view and in their menus) the keys go to the app, which has its
    // own Ctrl+, and so on; Chathub keeps only hiding and quitting (the
    // apps' Ctrl+W/Q would close their window inside Chathub, leaving an
    // empty pane), moving between services (Ctrl+1 … 9, Ctrl+Tab) and F1,
    // which no app uses.
    Shortcut { sequence: "Ctrl+Q"; context: Qt.ApplicationShortcut; onActivated: { win.quitting = true; Qt.quit() } }
    Shortcut { sequence: "Ctrl+W"; context: Qt.ApplicationShortcut; onActivated: win.close() }
    Shortcut { sequence: "F1"; context: Qt.ApplicationShortcut; onActivated: help.visible ? help.close() : help.open() }
    Shortcut { enabled: !win.appHasKeyboard; sequence: "Ctrl+,"; context: Qt.ApplicationShortcut; onActivated: settings.open() }
    Shortcut { enabled: !win.appHasKeyboard; sequence: "Ctrl+Shift+D"; context: Qt.ApplicationShortcut; onActivated: services.doNotDisturb = !services.doNotDisturb }
    Shortcut { enabled: !win.appHasKeyboard; sequence: "Ctrl+Shift+L"; context: Qt.ApplicationShortcut; onActivated: services.lightMode = !services.lightMode }
    Shortcut { enabled: !win.appHasKeyboard; sequence: "Ctrl+\\"; context: Qt.ApplicationShortcut; onActivated: services.toggleSplit() }
    Shortcut { sequence: "Ctrl+Tab"; context: Qt.ApplicationShortcut; onActivated: services.step(1) }
    Shortcut { sequences: ["Ctrl+Shift+Tab", "Ctrl+Backtab"]; context: Qt.ApplicationShortcut; onActivated: services.step(-1) }
    Shortcut { enabled: !win.appHasKeyboard; sequence: "Ctrl+PgDown"; context: Qt.ApplicationShortcut; onActivated: services.step(1) }
    Shortcut { enabled: !win.appHasKeyboard; sequence: "Ctrl+PgUp"; context: Qt.ApplicationShortcut; onActivated: services.step(-1) }
    Shortcut { enabled: !win.currentNative && !win.appHasKeyboard; sequences: ["Ctrl+R", "F5"]; context: Qt.ApplicationShortcut; onActivated: win.currentView().reload() }
    Shortcut { enabled: !win.currentNative && !win.appHasKeyboard; sequences: ["Ctrl+=", "Ctrl++"]; context: Qt.ApplicationShortcut; onActivated: win.currentView().zoomBy(0.1) }
    Shortcut { enabled: !win.currentNative && !win.appHasKeyboard; sequence: "Ctrl+-"; context: Qt.ApplicationShortcut; onActivated: win.currentView().zoomBy(-0.1) }
    Shortcut { enabled: !win.currentNative && !win.appHasKeyboard; sequence: "Ctrl+0"; context: Qt.ApplicationShortcut; onActivated: win.currentView().zoomBy(0) }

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

                    delegate: ServicePane {
                        id: view
                        outputScale: output.scaleFactor
                        windowScale: win.hostScale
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
    }
}
