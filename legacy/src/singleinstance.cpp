#include "singleinstance.h"

#include <QLocalSocket>

SingleInstance::SingleInstance(const QString &name, QObject *parent) : QObject(parent), m_name(name) {
    connect(&m_server, &QLocalServer::newConnection, this, [this] {
        while (QLocalSocket *socket = m_server.nextPendingConnection()) {
            connect(socket, &QLocalSocket::readyRead, this, [this, socket] {
                if (!socket->canReadLine())
                    return;
                const QByteArray line = socket->readLine().trimmed();
                if (line == "show")
                    emit showRequested();
                else
                    socket->write((m_handler ? m_handler(line) : QByteArray("error no handler")) + "\n");
                socket->flush();
                socket->disconnectFromServer();
            });
            connect(socket, &QLocalSocket::disconnected, socket, &QObject::deleteLater);
        }
    });
}

bool SingleInstance::forwardToRunning() {
    return send(m_name, "show", nullptr);
}

bool SingleInstance::send(const QString &name, const QByteArray &command, QByteArray *reply) {
    QLocalSocket socket;
    socket.connectToServer(name);
    if (!socket.waitForConnected(500))
        return false;
    socket.write(command + "\n");
    socket.waitForBytesWritten(500);
    if (reply) {
        while (!socket.canReadLine() && socket.waitForReadyRead(10000)) {
        }
        *reply = socket.readLine().trimmed();
    }
    socket.waitForDisconnected(500);
    return true;
}

bool SingleInstance::listen() {
    // A crashed instance leaves its socket file behind; nothing answered on
    // it, so it is safe to remove.
    QLocalServer::removeServer(m_name);
    m_server.setSocketOptions(QLocalServer::UserAccessOption);
    return m_server.listen(m_name);
}
