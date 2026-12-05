#pragma once

#include <QElapsedTimer>
#include <QHash>
#include <QMimeData>
#include <QObject>
#include <QPointer>
#include <QProcess>
#include <QProcessEnvironment>
#include <QRegularExpression>
#include <QWaylandQuickCompositor>
#include <QWaylandQuickShellSurfaceItem>

class ServiceModel;
class QQuickWindow;
class QWaylandSurface;

// Chathub is a small Wayland compositor: the real desktop apps (Telegram,
// Slack, Zalo) run as its clients and draw into its window. NativeHost starts
// and supervises those apps, tells which app a new window belongs to, and
// bridges the clipboard with the desktop.
class NativeHost : public QObject {
    Q_OBJECT
    Q_PROPERTY(QString socketName READ socketName CONSTANT)

public:
    struct App {
        QString id;
        QString program;
        QStringList args;
        QHash<QString, QString> env;  // added; an empty value removes the variable
        QString icon;                 // a file, for the sidebar
        QString missing;              // why it cannot start, when it cannot
        // Finds the app's main process when it runs outside Chathub: its
        // executable's path, resolved. Empty: never looked for.
        QRegularExpression exe;
        // Arguments that ask a running copy to quit (Telegram's -quit); others
        // get SIGTERM.
        QStringList quitArgs;
    };

    // What runs for each native service. $CHATHUB_PROFILE_DIR, when set, gives
    // each app a throwaway profile under it (for tests).
    static QVector<App> apps(const QProcessEnvironment &env);

    // Wayland socket name of the compositor (unique per user and display).
    static QString socketNameFor(const QProcessEnvironment &env);

    explicit NativeHost(ServiceModel *services, QObject *parent = nullptr);
    ~NativeHost() override;

    QString socketName() const { return m_socketName; }

    // Called by Main.qml once the compositor and its window exist.
    Q_INVOKABLE void attach(QObject *compositor, QObject *window);
    // The service id of the app that owns a client (by process, through its
    // parents), or "" for an unknown client.
    Q_INVOKABLE QString serviceForClient(qint64 pid) const;
    Q_INVOKABLE bool isNative(const QString &id) const { return m_apps.contains(id); }
    // "starting", "running", "stopped", "elsewhere" (another copy runs outside
    // Chathub), "missing" (not installed), "crashed".
    Q_INVOKABLE QString state(const QString &id) const;
    Q_INVOKABLE QString message(const QString &id) const;
    Q_INVOKABLE void start(const QString &id);
    Q_INVOKABLE void stop(const QString &id);
    Q_INVOKABLE void restart(const QString &id);
    // Runs the app once more: Telegram and Slack then show the window of the
    // copy already running (after it was closed to the tray).
    Q_INVOKABLE void reopen(const QString &id);
    // The app runs outside Chathub ("elsewhere"): close that copy, then start
    // the app here.
    Q_INVOKABLE void takeOver(const QString &id);
    // Keyboard focus for the apps only while Chathub's window is active, or
    // fcitx5 would type into an app behind another window.
    Q_INVOKABLE void clearKeyboardFocus();
    Q_INVOKABLE void stopAll();

    // A command from another program through SingleInstance: "start <app>"
    // turns the app on and starts it (closing a copy outside Chathub),
    // "stop <app>" turns it off, "state <app>" reports. Answers "ok <state>"
    // or "error <reason>".
    QByteArray command(const QString &line);

    // A client set the clipboard (QWaylandCompositor::retainedSelectionReceived).
    void selectionFromClient(QMimeData *mime);

signals:
    void stateChanged(const QString &id);

private:
    void followWindowSize();

    struct Running {
        QPointer<QProcess> process;
        QString state = "stopped";
        QString message;
        QElapsedTimer startedAt;
        int quickExits = 0;
        bool stopping = false;
        bool held = false;  // stopped by `chathub --stop`: stays off until started
        QByteArray output;  // the last lines it printed, for errors
    };

