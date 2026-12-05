#include "debugsocket.h"

#include <QCoreApplication>
#include <QFile>
#include <QInputMethodEvent>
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
    // wheel <x> <y> <dy>: a mouse wheel, one notch is 120.
    // wheel <x> <y> <dy> finger: a touchpad swipe of dy pixels, as Qt sends it
    // (begin and end without a delta).
    if (cmd == "wheel") {
        const QPointF p(a.value(0).toDouble(), a.value(1).toDouble());
        const QPointF g = m_window->mapToGlobal(p);
        QMouseEvent move(QEvent::MouseMove, p, p, g, Qt::NoButton, Qt::NoButton, Qt::NoModifier);
        QCoreApplication::sendEvent(m_window, &move);
        const int dy = a.value(2).toInt();
        if (a.value(3) != "finger") {
            QWheelEvent wheel(p, g, QPoint(), QPoint(0, dy), Qt::NoButton, Qt::NoModifier, Qt::NoScrollPhase, false);
            QCoreApplication::sendEvent(m_window, &wheel);
            return "ok";
        }
        auto send = [&](Qt::ScrollPhase phase, QPoint pixels) {
            QWheelEvent wheel(p, g, pixels, pixels * 2, Qt::NoButton, Qt::NoModifier, phase, false,
                              Qt::MouseEventSynthesizedBySystem);
            QCoreApplication::sendEvent(m_window, &wheel);
        };
        send(Qt::ScrollBegin, {});
        for (int i = 0; i < 4; ++i)
            send(Qt::ScrollUpdate, {0, dy / 4});
        send(Qt::ScrollEnd, {});
        return "ok";
    }
    // ime preedit <text> | ime commit <text> | ime replace <from> <length> <text>
    // (from counts characters from the cursor): what fcitx5 sends. ime query.
    if (cmd == "ime") {
        QObject *focus = m_window->focusObject();
        if (!focus)
            return "no focus object";
        const bool replace = a.value(0) == "replace";
        const QString text = line.section(' ', replace ? 4 : 2);
        QList<QInputMethodEvent::Attribute> attrs;
        if (a.value(0) == "preedit")
            attrs.append({QInputMethodEvent::Cursor, int(text.size()), 1});
        QInputMethodEvent e(a.value(0) == "preedit" ? text : QString(), attrs);
        if (a.value(0) == "commit")
            e.setCommitString(text);
        if (replace)
            e.setCommitString(text, a.value(1).toInt(), a.value(2).toInt());
        if (a.value(0) == "query") {  // ime query: what the input method sees
            QInputMethodQueryEvent q(Qt::ImEnabled | Qt::ImSurroundingText | Qt::ImCursorPosition | Qt::ImCursorRectangle);
            QCoreApplication::sendEvent(focus, &q);
            return QString("enabled=%1 text=%2 cursor=%3 rect=%4,%5 %6x%7")
                .arg(q.value(Qt::ImEnabled).toBool())
                .arg(q.value(Qt::ImSurroundingText).toString())
                .arg(q.value(Qt::ImCursorPosition).toInt())
                .arg(q.value(Qt::ImCursorRectangle).toRectF().x())
                .arg(q.value(Qt::ImCursorRectangle).toRectF().y())
                .arg(q.value(Qt::ImCursorRectangle).toRectF().width())
                .arg(q.value(Qt::ImCursorRectangle).toRectF().height());
        }
        QCoreApplication::sendEvent(focus, &e);
        return QString("sent to ") + focus->metaObject()->className();
    }
    return "unknown command";
}
