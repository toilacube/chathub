#pragma once

#include <QLocalServer>
#include <QPointer>

class QQuickWindow;

// For tests only: with CHATHUB_DEBUG_SOCKET=<path> set, Chathub answers
// commands on that socket, one per line, without focusing its window:
//   eval <js>        evaluate in the root (compositor) context
//   grab <file.png>  save the window's contents
//   click <x> <y> [right]   click at window coordinates
// Each answer ends with a line holding a single ".".
class DebugSocket : public QObject {
    Q_OBJECT
public:
    DebugSocket(const QString &path, QObject *root, QQuickWindow *window, QObject *parent = nullptr);

private:
    QString command(const QString &line);

    QLocalServer m_server;
    QPointer<QObject> m_root;
    QPointer<QQuickWindow> m_window;
};