    void syncWithModel();
    bool wanted(const QString &id) const;  // enabled and awake
    void setState(const QString &id, const QString &state, const QString &message = {});
    void finished(const QString &id, int code, QProcess::ExitStatus status);
    void pullHostClipboard();
    QString wrapperDir();
    QProcessEnvironment environmentFor(const App &app);
    // Main processes of the app: Chathub's own (its children, or copies on its
    // display) or the others.
    QList<qint64> mainPids(const QString &id, bool ours) const;
    QList<qint64> outsidePids(const QString &id) const { return mainPids(id, false); }
    QList<qint64> ownPids(const QString &id) const { return mainPids(id, true); }
    bool processAlive(const QString &id) const;
    void startWhenGone(const QString &id, int triesLeft);
    void markElsewhere(const QString &id, const QList<qint64> &pids);
    void waitUntilGone(const QString &id, int triesLeft);
    QString nameOf(const QString &id) const;

    ServiceModel *m_services;
    QString m_socketName;
    QHash<QString, App> m_apps;
    QHash<QString, Running> m_running;
    QPointer<QWaylandCompositor> m_compositor;
    QPointer<QQuickWindow> m_window;
    QProcess m_clipboardWatch;
    int m_clipboardWatchDelay = 1000;  // before starting wl-paste again
    // What the desktop holds (as far as the apps go), and the apps' copies
    // given to it whose echo from wl-paste --watch may still come: neither
    // must come back as a new copy from the other side.
    QByteArray m_lastFromHost;
    QList<QByteArray> m_exported;
    // The desktop's clipboard as last given to the apps. Wayland gives a
    // clipboard only to the focused app, and Chathub's apps have no focus
    // while you copy elsewhere: so it is offered again on each focus, until
    // an app copies something itself.
    QList<QPair<QString, QByteArray>> m_hostSelection;
    bool m_hostOwnsSelection = false;
    void offerHostSelection();
    void setHostSelection(const QMimeData &mime, const QByteArray &primary);

public:
    // (clipboard code in nativehost.cpp)
    void appClipboardGone();
    bool appSetsSelection(struct wl_client *client, struct wl_resource *source);

    // Text-input v3 (Slack). Qt makes the seat's v3 object when the first app
    // asks for one, and a surface made before that never hears it enable the
    // input method: no Vietnamese in Slack. Once that object exists, this
    // passes its news to every surface (before an app window takes focus).
    void watchTextInputV3();

private slots:
    void textInputV3Enabled(QWaylandSurface *surface);
    void textInputV3Disabled(QWaylandSurface *surface);
    void textInputV3Update(Qt::InputMethodQueries queries);

private:
    QPointer<QObject> m_textInputV3;
    bool m_quitting = false;
};

// The compositor; a subclass only to hear clipboard changes from clients.
class HubCompositor : public QWaylandQuickCompositor {
    Q_OBJECT
    Q_PROPERTY(QQmlListProperty<QObject> data READ data DESIGNABLE false)
    Q_CLASSINFO("DefaultProperty", "data")
public:
    QQmlListProperty<QObject> data() { return QQmlListProperty<QObject>(this, &m_objects); }
    static NativeHost *host;

protected:
    void retainedSelectionReceived(QMimeData *mime) override;

private:
    QList<QObject *> m_objects;
};

// An app's window in the scene. Sends pointer input itself, in the surface's
// own coordinates: Qt's item gets them wrong when the window's scale and the
// app's scale differ.
class HubSurfaceItem : public QWaylandQuickShellSurfaceItem {
    Q_OBJECT
public:
    HubSurfaceItem();

protected:
    void hoverEnterEvent(QHoverEvent *e) override;
    void hoverMoveEvent(QHoverEvent *e) override;
    void hoverLeaveEvent(QHoverEvent *e) override;
    void mouseMoveEvent(QMouseEvent *e) override;
    void mousePressEvent(QMouseEvent *e) override;
    void mouseReleaseEvent(QMouseEvent *e) override;
    void wheelEvent(QWheelEvent *e) override;
    void keyPressEvent(QKeyEvent *e) override;
    void keyReleaseEvent(QKeyEvent *e) override;
    void inputMethodEvent(QInputMethodEvent *e) override;

public:
    QVariant inputMethodQuery(Qt::InputMethodQuery q) const override;
    // The window's scale changed: size this item and its subsurfaces again
    // now. Qt does that only when the app draws a new frame.
    Q_INVOKABLE void rescale();
    void takeFocus(QWaylandSeat *device = nullptr) override;

private:
    void textInputChanged(QWaylandSurface *s);
    void rememberPreedit(const QInputMethodEvent *e);  // for text-input v3
    QPointF toSurface(const QPointF &p) const;
    bool live() const;
    void moveTo(const QPointF &itemPos, const QPointF &scenePos);
};
