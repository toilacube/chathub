import QtQuick

// One service in the window: its web page (ServiceView) or, for the services
// with a desktop app, that app running inside Chathub (NativeView).
Item {
    id: pane

    required property int index
    required property var model
    property bool windowActive: false
    property real outputScale: 1
    property real windowScale: 1

    signal fullScreenChanged(bool on)

    // The ServiceView or NativeView inside.
    readonly property Item view: loader.item

    function reload() {
        if (loader.item)
            loader.item.reload()
    }

    function zoomBy(step) {
        if (loader.item)
            loader.item.zoomBy(step)
    }

    Loader {
        id: loader
        anchors.fill: parent
        sourceComponent: pane.model.native ? nativeComponent : webComponent
    }

    Component {
        id: webComponent
        ServiceView {
            index: pane.index
            model: pane.model
            windowActive: pane.windowActive
            onFullScreenChanged: on => pane.fullScreenChanged(on)
        }
    }

    Component {
        id: nativeComponent
        NativeView {
            index: pane.index
            model: pane.model
            windowActive: pane.windowActive
            outputScale: pane.outputScale
            windowScale: pane.windowScale
        }
    }
}
