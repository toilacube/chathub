pragma Singleton
import QtQuick

// The app's own surfaces in light and dark. The accent and corners still come
// from the Omarchy theme.
QtObject {
    readonly property bool light: services.lightMode

    readonly property color window: light ? "#ffffff" : "#0e0e10"
    readonly property color sidebar: light ? "#ececf0" : "#141418"
    readonly property color surface: light ? "#ffffff" : "#1c1c22"
    readonly property color surfaceActive: light ? "#d9d9e0" : "#26262e"
    readonly property color border: light ? "#d6d6de" : "#2a2a32"
    readonly property color icon: light ? "#3b3b46" : "#c0caf5"
    readonly property color overlay: light ? "#59000000" : "#b0000000"
    readonly property color badge: "#f7768e"
}
