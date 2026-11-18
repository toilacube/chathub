// chatdock — Zalo, Slack, Messenger, Discord, Telegram, WhatsApp and X in one light window.

#include <QDir>
#include <QGuiApplication>
#include <QIcon>
#include <QLoggingCategory>
#include <QQmlApplicationEngine>
#include <QQmlContext>
#include <QQuickStyle>
#include <QStandardPaths>
#include <QStyleHints>
#include <QUrl>
#include <QWebEngineProfile>
#include <QtWebEngineQuick/qtwebenginequickglobal.h>

#include "filepicker.h"
#include "googlesignin.h"
#include "notifier.h"
#include "services.h"
#include "singleinstance.h"
#include "theme.h"
#include "translator.h"

int main(int argc, char *argv[]) {
    // Screen sharing in calls goes through PipeWire and the desktop portal on
    // Wayland; Chromium keeps that capturer behind a feature flag.
    if (qEnvironmentVariableIsEmpty("QTWEBENGINE_CHROMIUM_FLAGS"))
        qputenv("QTWEBENGINE_CHROMIUM_FLAGS", "--enable-features=WebRTCPipeWireCapturer");

    // Pages log heavily to the console; keep that out of the journal.
    QLoggingCategory::setFilterRules("js.*=false");

    QtWebEngineQuick::initialize();
    QGuiApplication app(argc, argv);
    app.setApplicationName("chatdock");
    app.setApplicationVersion("0.1.0");
    app.setDesktopFileName("chatdock");
    app.setWindowIcon(QIcon::fromTheme("chatdock"));
    // Closing the window keeps the chats running so notifications still come;
    // Ctrl+Q quits for real.
    app.setQuitOnLastWindowClosed(false);

    SingleInstance instance(QString("chatdock-%1").arg(qEnvironmentVariable("USER", "user")));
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

    qmlRegisterSingletonType(QUrl("qrc:/Colors.qml"), "Chatdock", 1, 0, "Colors");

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
    context->setContextProperty("startHidden", startHidden);
    context->setContextProperty("downloadDirectory",
                                QStandardPaths::writableLocation(QStandardPaths::DownloadLocation));
    engine.load(QUrl("qrc:/Main.qml"));
    if (engine.rootObjects().isEmpty())
        return 1;

    return app.exec();
}
