import QtQuick
import QtQuick.Window
import QtWayland.Compositor
import QtWayland.Compositor.XdgShell
import Spike

// Spike: Chatdock hosting real desktop apps in a nested Wayland compositor.
SpikeCompositor {
    id: comp
    socketName: spike.socketName
    retainedSelection: true
    useHardwareIntegrationExtension: false
    Component.onCompleted: spike.attach(comp, win)

    property string current: "telegram"

    WaylandOutput {
        id: output
        sizeFollowsWindow: true
        // integer wl_output scale (no fractional-scale in Qt compositor): clients
        // render at 2x on a 1.25x monitor and the scene graph scales them down
        scaleFactor: Math.ceil(win.devicePixelRatio)
        // ShellSurfaceItem maximizes clients to this (output pixels); make it the app area
        availableGeometry: Qt.rect(0, 0, area.width * scaleFactor, area.height * scaleFactor)
        window: Window {
            id: win
            objectName: "spikeWindow"
            width: 1280
            height: 820
            visible: true
            title: "nested-compositor-spike"
            color: "#1e1e24"

            Column {
                id: sidebar
                width: 72
                anchors { left: parent.left; top: parent.top; bottom: parent.bottom }
                spacing: 8
                topPadding: 8
                Repeater {
                    model: ["telegram", "slack"]
                    Rectangle {
                        required property string modelData
                        width: 56; height: 56; radius: 12
                        x: 8
                        color: comp.current === modelData ? "#5865f2" : "#3a3a44"
                        Text { anchors.centerIn: parent; color: "white"; text: modelData === "telegram" ? "TG" : "SL"; font.pixelSize: 18 }
                        MouseArea { anchors.fill: parent; onClicked: comp.show(parent.modelData) }
                    }
                }
            }

            Item {
                id: area
                objectName: "area"
                anchors { left: sidebar.right; right: parent.right; top: parent.top; bottom: parent.bottom }
                clip: true
                onWidthChanged: comp.configureAll()
                onHeightChanged: comp.configureAll()

                // Qt sizes a surface item as buffer pixels / window DPR. With an
                // integer output scale (2) on a fractional monitor (1.25) that is
                // 1.6x too big, so lay surfaces out in a layer scaled back down.
                Item {
                    id: layer
                    readonly property real k: win.devicePixelRatio / output.scaleFactor
                    width: area.width / k
                    height: area.height / k
                    scale: k
                    transformOrigin: Item.TopLeft
                }

            }
        }
    }

    property var items: []

    Component {
        id: itemComponent
        SpikeSurfaceItem {
            property var toplevel
            property string app
            property bool child
            objectName: "item-" + app + (child ? "-child" : "")
            autoCreatePopupItems: false
            // main windows fill the area; child toplevels (dialogs) are centered on top
            x: child ? Math.max(0, (layer.width - width) / 2) : 0
            y: child ? Math.max(0, (layer.height - height) / 2) : 0
            z: child ? 10 : 0
            visible: app === comp.current
            onSurfaceDestroyed: { comp.items = comp.items.filter(i => i !== this); destroy() }
        }
    }

    Component {
        id: popupComponent
        SpikeSurfaceItem {
            property var popup
            property bool child: true
            property string app: parent && parent.app ? parent.app : ""
            property var toplevel: null
            objectName: "popup-" + app
            // unconstrainedPosition is in surface coordinates, relative to the
            // parent's window geometry; item units are surface units * f
            // (Qt does not apply the positioner's constraint adjustment)
            readonly property real f: parent && parent.surface && parent.surface.destinationSize.width > 0
                                      ? parent.width / parent.surface.destinationSize.width : 1
            x: popup ? f * (popup.unconstrainedPosition.x + (parent.shellSurface ? parent.shellSurface.windowGeometry.x : 0)
                            - (shellSurface && shellSurface.windowGeometry ? shellSurface.windowGeometry.x : 0)) : 0
            y: popup ? f * (popup.unconstrainedPosition.y + (parent.shellSurface ? parent.shellSurface.windowGeometry.y : 0)
                            - (shellSurface && shellSurface.windowGeometry ? shellSurface.windowGeometry.y : 0)) : 0
            z: 100
            onSurfaceDestroyed: { comp.items = comp.items.filter(i => i !== this); destroy() }
        }
    }

    function findItem(xdgSurface) {
        for (const it of items) if (it.shellSurface === xdgSurface) return it
        return null
    }

    function configureAll() {
        for (const it of items)
            if (!it.child && it.toplevel) it.toplevel.sendMaximized(Qt.size(area.width, area.height))
    }
    function show(app) {
        current = app
        for (const it of items)
            if (it.app === app) { it.takeFocus(); return }
    }

    XdgShell {
        onToplevelCreated: (toplevel, xdgSurface) => {
            const app = spike.appForClient(xdgSurface.surface.client.processId)
            console.log("toplevel from", app, "pid", xdgSurface.surface.client.processId, "parent", toplevel.parentToplevel)
            const child = toplevel.parentToplevel !== null
            const it = itemComponent.createObject(layer, { shellSurface: xdgSurface, toplevel: toplevel, app: app, child: child })
            items = items.concat([it])
            if (!child) toplevel.sendMaximized(Qt.size(area.width, area.height))
            if (app === current) it.takeFocus()
        }
        onPopupCreated: (popup, xdgSurface) => {
            const parentItem = comp.findItem(popup.parentXdgSurface)
            console.log("popup created at", popup.unconstrainedPosition, "parent item", parentItem ? parentItem.objectName : "none")
            if (!parentItem) return
            const it = popupComponent.createObject(parentItem, { shellSurface: xdgSurface, popup: popup })
            comp.items = comp.items.concat([it])
        }
    }
    XdgDecorationManagerV1 { preferredMode: XdgToplevel.ServerSideDecoration }
    TextInputManagerV3 {}
    TextInputManager {}
    QtTextInputMethodManager {}
    IdleInhibitManagerV1 {}
}
