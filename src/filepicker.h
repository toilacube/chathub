#pragma once

#include <QHash>
#include <QObject>
#include <QStringList>

class QDBusMessage;

// Picks files for uploads through xdg-desktop-portal, so the dialog is the
// desktop's own chooser rather than Qt's built-in one.
class FilePicker : public QObject {
    Q_OBJECT

public:
    enum Mode { Open, OpenMultiple, Folder, Save };
    Q_ENUM(Mode)

    explicit FilePicker(QObject *parent = nullptr);

    // Answers with picked(token, paths); an empty list means cancelled.
    Q_INVOKABLE void pick(int token, int mode, const QString &title, const QString &suggestedName = {});

signals:
    void picked(int token, const QStringList &paths);

private slots:
    void onResponse(const QDBusMessage &message);

private:
    QHash<QString, int> m_pending;  // request object path to token
    int m_counter = 0;
};
