#include "filepicker.h"

#include <QDBusArgument>
#include <QDBusConnection>
#include <QDBusMessage>
#include <QDBusPendingCallWatcher>
#include <QDBusPendingReply>
#include <QUrl>

namespace {
const char *kService = "org.freedesktop.portal.Desktop";
const char *kPath = "/org/freedesktop/portal/desktop";
const char *kInterface = "org.freedesktop.portal.FileChooser";
}

FilePicker::FilePicker(QObject *parent) : QObject(parent) {}

void FilePicker::pick(int token, int mode, const QString &title, const QString &suggestedName) {
    auto bus = QDBusConnection::sessionBus();
    const QString handleToken = QString("chatdock%1").arg(++m_counter);

    // Subscribe to the request's Response before asking, as the portal spec
    // says, so a fast answer can't arrive before we listen. The request path
    // is predictable from our unique bus name and the handle token.
    const QString sender = bus.baseService().mid(1).replace('.', '_');
    const QString requestPath = QString("/org/freedesktop/portal/desktop/request/%1/%2").arg(sender, handleToken);
    bus.connect(kService, requestPath, "org.freedesktop.portal.Request", "Response", this,
                SLOT(onResponse(QDBusMessage)));
    m_pending.insert(requestPath, token);

    QVariantMap options{{"handle_token", handleToken}, {"modal", true}};
    QString method = "OpenFile";
    if (mode == OpenMultiple)
        options.insert("multiple", true);
    else if (mode == Folder)
        options.insert("directory", true);
    else if (mode == Save) {
        method = "SaveFile";
        if (!suggestedName.isEmpty())
            options.insert("current_name", suggestedName);
    }

    QDBusMessage message = QDBusMessage::createMethodCall(kService, kPath, kInterface, method);
    message << QString() << title << options;
    auto *watcher = new QDBusPendingCallWatcher(bus.asyncCall(message), this);
    connect(watcher, &QDBusPendingCallWatcher::finished, this, [this, watcher, requestPath, token] {
        watcher->deleteLater();
        QDBusPendingReply<QDBusObjectPath> reply = *watcher;
        if (reply.isError()) {
            qWarning("chatdock: file chooser portal failed: %s", qPrintable(reply.error().message()));
            m_pending.remove(requestPath);
            emit picked(token, {});
        }
    });
}

void FilePicker::onResponse(const QDBusMessage &message) {
    const int token = m_pending.take(message.path());
    QDBusConnection::sessionBus().disconnect(kService, message.path(), "org.freedesktop.portal.Request", "Response",
                                             this, SLOT(onResponse(QDBusMessage)));
    const auto args = message.arguments();
    QStringList paths;
    if (args.size() >= 2 && args.at(0).toUInt() == 0) {
        QVariantMap results;
        args.at(1).value<QDBusArgument>() >> results;
        const QVariant uris = results.value("uris");
        QStringList list = uris.toStringList();
        if (list.isEmpty() && uris.canConvert<QDBusArgument>())
            uris.value<QDBusArgument>() >> list;
        for (const QString &uri : std::as_const(list)) {
            const QUrl url(uri);
            if (url.isLocalFile())
                paths << url.toLocalFile();
        }
    }
    emit picked(token, paths);
}
