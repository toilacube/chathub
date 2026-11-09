#pragma once

#include <QLocalServer>
#include <QObject>

// Keeps one Chatdock per user. A second launch (from the app launcher, or a
// keybinding) asks the running one to show its window and exits.
class SingleInstance : public QObject {
    Q_OBJECT

public:
    explicit SingleInstance(const QString &name, QObject *parent = nullptr);

    // True when another instance answered and was asked to show itself.
    bool forwardToRunning();
    // Starts listening for later launches.
    bool listen();

signals:
    void showRequested();

private:
    QString m_name;
    QLocalServer m_server;
};
