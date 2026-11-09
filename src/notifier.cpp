#include "notifier.h"

#include <QCryptographicHash>
#include <QDBusConnection>
#include <QDBusMessage>
#include <QDBusPendingCallWatcher>
#include <QDBusPendingReply>
#include <QDir>
#include <QFileInfo>
#include <QImage>
#include <QQmlEngine>
#include <QStandardPaths>
#include <QWebEngineNotification>

namespace {
const char *kService = "org.freedesktop.Notifications";
const char *kPath = "/org/freedesktop/Notifications";
const char *kInterface = "org.freedesktop.Notifications";
}

Notifier::Notifier(QObject *parent) : QObject(parent) {
    auto bus = QDBusConnection::sessionBus();
    bus.connect(kService, kPath, kInterface, "ActionInvoked", this, SLOT(onActionInvoked(uint, QString)));
    bus.connect(kService, kPath, kInterface, "NotificationClosed", this, SLOT(onClosed(uint, uint)));
}

void Notifier::present(const QString &serviceId, const QString &serviceName, QObject *object) {
    auto *notification = qobject_cast<QWebEngineNotification *>(object);
    if (!notification)
        return;
    // The profile hands the notification to QML with JavaScript ownership;
    // take it over so garbage collection can't drop it while it's on screen.
    QQmlEngine::setObjectOwnership(notification, QQmlEngine::CppOwnership);
    notification->setParent(this);

    const QString tagKey = notification->tag().isEmpty() ? QString() : serviceId + "\n" + notification->tag();
    const uint replaces = tagKey.isEmpty() ? 0 : m_byTag.value(tagKey);
    if (replaces) {
        const Shown old = m_shown.take(replaces);
        if (old.notification && old.notification != notification)
            old.notification->deleteLater();
    }

    // When the page withdraws it (the message was read elsewhere), withdraw
    // it from the desktop too.
    connect(notification, &QWebEngineNotification::closed, this, [this, notification] {
        for (auto it = m_shown.begin(); it != m_shown.end(); ++it) {
            if (it->notification == notification) {
                QDBusMessage close = QDBusMessage::createMethodCall(kService, kPath, kInterface, "CloseNotification");
                close << it.key();
                QDBusConnection::sessionBus().asyncCall(close);
                break;
            }
        }
    });

    send(serviceId, serviceName, notification->title(), notification->message(),
         iconPath(serviceId, notification), replaces, notification);
    notification->show();
}

void Notifier::notice(const QString &serviceId, const QString &title, const QString &body) {
    send(serviceId, "Chatdock", title, body, QString(), 0, nullptr);
}

void Notifier::send(const QString &serviceId, const QString &appName, const QString &title, const QString &body,
                    const QString &iconPath, uint replaces, QWebEngineNotification *notification) {
    QVariantMap hints{{"desktop-entry", "chatdock"}};
    if (!iconPath.isEmpty())
        hints.insert("image-path", iconPath);

    QDBusMessage message = QDBusMessage::createMethodCall(kService, kPath, kInterface, "Notify");
    // Notification servers read the body as light markup, so a message that
    // contains "<" must not be taken for a tag.
    message << appName << replaces << (iconPath.isEmpty() ? QString("chatdock") : iconPath) << title
            << body.toHtmlEscaped() << QStringList{"default", tr("Open")} << hints << int(-1);

    auto *watcher = new QDBusPendingCallWatcher(QDBusConnection::sessionBus().asyncCall(message), this);
    QPointer<QWebEngineNotification> guard(notification);
    const QString tagKey = notification && !notification->tag().isEmpty() ? serviceId + "\n" + notification->tag() : QString();
    connect(watcher, &QDBusPendingCallWatcher::finished, this, [this, watcher, serviceId, guard, tagKey] {
        watcher->deleteLater();
        QDBusPendingReply<uint> reply = *watcher;
        if (reply.isError()) {
            qWarning("chatdock: notification failed: %s", qPrintable(reply.error().message()));
            return;
        }
        m_shown.insert(reply.value(), {serviceId, guard});
        if (!tagKey.isEmpty())
            m_byTag.insert(tagKey, reply.value());
    });
}

// The notification server needs a file, so write the page's icon to the cache
// once per distinct image.
QString Notifier::iconPath(const QString &serviceId, QWebEngineNotification *notification) const {
    const QImage icon = notification->icon();
    if (icon.isNull())
        return {};
    const QByteArray bytes(reinterpret_cast<const char *>(icon.constBits()), icon.sizeInBytes());
    const QString hash = QCryptographicHash::hash(bytes, QCryptographicHash::Sha1).toHex().left(16);
    const QString dir = QStandardPaths::writableLocation(QStandardPaths::CacheLocation) + "/notification-icons";
    const QString path = dir + "/" + serviceId + "-" + hash + ".png";
    if (!QFileInfo::exists(path)) {
        QDir().mkpath(dir);
        if (!icon.scaled(128, 128, Qt::KeepAspectRatio, Qt::SmoothTransformation).save(path, "PNG"))
            return {};
    }
    return path;
}

void Notifier::onActionInvoked(uint id, const QString &action) {
    if (action != "default" || !m_shown.contains(id))
        return;
    const Shown shown = m_shown.value(id);
    emit activated(shown.serviceId);
    if (shown.notification)
        shown.notification->click();
}

void Notifier::onClosed(uint id, uint) {
    const Shown shown = m_shown.take(id);
    for (auto it = m_byTag.begin(); it != m_byTag.end();) {
        if (it.value() == id)
            it = m_byTag.erase(it);
        else
            ++it;
    }
    if (shown.notification) {
        shown.notification->close();
        shown.notification->deleteLater();
    }
}
