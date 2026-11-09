import QtQuick
import QtQuick.Controls
import QtQuick.Controls.Material
import QtWebEngine
import Chatdock

// One chat service: its own browser profile (cookies, logins, permissions
// kept apart from the others) and its web view. Disabling the service unloads
// both, so it costs nothing; sleeping discards the page but keeps the view.
Item {
    id: root

    required property int index
    required property var model
    property bool windowActive: false

    signal fullScreenChanged(bool on)

    readonly property bool isCurrent: services.current === index
    onIsCurrentChanged: if (isCurrent && loader.item) loader.item.view.forceActiveFocus()
    property var popupComponent: Qt.createComponent("PopupWindow.qml")

    function reload() {
        if (loader.item)
            loader.item.view.reload()
    }

    function zoomBy(step) {
        services.setZoom(index, step === 0 ? 1.0 : root.model.zoom + step)
    }

    Loader {
        id: loader
        anchors.fill: parent
        active: root.model.enabled
        sourceComponent: pageComponent
    }

    Component {
        id: pageComponent

        Item {
            id: page
            property alias view: web
            property var profile: null
            property int crashes: 0
            property var pendingDialogs: ({})
            property int dialogCounter: 0

            // The prototype makes the profile with its storage name already
            // set, so it opens the service's saved login instead of a fresh one.
            WebEngineProfilePrototype {
                id: prototype
                storageName: root.model.serviceId
                persistentCookiesPolicy: WebEngineProfile.ForcePersistentCookies
                httpCacheType: WebEngineProfile.DiskHttpCache
                persistentPermissionsPolicy: WebEngineProfile.PersistentPermissionsPolicy.StoreOnDisk
            }

            Component.onCompleted: {
                const profile = prototype.instance()
                profile.httpUserAgent = services.userAgent
                // navigator.userAgentData and the Sec-CH-UA headers must tell
                // the same story as the user agent.
                const version = services.chromeVersion
                profile.clientHints.fullVersion = version
                profile.clientHints.fullVersionList = {
                    "Chromium": version,
                    "Google Chrome": version,
                    "Not_A Brand": "24.0.0.0"
                }
                profile.downloadPath = downloadDirectory
                page.profile = profile
                web.profile = profile
                // Hears the unread count the page gives its app icon.
                const badge = WebEngine.script()
                badge.name = "chatdock-badge"
                badge.sourceUrl = "qrc:/inject/badge.js"
                badge.injectionPoint = WebEngineScript.DocumentCreation
                badge.worldId = WebEngineScript.MainWorld
                badge.runsOnSubFrames = false
                web.userScripts.insert(badge)
                web.url = root.model.url
            }

            Connections {
                target: page.profile

                function onPresentNotification(notification) {
                    if (services.shouldNotify(root.index, root.windowActive))
                        notifier.present(root.model.serviceId, root.model.name, notification)
                }

                function onDownloadRequested(download) {
                    download.downloadDirectory = downloadDirectory
                    download.accept()
                }

                function onDownloadFinished(download) {
                    if (download.state === WebEngineDownloadRequest.DownloadCompleted)
                        notifier.notice(root.model.serviceId, qsTr("Download finished"), download.downloadFileName)
                    else if (download.state === WebEngineDownloadRequest.DownloadInterrupted)
                        notifier.notice(root.model.serviceId, qsTr("Download failed"),
                                        download.downloadFileName + " — " + download.interruptReasonString)
                }
            }

            Connections {
                target: filePicker

                function onPicked(token, paths) {
                    const request = page.pendingDialogs[token]
                    if (!request)
                        return
                    delete page.pendingDialogs[token]
                    if (paths.length > 0)
                        request.dialogAccept(paths)
                    else
                        request.dialogReject()
                }
            }

            WebEngineView {
                id: web
                anchors.fill: parent
                backgroundColor: Colors.window
                audioMuted: !root.model.sound
                zoomFactor: root.model.zoom
                lifecycleState: root.model.sleeping ? WebEngineView.LifecycleState.Discarded
                                                    : WebEngineView.LifecycleState.Active

                // A page reads light or dark again only when its settings
                // change, so nudge one there and back after a switch.
                Connections {
                    target: services
                    function onLightModeChanged() {
                        const on = web.settings.scrollAnimatorEnabled
                        web.settings.scrollAnimatorEnabled = !on
                        web.settings.scrollAnimatorEnabled = on
                    }
                }

                settings.javascriptCanAccessClipboard: true
                settings.javascriptCanPaste: true
                settings.fullScreenSupportEnabled: true
                settings.screenCaptureEnabled: true
                settings.playbackRequiresUserGesture: false
                settings.pdfViewerEnabled: true

                onTitleChanged: services.reportTitle(root.index, title)
                // In split view, clicking into a pane makes its service the
                // current one, which shortcuts act on.
                onActiveFocusChanged: if (activeFocus && !root.isCurrent) services.current = root.index
                onJavaScriptConsoleMessage: function(level, message) {
                    if (message.startsWith("chatdock:badge:"))
                        services.reportBadge(root.index, message.slice(15))
                }
                onIconChanged: services.setIcon(root.index, icon)

                // Sites reset the zoom on a fresh page; put the saved one back.
                onLoadingChanged: function(request) {
                    if (request.status === WebEngineLoadingInfo.LoadSucceededStatus) {
                        web.zoomFactor = root.model.zoom
                        page.crashes = 0
                    }
                }

                // A link to somewhere outside the service opens in the
                // browser; the service's own pages and sign-in steps stay here.
                onNavigationRequested: function(request) {
                    if (request.isMainFrame && googleSignIn.needsSwitch(page.profile, request.url)) {
                        // Switching the browser Google sees reloads the page,
                        // which would cancel this navigation, and Chromium
                        // refuses the switch from inside it: stop it, then
                        // switch and start it again.
                        request.reject()
                        const url = request.url
                        Qt.callLater(() => {
                            googleSignIn.switchFor(page.profile, url)
                            web.url = url
                        })
                        return
                    }
                    if (request.isMainFrame
                            && request.navigationType === WebEngineNavigationRequest.LinkClickedNavigation
                            && !services.keepsInside(root.index, request.url)) {
                        request.reject()
                        Qt.openUrlExternally(request.url)
                    }
                }

                onNewWindowRequested: function(request) {
                    const url = request.requestedUrl
                    const blank = url.toString() === "" || url.toString() === "about:blank"
                    if (!blank && !services.keepsInside(root.index, url)) {
                        Qt.openUrlExternally(url)
                        return
                    }
                    // Sign-in pop-ups and the service's own windows (call
                    // windows, "open in new window") share the profile.
                    const popup = root.popupComponent.createObject(null, {
                        row: root.index,
                        profile: page.profile,
                        title: root.model.name
                    })
                    request.openIn(popup.view)
                    popup.show()
                }

                onPermissionRequested: function(permission) {
                    // Chat services need notifications, the microphone,
                    // camera and screen for calls, and the clipboard. They
                    // never need to know where you are.
                    if (permission.permissionType === WebEnginePermission.PermissionType.Geolocation)
                        permission.deny()
                    else
                        permission.grant()
                }

                onDesktopMediaRequested: function(request) {
                    // On Wayland the portal asks which screen or window to
                    // share, so passing the first source on is enough.
                    if (request.screensModel.rowCount() > 0)
                        request.selectScreen(request.screensModel.index(0, 0))
                    else if (request.windowsModel.rowCount() > 0)
                        request.selectWindow(request.windowsModel.index(0, 0))
                }

                onFileDialogRequested: function(request) {
                    request.accepted = true
                    const token = root.index * 100000 + (++page.dialogCounter)
                    page.pendingDialogs[token] = request
                    const titles = [qsTr("Choose a file"), qsTr("Choose files"), qsTr("Choose a folder"), qsTr("Save as")]
                    filePicker.pick(token, request.mode, titles[request.mode] || titles[0], request.defaultFileName)
                }

                onFullScreenRequested: function(request) {
                    request.accept()
                    root.fullScreenChanged(request.toggleOn)
                }

                // One service crashing never takes the others with it; bring
                // it back, but stop retrying if it keeps falling over.
                onRenderProcessTerminated: function(status, exitCode) {
                    if (status === WebEngineView.NormalTerminationStatus || root.model.sleeping)
                        return
                    page.crashes += 1
                    if (page.crashes <= 3)
                        crashTimer.start()
                }
            }

            Timer {
                id: crashTimer
                interval: 1500
                onTriggered: web.reload()
            }

            // Says what happened when a service keeps crashing, with a way
            // to try again, instead of leaving a blank page.
            Rectangle {
                anchors.fill: parent
                visible: page.crashes > 3
                color: Colors.window

                Column {
                    anchors.centerIn: parent
                    spacing: 16

                    Label {
                        anchors.horizontalCenter: parent.horizontalCenter
                        text: qsTr("%1 stopped working several times in a row.").arg(root.model.name)
                        font.pixelSize: 16
                    }
                    Button {
                        anchors.horizontalCenter: parent.horizontalCenter
                        text: qsTr("Try again")
                        highlighted: true
                        onClicked: {
                            page.crashes = 0
                            web.reload()
                        }
                    }
                }
            }
        }
    }
}
