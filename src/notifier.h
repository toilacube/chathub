#pragma once

#include <QHash>
#include <QObject>
#include <QPointer>

class QWebEngineNotification;

// Shows web notifications on the desktop through the freedesktop
// notification service (mako on Omarchy), and brings the right service
// forward when one is clicked.
class Notifier : public QObject {
    Q_OBJECT

public:
    explicit Notifier(QObject *parent = nullptr);

    // Takes a WebEngineNotification handed to QML by a profile and shows it.
    // The notification stays alive until the desktop or the page closes it,
    // so a click can still reach the page.
    Q_INVOKABLE void present(const QString &serviceId, const QString &serviceName, QObject *notification);
    // A plain notice of Chatdock's own, such as a finished download.
    Q_INVOKABLE void notice(const QString &serviceId, const QString &title, const QString &body);

signals:
    void activated(const QString &serviceId);

private slots:
    void onActionInvoked(uint id, const QString &action);
    void onClosed(uint id, uint reason);

private:
    struct Shown {
        QString serviceId;
        QPointer<QWebEngineNotification> notification;
    };

    void send(const QString &serviceId, const QString &appName, const QString &title, const QString &body,
              const QString &iconPath, uint replaces, QWebEngineNotification *notification);
    QString iconPath(const QString &serviceId, QWebEngineNotification *notification) const;

    QHash<uint, Shown> m_shown;
    QHash<QString, uint> m_byTag;  // serviceId + tag, so a page updating a notification replaces it.
};
