// chathub — Zalo, Slack and Telegram (their real desktop apps) with Messenger,
// WhatsApp and X (on the web) in one window.

#include <QDir>
#include <memory>
#include <QGuiApplication>
#include <QIcon>
#include <QLoggingCategory>
#include <QQmlApplicationEngine>
#include <QQmlContext>
#include <QQuickWindow>
#include <QQuickStyle>
#include <QStandardPaths>
#include <QStyleHints>
#include <QUrl>
#include <QWebEngineProfile>
#include <QtWebEngineQuick/qtwebenginequickglobal.h>

#include "debugsocket.h"
#include "filepicker.h"
#include "googlesignin.h"
#include "nativehost.h"
#include "notifier.h"
#include "services.h"
#include "singleinstance.h"
#include "theme.h"
#include "translator.h"
#include "zalotools.h"

#include <cstdio>

namespace {

// chathub-$USER, or the test's CHATHUB_WAYLAND_SOCKET, so a sandbox does not
// hand over to the Chathub in use.
QString instanceName() {
    return NativeHost::socketNameFor(QProcessEnvironment::systemEnvironment());
}

// `chathub --start|--stop|--state <app>` asks the running Chathub to start,
// turn off or report one of its desktop apps (zalo-cli uses it).
int sendCommand(int argc, char *argv[]) {
    QCoreApplication core(argc, argv);
    const QStringList args = core.arguments();
    if (args.size() != 3) {
        fprintf(stderr, "usage: chathub --start|--stop|--state telegram|slack|zalo\n");
        return 2;
    }
    QByteArray reply;
    if (!SingleInstance::send(instanceName(), args[1].mid(2).toUtf8() + " " + args[2].toUtf8(), &reply)) {
        fprintf(stderr, "Chathub is not running\n");
        return 3;
    }
    if (reply.startsWith("ok")) {
        if (reply.size() > 3)
            printf("%s\n", reply.mid(3).constData());
        return 0;
    }
    fprintf(stderr, "chathub: %s\n", reply.isEmpty() ? "no answer (an older Chathub?)" : reply.mid(6).constData());
    return 1;
}

}  // namespace

int main(int argc, char *argv[]) {
    if (argc > 1 && (!qstrcmp(argv[1], "--start") || !qstrcmp(argv[1], "--stop") || !qstrcmp(argv[1], "--state")))
        return sendCommand(argc, argv);

    // Screen sharing in calls goes through PipeWire and the desktop portal on
    // Wayland; Chromium keeps that capturer behind a feature flag.
    if (qEnvironmentVariableIsEmpty("QTWEBENGINE_CHROMIUM_FLAGS"))
        qputenv("QTWEBENGINE_CHROMIUM_FLAGS", "--enable-features=WebRTCPipeWireCapturer");

    // Pages log heavily to the console; keep that out of the journal.
    QLoggingCategory::setFilterRules("js.*=false");

    // The desktop apps draw on the GPU and hand Chathub their buffers through
    // linux-dmabuf. A window scale that is not a whole number (1.25) would not
    // match the apps' integer output scale, so round it up; the apps' layer is
    // scaled back down in NativeView.
    if (qEnvironmentVariableIsEmpty("QT_WAYLAND_HARDWARE_INTEGRATION"))
        qputenv("QT_WAYLAND_HARDWARE_INTEGRATION", "linux-dmabuf-v1");
    if (qEnvironmentVariableIsEmpty("QSG_RENDER_LOOP"))
        qputenv("QSG_RENDER_LOOP", "basic");
    if (qEnvironmentVariableIsEmpty("QT_SCALE_FACTOR_ROUNDING_POLICY"))
        qputenv("QT_SCALE_FACTOR_ROUNDING_POLICY", "Ceil");

    QtWebEngineQuick::initialize();
    QGuiApplication app(argc, argv);
    app.setApplicationName("chathub");
    app.setApplicationVersion("0.1.0");
    app.setDesktopFileName("chathub");
    app.setWindowIcon(QIcon::fromTheme("chathub"));
    // Closing the window keeps the chats running so notifications still come;
    // Ctrl+Q quits for real.
    app.setQuitOnLastWindowClosed(false);

    SingleInstance instance(instanceName());
    if (instance.forwardToRunning())
        return 0;
    instance.listen();

    const bool startHidden = app.arguments().contains("--hidden");

    QQuickStyle::setStyle("Material");

    Translator translator;
    app.installTranslator(&translator);

    Theme theme;
    ServiceModel services({}, ServiceModel::reportedUserAgent(QWebEngineProfile::defaultProfile()->httpUserAgent(),
                                                           QDate::currentDate()));
    GoogleSignIn googleSignIn(services.userAgent(), QDate::currentDate());
    Notifier notifier;
    FilePicker filePicker;

    // Web pages read light or dark (prefers-color-scheme) from the app's
    // color scheme, so the chats follow the switch where they offer it.
    auto applyColorScheme = [&services] {
        QGuiApplication::styleHints()->setColorScheme(services.lightMode() ? Qt::ColorScheme::Light
                                                                           : Qt::ColorScheme::Dark);
    };
    applyColorScheme();
    QObject::connect(&services, &ServiceModel::lightModeChanged, &app, applyColorScheme);

    qmlRegisterSingletonType(QUrl("qrc:/Colors.qml"), "Chathub", 1, 0, "Colors");
    qmlRegisterType<HubCompositor>("Chathub", 1, 0, "HubCompositor");
    qmlRegisterType<HubSurfaceItem>("Chathub", 1, 0, "HubSurfaceItem");
    NativeHost nativeHost(&services);
    instance.setHandler([&nativeHost](const QByteArray &line) { return nativeHost.command(QString::fromUtf8(line)); });
    ZaloTools zaloTools;

    QQmlApplicationEngine engine;
    QObject::connect(&translator, &Translator::changed, &engine, &QQmlEngine::retranslate);
    auto *context = engine.rootContext();
    context->setContextProperty("translator", &translator);
    context->setContextProperty("theme", &theme);
    context->setContextProperty("services", &services);
    context->setContextProperty("notifier", &notifier);
    context->setContextProperty("filePicker", &filePicker);
    context->setContextProperty("googleSignIn", &googleSignIn);
    context->setContextProperty("instance", &instance);
    context->setContextProperty("nativeHost", &nativeHost);
    context->setContextProperty("zaloTools", &zaloTools);
    context->setContextProperty("startHidden", startHidden);
    context->setContextProperty("downloadDirectory",
                                QStandardPaths::writableLocation(QStandardPaths::DownloadLocation));
    engine.load(QUrl("qrc:/Main.qml"));
    if (engine.rootObjects().isEmpty())
        return 1;

    std::unique_ptr<DebugSocket> debugSocket;
    if (const QString path = qEnvironmentVariable("CHATHUB_DEBUG_SOCKET"); !path.isEmpty()) {
        QObject *root = engine.rootObjects().constFirst();
        debugSocket = std::make_unique<DebugSocket>(path, root, root->findChild<QQuickWindow *>("chathubWindow"));
    }

    return app.exec();
}
