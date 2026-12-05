import QtQuick
import QtQuick.Controls
import QtQuick.Controls.Material
import QtQuick.Layouts
import QtWayland.Compositor
import QtWayland.Compositor.XdgShell
import Chathub

// A service whose real desktop app runs inside Chathub. The app is a client
// of Chathub's compositor; Main.qml hands this view the windows it opens.
Item {
    id: root

    required property int index
    required property var model
    property bool windowActive: false
    // The wl_output scale the apps draw at (an integer).
    property real outputScale: 1
    property real windowScale: 1

    readonly property string serviceId: model.serviceId
    readonly property bool isCurrent: services.current === index
    property string appState: nativeHost.state(serviceId)
    property string appMessage: nativeHost.message(serviceId)
    // HubSurfaceItems of the app's top-level windows; the first is its main
    // window, the others dialogs.
    property var windows: []

    function reload() {
        nativeHost.restart(serviceId)
    }

    // The apps have their own zoom (Ctrl+= in the app).
    function zoomBy(step) {}

    Connections {
        target: nativeHost
        function onStateChanged(id) {
            if (id !== root.serviceId)
                return
            root.appState = nativeHost.state(id)
            root.appMessage = nativeHost.message(id)
        }
    }

    // Keyboard focus goes to the app only while Chathub's window is active:
    // the app's input method (fcitx5) follows that focus, even when another
    // window is in front.
    onIsCurrentChanged: updateFocus()
    onWindowActiveChanged: updateFocus()
    onVisibleChanged: updateFocus()
    function updateFocus() {
        if (!windowActive) {
            nativeHost.clearKeyboardFocus()
            return
        }
        if (!isCurrent || !visible)
            return
        if (windows.length === 0) {
            // Once the other panes' visibility has settled too.
            Qt.callLater(root.dropHiddenFocus)
            return
        }
        const item = windows[windows.length - 1]
        item.takeFocus()
        item.forceActiveFocus()
    }
    // Nothing of this app on screen (its status page): the app shown before
    // must not keep the keyboard while hidden. An app still on screen (the
    // other pane of split view) keeps it.
    function dropHiddenFocus() {
        if (!windowActive || !isCurrent || !visible || windows.length > 0)
            return
        const f = Window.activeFocusItem
        if (f instanceof HubSurfaceItem && !f.visible) {
            root.forceActiveFocus()
            nativeHost.clearKeyboardFocus()
        }
    }
    // The keyboard back to the top window after one you typed in closed;
    // also in split view, where the pane you type in need not be current.
    function refocusTop() {
        if (!windowActive || !visible)
            return
        if (windows.length === 0)
            return updateFocus()
        const item = windows[windows.length - 1]
        item.takeFocus()
        item.forceActiveFocus()
    }

    Item {
        id: area
        anchors.fill: parent
        clip: true

        // Qt sizes a window as its buffer / the window's scale. When those
        // differ (a fractional monitor), draw the apps in a layer scaled to fit.
        Item {
            id: appLayer
            readonly property real k: root.windowScale / root.outputScale
            onKChanged: {
                for (const w of root.windows)
                    w.rescale()
            }
            width: area.width / k
            height: area.height / k
            // A new scale changes this size, not the pane's. Once both sides
            // and k have settled: one configure, not one per binding.
            onWidthChanged: Qt.callLater(root.configure)
            onHeightChanged: Qt.callLater(root.configure)
            scale: k
            transformOrigin: Item.TopLeft
            // The size a main window is given, in the app's own units: the
            // pane's (the layer's size is in buffer pixels / window scale).
            function appSize() {
                return Qt.size(Math.round(area.width), Math.round(area.height))
            }
        }
    }

    // Qt moves a window's moveItem when the app maximizes or unmaximizes
    // itself; Chathub places the windows, so Qt moves this instead.
    Item { id: ignoredMoves; visible: false }

    Component {
        id: windowComponent
        HubSurfaceItem {
            id: surfaceItem
            property var toplevel
            property bool dialog: false
            objectName: "native-" + root.serviceId + (dialog ? "-dialog" : "")
            autoCreatePopupItems: false
            moveItem: ignoredMoves
            // The main window fills the view. Dialogs, and windows that keep
            // their own size (Zalo's QR login), are centered. Placed by hand:
            // Qt sets the position once when the window maps, which would
            // break a binding.
            function place() {
                const px = Math.max(0, Math.round((appLayer.width - width) / 2))
                const py = Math.max(0, Math.round((appLayer.height - height) / 2))
                if (x !== px) x = px
                if (y !== py) y = py
            }
            onXChanged: place()
            onYChanged: place()
            onWidthChanged: place()
            onHeightChanged: place()
            Component.onCompleted: place()
            Connections {
                target: appLayer
                function onWidthChanged() { surfaceItem.place() }
                function onHeightChanged() { surfaceItem.place() }
            }
            z: dialog ? 10 : 0
            onSurfaceDestroyed: {
                // A dialog or second window you were typing in closed: the
                // keyboard goes back to the window below it (not when it
                // closed on its own while you type elsewhere).
                const hadKeyboard = activeFocus
                root.windows = root.windows.filter(w => w !== this)
                destroy()
                if (hadKeyboard)
                    Qt.callLater(root.refocusTop)
            }
        }
    }

    function addToplevel(xdgSurface, toplevel) {
        const dialog = toplevel.parentToplevel !== null && windows.length > 0
        const item = windowComponent.createObject(appLayer, { shellSurface: xdgSurface, toplevel: toplevel, dialog: dialog })
        windows = windows.concat([item])
        if (!dialog) {
            toplevel.sendMaximized(appLayer.appSize())
            // An app asking to be (un)maximized gets the whole output from
            // Qt; give it the pane again.
            const again = () => Qt.callLater(root.configure)
            toplevel.setMaximized.connect(again)
            toplevel.unsetMaximized.connect(again)
            toplevel.setFullscreen.connect(again)
            toplevel.unsetFullscreen.connect(again)
            const report = () => services.reportTitle(root.index, toplevel.title)
            toplevel.titleChanged.connect(report)
            report()
        }
        updateFocus()
        return item
    }

    function configure() {
        for (const w of windows)
            if (!w.dialog && w.toplevel)
                w.toplevel.sendMaximized(appLayer.appSize())
    }

    // While the app has no window: starting, not installed, open elsewhere...
    ColumnLayout {
        anchors.centerIn: parent
        width: Math.min(parent.width - 48, 460)
        spacing: 16
        visible: root.windows.length === 0

        BusyIndicator {
            Layout.alignment: Qt.AlignHCenter
            running: root.appState === "starting" || root.appState === "running"
            visible: running
        }
        Label {
            Layout.fillWidth: true
            horizontalAlignment: Text.AlignHCenter
            wrapMode: Text.WordWrap
            font.pixelSize: 16
            text: root.appState === "starting" ? (root.appMessage || qsTr("Starting %1…").arg(root.model.name))
                : root.appState === "running" ? qsTr("%1 is running without a window.").arg(root.model.name)
                : root.appState === "stopped" ? qsTr("%1 is not running.").arg(root.model.name)
                : root.appMessage
        }
        Label {
            Layout.fillWidth: true
            horizontalAlignment: Text.AlignHCenter
            wrapMode: Text.WordWrap
            opacity: 0.6
            visible: root.appState === "running" || root.appState === "elsewhere"
            text: root.appState === "running" ? qsTr("It may be in the tray. Open its window to see it here.")
                : qsTr("It runs once at a time: opening it here closes it there. It also moves here by itself when you quit it there.")
        }
        Button {
            Layout.alignment: Qt.AlignHCenter
            visible: root.appState !== "missing" && root.appState !== "starting"
            highlighted: true
            text: root.appState === "running" ? qsTr("Open window")
                : root.appState === "elsewhere" ? qsTr("Open in Chathub")
                : qsTr("Start %1").arg(root.model.name)
            onClicked: {
                if (root.appState === "running")
                    nativeHost.reopen(root.serviceId)
                else if (root.appState === "elsewhere")
                    nativeHost.takeOver(root.serviceId)
                else
                    nativeHost.restart(root.serviceId)
            }
        }
    }
}
