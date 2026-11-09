import QtQuick
import QtQuick.Window
import QtWebEngine

// A window a service opens itself: a sign-in pop-up, a call, a document. It
// shares the service's profile so a login made here counts in the main view.
Window {
    id: popup

    property int row: -1
    property alias view: web
    property alias profile: web.profile

    width: 900
    height: 700
    color: "#0e0e10"

    onClosing: popup.destroy()

    WebEngineView {
        id: web
        anchors.fill: parent
        backgroundColor: "#0e0e10"
        settings.javascriptCanAccessClipboard: true
        settings.javascriptCanPaste: true
        settings.fullScreenSupportEnabled: true
        settings.screenCaptureEnabled: true

        onTitleChanged: if (title) popup.title = title
        onWindowCloseRequested: popup.close()

        // A pop-up that turns out to lead outside the service (a link opened
        // as about:blank first) goes to the browser instead, and closes if it
        // has shown nothing yet.
        onNavigationRequested: function(request) {
            if (request.isMainFrame && googleSignIn.needsSwitch(web.profile, request.url)) {
                request.reject()
                const url = request.url
                Qt.callLater(() => {
                    googleSignIn.switchFor(web.profile, url)
                    web.url = url
                })
                return
            }
            if (!request.isMainFrame || services.keepsInside(popup.row, request.url))
                return
            request.reject()
            Qt.openUrlExternally(request.url)
            const current = web.url.toString()
            if (current === "" || current === "about:blank")
                popup.close()
        }

        onNewWindowRequested: function(request) {
            if (services.keepsInside(popup.row, request.requestedUrl))
                web.url = request.requestedUrl
            else
                Qt.openUrlExternally(request.requestedUrl)
        }

        onPermissionRequested: function(permission) {
            if (permission.permissionType === WebEnginePermission.PermissionType.Geolocation)
                permission.deny()
            else
                permission.grant()
        }

        onDesktopMediaRequested: function(request) {
            if (request.screensModel.rowCount() > 0)
                request.selectScreen(request.screensModel.index(0, 0))
            else if (request.windowsModel.rowCount() > 0)
                request.selectWindow(request.windowsModel.index(0, 0))
        }

        onFullScreenRequested: function(request) {
            request.accept()
            if (request.toggleOn)
                popup.showFullScreen()
            else
                popup.showNormal()
        }
    }
}
