#include "debugsocket.h"

#include <QCoreApplication>
#include <QFile>
#include <QLocalSocket>
#include <QMouseEvent>
#include <QQmlContext>
#include <QQmlEngine>
#include <QQmlExpression>
#include <QQuickWindow>

DebugSocket::DebugSocket(const QString &path, QObject *root, QQuickWindow *window, QObject *parent)
    : QObject(parent), m_root(root), m_window(window) {
    QFile::remove(path);
    m_server.setSocketOptions(QLocalServer::UserAccessOption);
    if (!m_server.listen(path))
        qWarning("Chathub: debug socket %s: %s", qPrintable(path), qPrintable(m_server.errorString()));
    connect(&m_server, &QLocalServer::newConnection, this, [this] {
        while (QLocalSocket *s = m_server.nextPendingConnection()) {
            connect(s, &QLocalSocket::disconnected, s, &QObject::deleteLater);
            connect(s, &QLocalSocket::readyRead, this, [this, s] {
                while (s->canReadLine()) {
                    const QString line = QString::fromUtf8(s->readLine()).trimmed();
                    s->write((command(line) + "\n.\n").toUtf8());
                }
            });
        }
    });
}

QString DebugSocket::command(const QString &line) {
    const QString cmd = line.section(' ', 0, 0);
    const QString rest = line.section(' ', 1);
    const QStringList a = rest.split(' ', Qt::SkipEmptyParts);
    if (!m_root || !m_window)
        return "gone";
    if (cmd == "eval") {
        QQmlExpression e(qmlContext(m_root), m_root, rest);
        const QVariant v = e.evaluate();
        return e.hasError() ? e.error().toString() : v.toString();
    }
    if (cmd == "grab")
        return m_window->grabWindow().save(a.value(0)) ? "saved " + a.value(0) : "could not save";
    if (cmd == "click") {
        const QPointF p(a.value(0).toDouble(), a.value(1).toDouble());
        const QPointF g = m_window->mapToGlobal(p);
        const Qt::MouseButton b = a.value(2) == "right" ? Qt::RightButton : Qt::LeftButton;
        QMouseEvent move(QEvent::MouseMove, p, p, g, Qt::NoButton, Qt::NoButton, Qt::NoModifier);
        QCoreApplication::sendEvent(m_window, &move);
        QMouseEvent press(QEvent::MouseButtonPress, p, p, g, b, b, Qt::NoModifier);
        QCoreApplication::sendEvent(m_window, &press);
        QMouseEvent release(QEvent::MouseButtonRelease, p, p, g, b, Qt::NoButton, Qt::NoModifier);
        QCoreApplication::sendEvent(m_window, &release);
        return "ok";
    }
    return "unknown command";
}
