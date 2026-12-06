#pragma once

#include <QLocalServer>
#include <QObject>

#include <functional>

// Keeps one Chathub per user. A second launch (from the app launcher, or a
// keybinding) asks the running one to show its window and exits. Other tools
// send it commands the same way (`chathub --start zalo`).
class SingleInstance : public QObject {
    Q_OBJECT

public:
    explicit SingleInstance(const QString &name, QObject *parent = nullptr);

    // True when another instance answered and was asked to show itself.
    bool forwardToRunning();
    // Starts listening for later launches.
    bool listen();
    // Answers a command line other than "show" with one line.
    void setHandler(std::function<QByteArray(const QByteArray &)> handler) { m_handler = std::move(handler); }
    // Sends one command to the running instance. False when none answers.
    static bool send(const QString &name, const QByteArray &command, QByteArray *reply);

signals:
    void showRequested();

private:
    QString m_name;
    QLocalServer m_server;
    std::function<QByteArray(const QByteArray &)> m_handler;
};
