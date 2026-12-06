#include "nativehost.h"

#include "services.h"
#include "textinputv1.h"

#include <QBuffer>
#include <QCoreApplication>
#include <QImage>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QClipboard>
#include <QGuiApplication>
#include <QHoverEvent>
#include <QInputMethod>
#include <QInputMethodEvent>
#include <QKeyEvent>
#include <QWaylandClient>
#include <QWaylandCompositorExtension>
#include <QWaylandInputMethodControl>
#include <QQuickWindow>
#include <QSocketNotifier>
#include <QStandardPaths>
#include <QTimer>
#include <QWaylandKeyboard>
#include <QWaylandOutput>
#include <QtWaylandCompositor/private/qwaylandoutput_p.h>
#include <QWaylandSeat>
#include <QWaylandSurface>
#include <QWaylandView>

#include <algorithm>
#include <cerrno>
#include <climits>
#include <functional>
#include <iterator>
#include <link.h>
#include <dlfcn.h>
#include <fcntl.h>
#include <signal.h>
#include <unistd.h>
#include <wayland-server-core.h>
#include <wayland-server-protocol.h>

NativeHost *HubCompositor::host = nullptr;

namespace {

void appCopied(wl_resource *source);  // clipboard, below

QString firstExisting(const QStringList &paths) {
    for (const QString &p : paths)
        if (QFileInfo(p).isFile())
            return p;
    return {};
}

}  // namespace

QVector<NativeHost::App> NativeHost::apps(const QProcessEnvironment &env) {
    const QString home = env.value("HOME", QDir::homePath());
    const QString profiles = env.value("CHATHUB_PROFILE_DIR");
    // Apps unpacked for the user live in ~/.local/share, also when Chathub
    // runs with its own XDG_DATA_HOME (bin/sandbox).
    QStringList data{home + "/.local/share"};
    if (const QString xdg = env.value("XDG_DATA_HOME"); !xdg.isEmpty() && xdg != data.first())
        data.prepend(xdg);
    auto inData = [&data](const QStringList &relative) {
        QStringList out;
        for (const QString &dir : data)
            for (const QString &r : relative)
                out << dir + "/" + r;
        return out;
    };
    const QString icons = "icons/hicolor/512x512/apps/";
    // A copy running outside Chathub is found by its executable (an updated
    // binary shows as "path (deleted)").
    auto exactly = [](const QString &program) {
        const QString real = QFileInfo(program).canonicalFilePath();
        return real.isEmpty() ? QRegularExpression()
                              : QRegularExpression("^" + QRegularExpression::escape(real) + R"((?: \(deleted\))?$)");
    };
    QVector<App> out;

    // Telegram Desktop, the official build from telegram.org (it updates itself).
    App telegram;
    telegram.id = "telegram";
    telegram.program = firstExisting(inData({"telegram/Telegram/Telegram"}) << "/usr/bin/telegram-desktop");
    telegram.env.insert("QT_QPA_PLATFORM", "wayland");
    if (!profiles.isEmpty())
        telegram.args << "-workdir" << profiles + "/telegram";
    telegram.icon = firstExisting(inData({"icons/hicolor/256x256/apps/org.telegram.desktop.png", icons + "telegram.png"})
                                  << "/usr/share/icons/hicolor/512x512/apps/org.telegram.desktop.png"
                                  << "/usr/share/icons/hicolor/256x256/apps/telegram.png");
    if (telegram.program.isEmpty())
        telegram.missing = QCoreApplication::translate("NativeHost", "Telegram Desktop is not installed. Get it from telegram.org into ~/.local/share/telegram, or install telegram-desktop.");
    telegram.exe = exactly(telegram.program);
    telegram.quitArgs = {"-quit"};
    out << telegram;

    // Slack's official app (slack.com's .deb unpacked into ~/.local/share/slack-desktop).
    App slack;
    slack.id = "slack";
    slack.program = firstExisting(inData({"slack-desktop/slack"}) << "/usr/lib/slack/slack");
    slack.args << "--ozone-platform=wayland" << "--enable-wayland-ime" << "--wayland-text-input-version=3";
    if (!profiles.isEmpty())
        slack.args << "--user-data-dir=" + profiles + "/slack";
    slack.icon = firstExisting(inData({icons + "slack.png"}) << "/usr/share/pixmaps/slack.png");
    if (slack.program.isEmpty())
        slack.missing = QCoreApplication::translate("NativeHost", "The Slack app is not installed. Unpack slack.com's .deb into ~/.local/share/slack-desktop, or install slack-desktop.");
    slack.exe = exactly(slack.program);
    out << slack;

    // Zalo for Linux (~/Work/zalo-linux), through its launcher.
    App zalo;
    zalo.id = "zalo";
    zalo.program = firstExisting({home + "/.local/bin/zalo", "/usr/bin/zalo"});
    if (!profiles.isEmpty()) {
        zalo.env.insert("XDG_CONFIG_HOME", profiles + "/zalo");  // Zalo keeps its data in $XDG_CONFIG_HOME/ZaloData
        zalo.env.insert("ZALO_API_SOCKET", profiles + "/zalo/api.sock");  // not zalo-cli's
    }
    zalo.icon = firstExisting(inData({icons + "zalo-linux.png"}) << "/usr/share/icons/hicolor/512x512/apps/zalo-linux.png");
    if (zalo.program.isEmpty())
        zalo.missing = QCoreApplication::translate("NativeHost", "Zalo for Linux is not installed (zalo-linux: bin/install-user).");
    // The launcher execs zalo-linux's Electron.
    zalo.exe = QRegularExpression(R"(/zalo-linux/(?:.*/)?electron(?: \(deleted\))?$)");
    out << zalo;

    for (App &app : out) {
        // With their own profiles (bin/sandbox) the apps run beside the
        // desktop's copies, so those are not in the way.
        if (!profiles.isEmpty())
            app.exe = QRegularExpression();
        // For tests and experiments: CHATHUB_APP_<ID>="program arg..." replaces an app.
        const QString override = env.value("CHATHUB_APP_" + app.id.toUpper());
        if (override.isEmpty())
            continue;
        QStringList parts = QProcess::splitCommand(override);
        app.program = parts.takeFirst();
        app.args = parts;
        app.missing.clear();
        app.exe = QRegularExpression();
        app.quitArgs.clear();
    }
    return out;
}

QString NativeHost::socketNameFor(const QProcessEnvironment &env) {
    return env.value("CHATHUB_WAYLAND_SOCKET", QString("chathub-%1").arg(env.value("USER", "user")));
}

NativeHost::NativeHost(ServiceModel *services, QObject *parent)
    : QObject(parent), m_services(services) {
    const auto env = QProcessEnvironment::systemEnvironment();
    m_socketName = socketNameFor(env);
    for (const App &app : apps(env))
        m_apps.insert(app.id, app);
    HubCompositor::host = this;
}

NativeHost::~NativeHost() {
    stopAll();
    if (HubCompositor::host == this)
        HubCompositor::host = nullptr;
}

namespace {
// QWaylandOutputPrivate::windowPixelSize is private. An explicit template
// instantiation may name a private member (the language exempts it from
// access checks), and the friend hands the member pointer out.
QSize QWaylandOutputPrivate::*windowPixelSizeMember();
template <QSize QWaylandOutputPrivate::*Member>
struct WindowPixelSize {
    friend QSize QWaylandOutputPrivate::*windowPixelSizeMember() { return Member; }
};
template struct WindowPixelSize<&QWaylandOutputPrivate::windowPixelSize>;
}  // namespace

void NativeHost::followWindowSize() {
    // The output's mode is the window's size at the apps' scale, so the apps
    // see a screen as big as the window (mode / scale). Qt's sizeFollowsWindow
    // uses the window's own devicePixelRatio, smaller than the apps' scale on
    // a monitor with a smaller scale: the apps saw a screen half the window,
    // and kept their menus in its top-left quarter.
    QWaylandOutput *output = m_compositor ? m_compositor->defaultOutput() : nullptr;
    if (!output || !m_window || output->window() != m_window || !output->sizeFollowsWindow())
        return;
    // Qt's own handlers would put the window's pixel size back.
    for (const char *signal : {SIGNAL(widthChanged(int)), SIGNAL(heightChanged(int)), SIGNAL(screenChanged(QScreen *))})
        QObject::disconnect(m_window, signal, output, nullptr);
    auto sync = [this, output] {
        const QSize pixels = m_window->size() * std::max(1, output->scaleFactor());
        QWaylandOutputPrivate *d = QWaylandOutputPrivate::get(output);
        QSize &current = d->*windowPixelSizeMember();
        if (pixels.isEmpty() || pixels == current)
            return;
        current = pixels;
        d->handleWindowPixelSizeChanged();  // sends the mode to the apps
    };
    connect(m_window, &QWindow::widthChanged, output, sync);
    connect(m_window, &QWindow::heightChanged, output, sync);
    connect(output, &QWaylandOutput::scaleFactorChanged, output, sync);
    sync();
}

void NativeHost::attach(QObject *compositor, QObject *window) {
    m_compositor = qobject_cast<QWaylandCompositor *>(compositor);
    m_window = qobject_cast<QQuickWindow *>(window);
    TextInputV1::install(m_compositor);
    // Queued: after Qt has set up the output and its own size handling.
    QMetaObject::invokeMethod(this, &NativeHost::followWindowSize, Qt::QueuedConnection);

    for (const App &app : std::as_const(m_apps)) {
        const int row = m_services->indexOf(app.id);
        if (row >= 0 && !app.icon.isEmpty())
            m_services->setIcon(row, QUrl::fromLocalFile(app.icon));
    }

    // Copies on the desktop reach the apps. wl-paste uses the data-control
    // protocol, so it hears them while Chathub's window is not focused.
    m_clipboardWatch.setProgram("wl-paste");
    m_clipboardWatch.setArguments({"--watch", "echo", "changed"});
    connect(&m_clipboardWatch, &QProcess::readyReadStandardOutput, this, [this] {
        m_clipboardWatch.readAllStandardOutput();
        m_clipboardWatchDelay = 1000;
        pullHostClipboard();
    });
    // Should wl-paste end (the desktop's compositor restarted, say): again,
    // waiting longer each time it does not stay up.
    connect(&m_clipboardWatch, &QProcess::stateChanged, this, [this](QProcess::ProcessState s) {
        if (s != QProcess::NotRunning || m_quitting)
            return;
        QTimer::singleShot(m_clipboardWatchDelay, this, [this] {
            if (!m_quitting && m_clipboardWatch.state() == QProcess::NotRunning)
                m_clipboardWatch.start();
        });
        m_clipboardWatchDelay = std::min(m_clipboardWatchDelay * 2, 60000);
    });
    m_clipboardWatch.start();
    // After Qt has moved the keyboard (queued): the app focused now gets the
    // desktop's clipboard, unless one of the apps copied since.
    if (QWaylandSeat *seat = m_compositor ? m_compositor->defaultSeat() : nullptr)
        connect(seat, &QWaylandSeat::keyboardFocusChanged, this, [this](QWaylandSurface *now, QWaylandSurface *) {
            if (now && m_hostOwnsSelection)
                QMetaObject::invokeMethod(this, [this] {
                    if (m_hostOwnsSelection && m_compositor && m_compositor->defaultSeat()->keyboardFocus())
                        offerHostSelection();
                }, Qt::QueuedConnection);
        });

    connect(m_services, &QAbstractItemModel::dataChanged, this, [this] { syncWithModel(); });
    connect(qApp, &QCoreApplication::aboutToQuit, this, &NativeHost::stopAll);
    syncWithModel();

    // An app that was open outside Chathub starts here once that copy quits.
    auto *watch = new QTimer(this);
    watch->setInterval(3000);
    connect(watch, &QTimer::timeout, this, [this] {
        for (const App &app : std::as_const(m_apps)) {
            if (app.exe.pattern().isEmpty())
                continue;
            const QString s = state(app.id);
            // ... and when a copy it took over (see finished()) quits.
            if ((s == "elsewhere" && outsidePids(app.id).isEmpty())
                || (s == "running" && !processAlive(app.id) && ownPids(app.id).isEmpty())) {
                setState(app.id, "stopped");
                syncWithModel();
            }
        }
    });
    watch->start();
}

QString NativeHost::nameOf(const QString &id) const {
    return m_services->index(m_services->indexOf(id)).data(ServiceModel::NameRole).toString();
}

namespace {

bool hasEnv(qint64 pid, const QByteArray &entry) {
    QFile environ(QString("/proc/%1/environ").arg(pid));
    return environ.open(QIODevice::ReadOnly) && environ.readAll().split('\0').contains(entry);
}

// zalo-cli's background Zalo (no window) runs with ZALO_SERVER=1.
bool isZaloServer(qint64 pid) {
    return hasEnv(pid, "ZALO_SERVER=1");
}

}  // namespace

QList<qint64> NativeHost::mainPids(const QString &id, bool ours) const {
    QList<qint64> out;
    const QRegularExpression exe = m_apps.value(id).exe;
    if (exe.pattern().isEmpty())
        return out;
    const QStringList entries = QDir("/proc").entryList(QDir::Dirs | QDir::NoDotAndDotDot);
    for (const QString &name : entries) {
        bool number = false;
        const qint64 pid = name.toLongLong(&number);
        if (!number)
            continue;
        const QString path = QFileInfo(QString("/proc/%1/exe").arg(pid)).symLinkTarget();
        if (path.isEmpty() || !exe.match(path).hasMatch())
            continue;
        // Chromium's helpers (renderer, GPU...) carry --type=; the main
        // process does not.
        QFile cmdline(QString("/proc/%1/cmdline").arg(pid));
        if (!cmdline.open(QIODevice::ReadOnly) || cmdline.readAll().contains("--type="))
            continue;
        if ((serviceForClient(pid) == id) == ours)
            out << pid;
    }
    return out;
}

void NativeHost::markElsewhere(const QString &id, const QList<qint64> &pids) {
    if (std::any_of(pids.cbegin(), pids.cend(), isZaloServer))
        setState(id, "elsewhere", tr("Zalo is running in the background for zalo-cli."));
    else
        setState(id, "elsewhere", tr("%1 is open outside Chathub.").arg(nameOf(id)));
}

void NativeHost::takeOver(const QString &id) {
    if (!m_apps.contains(id) || m_quitting)
        return;
    m_running[id].quickExits = 0;
    const QList<qint64> pids = outsidePids(id);
    if (pids.isEmpty()) {
        setState(id, "stopped");
        start(id);
        return;
    }
    const App &app = m_apps.value(id);
    setState(id, "starting", tr("Closing %1 outside Chathub…").arg(nameOf(id)));
    if (std::any_of(pids.cbegin(), pids.cend(), isZaloServer) && !QStandardPaths::findExecutable("zalo-cli").isEmpty()) {
        QProcess::startDetached("zalo-cli", {"stop"});
    } else if (!app.quitArgs.isEmpty()) {
        QProcess::startDetached(app.program, app.quitArgs);
    } else {
        // Electron quits cleanly on SIGTERM, as on logout.
        for (qint64 pid : pids)
            ::kill(pid_t(pid), SIGTERM);
    }
    waitUntilGone(id, 30);
}

// Every half second, up to 15 s; SIGTERM after 5 s if asking did not work.
void NativeHost::waitUntilGone(const QString &id, int triesLeft) {
    QTimer::singleShot(500, this, [this, id, triesLeft] {
        if (m_quitting)
            return;
        // Turned off, put to sleep or stopped meanwhile: leave it so.
        if (state(id) != "starting")
            return;
        const QList<qint64> pids = outsidePids(id);
        if (pids.isEmpty()) {
            setState(id, "stopped");
            if (wanted(id) && !m_running.value(id).held)
                start(id);
            return;
        }
        if (triesLeft <= 0) {
            setState(id, "elsewhere", tr("%1 did not close. Quit it outside Chathub, then try again.").arg(nameOf(id)));
            return;
        }
        if (triesLeft == 20)
            for (qint64 pid : pids)
                ::kill(pid_t(pid), SIGTERM);
        waitUntilGone(id, triesLeft - 1);
    });
}

bool NativeHost::wanted(const QString &id) const {
    const int row = m_services->indexOf(id);
    if (row < 0)
        return false;
    const QModelIndex index = m_services->index(row);
    return index.data(ServiceModel::EnabledRole).toBool() && !index.data(ServiceModel::SleepingRole).toBool();
}

// Enabled, awake services run; disabled or sleeping ones do not, nor ones
// `chathub --stop` turned off for now.
void NativeHost::syncWithModel() {
    if (m_quitting)
        return;
    for (const App &app : std::as_const(m_apps)) {
        if (m_services->indexOf(app.id) < 0)
            continue;
        const bool wanted = this->wanted(app.id);
        const QString s = state(app.id);
        if (wanted && s == "stopped" && !m_running.value(app.id).held)
            start(app.id);
        else if (!wanted && (s == "running" || s == "starting"))
            stop(app.id);
    }
}

QString NativeHost::state(const QString &id) const {
    if (!m_apps.contains(id))
        return {};
    if (!m_apps.value(id).missing.isEmpty())
        return "missing";
    return m_running.value(id).state;
}

QString NativeHost::message(const QString &id) const {
    if (!m_apps.value(id).missing.isEmpty())
        return m_apps.value(id).missing;
    return m_running.value(id).message;
}

void NativeHost::setState(const QString &id, const QString &state, const QString &message) {
    Running &r = m_running[id];
    if (r.state == state && r.message == message)
        return;
    r.state = state;
    r.message = message;
    emit stateChanged(id);
}

QString NativeHost::wrapperDir() {
    // Apps inside Chathub see its display; links they open must go to the
    // desktop's browser, so xdg-open is wrapped to use the desktop's display.
    const QString dir = QStandardPaths::writableLocation(QStandardPaths::RuntimeLocation) + "/chathub/bin";
    QDir().mkpath(dir);
    const QString real = QStandardPaths::findExecutable("xdg-open");
    QFile f(dir + "/xdg-open");
    if (!real.isEmpty() && f.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
        f.write(QString("#!/bin/sh\n"
                        "# Written by Chathub: open links from its apps on the desktop.\n"
                        "WAYLAND_DISPLAY=\"$CHATHUB_HOST_WAYLAND_DISPLAY\" exec '%1' \"$@\"\n")
                    .arg(real)
                    .toUtf8());
        f.close();
        f.setPermissions(QFile::ReadOwner | QFile::WriteOwner | QFile::ExeOwner);
    }
    return dir;
}

QProcessEnvironment NativeHost::environmentFor(const App &app) {
    auto env = QProcessEnvironment::systemEnvironment();
    env.insert("CHATHUB_HOST_WAYLAND_DISPLAY", env.value("WAYLAND_DISPLAY"));
    env.insert("WAYLAND_DISPLAY", m_socketName);
    env.insert("XDG_SESSION_TYPE", "wayland");
    env.insert("GDK_BACKEND", "wayland");
    for (const char *name : {"DISPLAY", "XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID",
                             "QT_SCALE_FACTOR_ROUNDING_POLICY", "QT_WAYLAND_HARDWARE_INTEGRATION",
                             "QSG_RENDER_LOOP", "QT_QPA_PLATFORM"})
        env.remove(name);
    env.insert("PATH", wrapperDir() + ":" + env.value("PATH"));
    for (auto it = app.env.cbegin(); it != app.env.cend(); ++it) {
        if (it.value().isEmpty())
            env.remove(it.key());
        else
            env.insert(it.key(), it.value());
    }
    return env;
}

void NativeHost::start(const QString &id) {
    if (!m_apps.contains(id) || m_quitting)
        return;
    const App &app = m_apps.value(id);
    if (!app.missing.isEmpty()) {
        emit stateChanged(id);
        return;
    }
    Running &r = m_running[id];
    r.held = false;
    if (r.process && r.process->state() != QProcess::NotRunning)
        return;
    // The apps run once per user: starting a second copy would only bring up
    // the window of the one outside Chathub.
    if (const QList<qint64> outside = outsidePids(id); !outside.isEmpty()) {
        markElsewhere(id, outside);
        return;
    }
    if (!ownPids(id).isEmpty()) {
        setState(id, "running");
        return;
    }

    const QProcessEnvironment env = environmentFor(app);
    for (const QString &arg : app.args)
        if (arg.startsWith("--user-data-dir="))
            QDir().mkpath(arg.mid(16));
    if (app.args.contains("-workdir"))
        QDir().mkpath(app.args.value(app.args.indexOf("-workdir") + 1));
    if (env.contains("XDG_CONFIG_HOME"))
        QDir().mkpath(env.value("XDG_CONFIG_HOME"));

    auto *p = new QProcess(this);
    p->setProgram(app.program);
    p->setArguments(app.args);
    p->setProcessEnvironment(env);
    p->setProcessChannelMode(QProcess::MergedChannels);
    connect(p, &QProcess::readyRead, this, [this, id, p] {
        QByteArray &out = m_running[id].output;
        out += p->readAll();
        if (out.size() > 8192)
            out = out.right(8192);
    });
    connect(p, &QProcess::finished, this, [this, id, p](int code, QProcess::ExitStatus status) {
        p->deleteLater();
        finished(id, code, status);
    });
    connect(p, &QProcess::errorOccurred, this, [this, id, p](QProcess::ProcessError e) {
        if (e == QProcess::FailedToStart) {
            setState(id, "crashed", tr("Could not start %1: %2").arg(p->program(), p->errorString()));
            p->deleteLater();
        }
    });
    r.process = p;
    r.stopping = false;
    r.output.clear();
    r.startedAt.start();
    setState(id, "starting");
    p->start();
    // An app that is still up after a few seconds counts as running.
    QTimer::singleShot(8000, this, [this, id, p] {
        Running &now = m_running[id];
        if (now.process == p && p->state() == QProcess::Running && now.state == "starting") {
            now.quickExits = 0;
            setState(id, "running");
        }
    });
}

void NativeHost::finished(const QString &id, int code, QProcess::ExitStatus status) {
    Running &r = m_running[id];
    const bool quick = r.startedAt.isValid() && r.startedAt.elapsed() < 8000;
    const QString tail = QString::fromUtf8(r.output).trimmed().split('\n').mid(-6).join('\n');
    if (r.stopping || m_quitting) {
        setState(id, "stopped");
        return;
    }
    // It started itself again on Chathub's display (Telegram after an
    // update): keep that copy.
    if (!ownPids(id).isEmpty()) {
        r.quickExits = 0;
        setState(id, "running");
        return;
    }
    if (quick && status == QProcess::NormalExit && code == 0) {
        // The apps hand over to a copy already running and exit.
        markElsewhere(id, outsidePids(id));
        return;
    }
    if (quick && tail.contains("zalo-cli stop")) {
        setState(id, "elsewhere", tr("Zalo is running in the background for zalo-cli."));
        return;
    }
    // Crashed: start again, unless it keeps dying right away.
    r.quickExits = quick ? r.quickExits + 1 : 0;
    if (r.quickExits >= 3) {
        setState(id, "crashed", tr("It keeps quitting (exit %1).").arg(code) + (tail.isEmpty() ? QString() : "\n\n" + tail));
        return;
    }
    setState(id, "crashed", tr("It quit (exit %1); starting it again.").arg(code));
    QTimer::singleShot(2000, this, [this, id] {
        if (state(id) == "crashed")
            start(id);
    });
}

QByteArray NativeHost::command(const QString &line) {
    const QStringList parts = line.split(' ', Qt::SkipEmptyParts);
    const QString verb = parts.value(0), id = parts.value(1);
    if (parts.size() != 2 || !QStringList{"start", "stop", "state"}.contains(verb))
        return "error usage: start|stop|state <app>";
    const int row = m_services->indexOf(id);
    if (!m_apps.contains(id) || row < 0)
        return "error unknown app " + id.toUtf8();
    if (verb == "state")
        return "ok " + state(id).toUtf8();
    if (m_quitting)
        return "error Chathub is quitting";
    const QString s = state(id);
    // A copy outside Chathub is the user's: neither closed nor reported as ours.
    if (s == "elsewhere")
        return "ok elsewhere";
    if (verb == "stop") {
        // For now, not for good: the pane offers to start it again, and the
        // next `start` does.
        m_running[id].held = true;
        if (s == "running" || s == "starting" || s == "crashed")
            stop(id);
        return "ok " + state(id).toUtf8();
    }
    if (!m_apps.value(id).missing.isEmpty())
        return "error " + m_apps.value(id).missing.toUtf8();
    // Turned off in Settings by the user: that stays so.
    if (!m_services->index(row).data(ServiceModel::EnabledRole).toBool())
        return "error " + tr("%1 is turned off in Chathub's settings.").arg(nameOf(id)).toUtf8();
    m_running[id].held = false;
    m_services->wake(row);  // a sleeping one: syncWithModel() starts it
    if (state(id) == "stopped" || state(id) == "crashed")
        restart(id);
    return "ok " + state(id).toUtf8();
}

bool NativeHost::processAlive(const QString &id) const {
    const QPointer<QProcess> p = m_running.value(id).process;
    return p && p->state() != QProcess::NotRunning;
}

// Starts the app once Chathub's copies that are not its children are gone.
void NativeHost::startWhenGone(const QString &id, int triesLeft) {
    QTimer::singleShot(500, this, [this, id, triesLeft] {
        if (m_quitting || state(id) != "starting")
            return;
        const QList<qint64> pids = ownPids(id);
        if (pids.isEmpty() || triesLeft <= 0) {
            for (qint64 pid : pids)
                ::kill(pid_t(pid), SIGKILL);
            setState(id, "stopped");
            start(id);
            return;
        }
        startWhenGone(id, triesLeft - 1);
    });
}

void NativeHost::stop(const QString &id) {
    Running &r = m_running[id];
    if (!r.process || r.process->state() == QProcess::NotRunning) {
        if (r.state == "running")  // a copy it took over
            for (qint64 pid : ownPids(id))
                ::kill(pid_t(pid), SIGTERM);
        setState(id, "stopped");
        return;
    }
    r.stopping = true;
    QPointer<QProcess> p = r.process;
    p->terminate();
    QTimer::singleShot(5000, this, [p] {
        if (p && p->state() != QProcess::NotRunning)
            p->kill();
    });
}

void NativeHost::restart(const QString &id) {
    Running &r = m_running[id];
    r.quickExits = 0;
    if (r.process && r.process->state() != QProcess::NotRunning) {
        QPointer<QProcess> p = r.process;
        r.stopping = true;
        connect(p, &QProcess::finished, this, [this, id] { QTimer::singleShot(300, this, [this, id] { start(id); }); });
        p->terminate();
        QTimer::singleShot(5000, this, [p] {
            if (p && p->state() != QProcess::NotRunning)
                p->kill();
        });
    } else if (const QList<qint64> own = ownPids(id); r.state == "running" && !own.isEmpty()) {
        for (qint64 pid : own)
            ::kill(pid_t(pid), SIGTERM);
        setState(id, "starting");
        startWhenGone(id, 20);
    } else {
        start(id);
    }
}

void NativeHost::reopen(const QString &id) {
    if (!processAlive(id) && ownPids(id).isEmpty())
        return start(id);
    const App &app = m_apps.value(id);
    QProcess p;
    p.setProgram(app.program);
    p.setArguments(app.args);
    p.setProcessEnvironment(environmentFor(app));
    p.setStandardOutputFile(QProcess::nullDevice());
    p.setStandardErrorFile(QProcess::nullDevice());
    p.startDetached();
}

void NativeHost::stopAll() {
    m_quitting = true;
    m_clipboardWatch.kill();
    m_clipboardWatch.waitForFinished(1000);
    for (const App &app : std::as_const(m_apps))
        if (!processAlive(app.id) && state(app.id) == "running")
            for (qint64 pid : ownPids(app.id))
                ::kill(pid_t(pid), SIGTERM);
    QList<QProcess *> live;
    for (Running &r : m_running)
        if (r.process && r.process->state() != QProcess::NotRunning) {
            r.stopping = true;
            r.process->terminate();
            live << r.process;
        }
    for (QProcess *p : live)
        if (!p->waitForFinished(4000))
            p->kill();
}

QString NativeHost::serviceForClient(qint64 pid) const {
    for (qint64 p = pid; p > 1;) {
        for (auto it = m_running.cbegin(); it != m_running.cend(); ++it)
            if (it.value().process && it.value().process->processId() == p)
                return it.key();
        QFile f(QString("/proc/%1/stat").arg(p));
        if (!f.open(QIODevice::ReadOnly))
            break;
        const QString stat = QString::fromLatin1(f.readAll());
        p = stat.mid(stat.lastIndexOf(')') + 2).split(' ').value(1).toLongLong();
    }
    // An app can start itself again (Telegram does after an update). The new
    // copy is no longer Chathub's child, but it still uses Chathub's display.
    if (!hasEnv(pid, "WAYLAND_DISPLAY=" + m_socketName.toUtf8()))
        return {};
    const QString path = QFileInfo(QString("/proc/%1/exe").arg(pid)).symLinkTarget();
    for (const App &app : m_apps)
        if (!path.isEmpty() && !app.exe.pattern().isEmpty() && app.exe.match(path).hasMatch())
            return app.id;
    return {};
}

void NativeHost::clearKeyboardFocus() {
    if (m_compositor && m_compositor->defaultSeat())
        m_compositor->defaultSeat()->setKeyboardFocus(nullptr);
}

// ---- clipboard ----

namespace {

// Writes one paste into the pipe an app reads it from, without blocking
// Chathub: Chromium (Zalo) reads only after a roundtrip to Chathub, and a
// pipe holds 64 KiB, so writing an image at once would wait forever.
class PasteWriter : public QObject {
public:
    PasteWriter(int fd, QByteArray data) : m_fd(fd), m_data(std::move(data)), m_notifier(fd, QSocketNotifier::Write) {
        fcntl(fd, F_SETFL, fcntl(fd, F_GETFL) | O_NONBLOCK);
        connect(&m_notifier, &QSocketNotifier::activated, this, &PasteWriter::pump);
        QTimer::singleShot(30000, this, &PasteWriter::finish);  // an app that never reads
        pump();
    }
    ~PasteWriter() override { ::close(m_fd); }

private:
    void pump() {
        while (m_written < m_data.size()) {
            const ssize_t n = ::write(m_fd, m_data.constData() + m_written, size_t(m_data.size() - m_written));
            if (n > 0)
                m_written += n;
            else if (n < 0 && errno == EINTR)
                continue;
            else if (n < 0 && (errno == EAGAIN || errno == EWOULDBLOCK))
                return;  // on when the app has read some
            else
                break;  // the app closed its end
        }
        finish();
    }
    void finish() {
        m_notifier.setEnabled(false);
        deleteLater();
    }

    int m_fd;
    QByteArray m_data;
    qsizetype m_written = 0;
    QSocketNotifier m_notifier;
};

// The desktop's clipboard as Chathub offers it to an app itself (not through
// Qt's overrideSelection, which writes synchronously, and offers it only to
// a client that has a wl_data_device, or crashes).
struct HostOffer {
    QList<QPair<QString, QByteArray>> formats;
};

const struct wl_data_offer_interface hostOfferImpl = {
    [](wl_client *, wl_resource *, uint32_t, const char *) {},  // accept: for drags
    [](wl_client *, wl_resource *offer, const char *mimeType, int32_t fd) {
        const auto *o = static_cast<HostOffer *>(wl_resource_get_user_data(offer));
        for (const auto &[format, data] : o->formats)
            if (format == QLatin1StringView(mimeType)) {
                new PasteWriter(fd, data);
                return;
            }
        ::close(fd);
    },
    [](wl_client *, wl_resource *offer) { wl_resource_destroy(offer); },
    [](wl_client *, wl_resource *) {},                      // finish: for drags
    [](wl_client *, wl_resource *, uint32_t, uint32_t) {},  // set_actions: for drags
};

QList<wl_resource *> dataDevices(wl_client *client) {
    QList<wl_resource *> out;
    wl_client_for_each_resource(
        client,
        [](wl_resource *r, void *data) {
            if (!qstrcmp(wl_resource_get_class(r), "wl_data_device"))
                static_cast<QList<wl_resource *> *>(data)->append(r);
            return WL_ITERATOR_CONTINUE;
        },
        &out);
    return out;
}

// The wl_data_source of the app that copied last. When the desktop's
// clipboard replaces it, that app is told (cancelled): Chromium pastes its
// own copy for as long as it thinks it holds the clipboard.
struct AppSelection {
    wl_resource *source = nullptr;
    wl_listener gone{};
    void set(wl_resource *s);
};
AppSelection appSelection;

void AppSelection::set(wl_resource *s) {
    if (source)
        wl_list_remove(&gone.link);
    source = s;
    if (!s)
        return;
    // The app that copied last let go of its copy (it quit, or Chromium
    // dropped it) without another taking over: the apps would paste nothing.
    // The desktop still holds that copy (wl-copy keeps it): give them that.
    // Queued: this can run while libwayland destroys the client.
    gone.notify = [](wl_listener *l, void *) {
        wl_list_remove(&l->link);
        appSelection.source = nullptr;
        if (NativeHost *host = HubCompositor::host)
            QMetaObject::invokeMethod(host, &NativeHost::appClipboardGone, Qt::QueuedConnection);
    };
    wl_resource_add_destroy_listener(s, &gone);
}

void appCopied(wl_resource *source) {
    appSelection.set(source);
}

// What an app pastes first from a clipboard: its image, else its text.
QByteArray primaryOf(const QMimeData &mime) {
    for (const QString &f : mime.formats())
        if (f.startsWith("image/"))
            return mime.data(f);
    return mime.data("text/plain;charset=utf-8");
}

}  // namespace

void NativeHost::selectionFromClient(QMimeData *mime) {
    // Qt reads an app's copy type by type, which can take a while (Telegram
    // encodes an image in each format): a read that ends after the desktop's
    // clipboard replaced that copy must not overwrite the desktop with it.
    // (The flag is cleared on the copy itself, before Qt starts reading.)
    if (!mime || m_hostOwnsSelection)
        return;
    QString type;
    QByteArray data;
    for (const QString &f : mime->formats())
        if (f.startsWith("image/")) {
            type = f;
            data = mime->data(f);
            break;
        }
    if (type.isEmpty() && mime->hasText()) {
        type = "text/plain;charset=utf-8";
        data = mime->text().toUtf8();
    }
    if (type.isEmpty())
        return;
    // An app copying what it was given from the desktop (some copy what they
    // paste) changes nothing there.
    if (data == m_lastFromHost)
        return;
    // wl-paste --watch hears this copy too: pullHostClipboard knows it. And
    // the desktop holds it now.
    m_exported.append(data);
    if (m_exported.size() > 8)
        m_exported.removeFirst();
    m_lastFromHost = data;
    auto *p = new QProcess(this);
    connect(p, &QProcess::finished, p, &QObject::deleteLater);
    p->start("wl-copy", {"--type", type});
    p->write(data);
    p->closeWriteChannel();
}

void NativeHost::pullHostClipboard() {
    if (!m_compositor)
        return;
    // Copied in one of Chathub's web pages: Chathub owns the desktop's
    // clipboard, and wl-paste would wait on Chathub itself, which is busy
    // waiting for wl-paste. Take it from Qt.
    if (QClipboard *own = QGuiApplication::clipboard(); own->ownsClipboard()) {
        const QMimeData *data = own->mimeData();
        if (!data)
            return;
        QMimeData mime;
        // "Copy image" in a web page is a QImage (application/x-qt-image),
        // which Qt turns into image/png only for other programs.
        if (data->hasImage()) {
            QByteArray png;
            QBuffer buffer(&png);
            buffer.open(QIODevice::WriteOnly);
            if (qvariant_cast<QImage>(data->imageData()).save(&buffer, "PNG"))
                mime.setData("image/png", png);
        }
        for (const QString &f : data->formats())
            if (f.startsWith("image/") || f == "text/uri-list" || f == "text/html")
                mime.setData(f, data->data(f));
        if (data->hasText()) {
            const QByteArray utf8 = data->text().toUtf8();
            mime.setData("text/plain;charset=utf-8", utf8);
            mime.setData("text/plain", utf8);
        }
        // Nothing the apps paste (only HTML, say): their own copy stays.
        if (primaryOf(mime).isEmpty())
            return;
        setHostSelection(mime, primaryOf(mime));
        return;
    }
    QProcess list;
    list.start("wl-paste", {"--list-types"});
    list.waitForFinished(2000);
    const QStringList types = QString::fromUtf8(list.readAllStandardOutput()).split('\n', Qt::SkipEmptyParts);
    QMimeData mime;
    QString image;
    bool text = false;
    for (const QString &t : types) {
        if (t.startsWith("image/") && image.isEmpty())
            image = t;
        if (t == "text/plain;charset=utf-8" || t == "text/plain" || t == "UTF8_STRING")
            text = true;
    }
    // Offer the formats apps paste from: one image type, plain text, and
    // file lists; each read once from the desktop.
    auto read = [](const QString &type) {
        QProcess get;
        get.start("wl-paste", {"--no-newline", "--type", type});
        get.waitForFinished(3000);
        return get.readAllStandardOutput();
    };
    if (!image.isEmpty())
        mime.setData(image, read(image));
    if (types.contains("text/uri-list"))
        mime.setData("text/uri-list", read("text/uri-list"));
    if (text) {
        const QByteArray utf8 = read(types.contains("text/plain;charset=utf-8") ? "text/plain;charset=utf-8" : "text/plain");
        mime.setData("text/plain;charset=utf-8", utf8);
        mime.setData("text/plain", utf8);
    }
    setHostSelection(mime, primaryOf(mime));
}

void NativeHost::appClipboardGone() {
    if (m_hostOwnsSelection || appSelection.source || m_quitting)
        return;
    m_exported.clear();
    pullHostClipboard();
}

void NativeHost::setHostSelection(const QMimeData &mime, const QByteArray &primary) {
    if (mime.formats().isEmpty())
        return;
    // An app's own copy, come back from the desktop: that app's selection
    // (with all its formats) stays what the apps paste. Also an earlier copy
    // whose echo comes late, after the app copied again.
    if (const qsizetype i = m_exported.indexOf(primary); i >= 0) {
        m_exported.remove(0, i);  // older ones have been seen
        return;
    }
    m_exported.clear();
    m_lastFromHost = primary;
    m_hostSelection.clear();
    for (const QString &f : mime.formats())
        m_hostSelection.append({f, mime.data(f)});
    m_hostOwnsSelection = true;
    if (wl_resource *source = appSelection.source) {
        appSelection.set(nullptr);
        wl_data_source_send_cancelled(source);
        wl_client_flush(wl_resource_get_client(source));
    }
    offerHostSelection();
}

// Gives the focused app the desktop's clipboard, as wl_data_device.selection
// with an offer of Chathub's own.
void NativeHost::offerHostSelection() {
    QWaylandSeat *seat = m_compositor ? m_compositor->defaultSeat() : nullptr;
    QWaylandSurface *focus = seat ? seat->keyboardFocus() : nullptr;
    if (!focus || !focus->client() || m_hostSelection.isEmpty())
        return;
    wl_client *client = focus->client()->client();
    for (wl_resource *device : dataDevices(client)) {
        wl_resource *offer = wl_resource_create(client, &wl_data_offer_interface, wl_resource_get_version(device), 0);
        if (!offer) {
            wl_client_post_no_memory(client);
            return;
        }
        wl_resource_set_implementation(offer, &hostOfferImpl, new HostOffer{m_hostSelection}, [](wl_resource *r) {
            delete static_cast<HostOffer *>(wl_resource_get_user_data(r));
        });
        wl_data_device_send_data_offer(device, offer);
        for (const auto &[format, data] : std::as_const(m_hostSelection))
            wl_data_offer_send_offer(offer, format.toUtf8().constData());
        wl_data_device_send_selection(device, offer);
    }
    wl_client_flush(client);
}

bool NativeHost::appSetsSelection(wl_client *client, wl_resource *source) {
    if (source) {
        // An app copied: its clipboard is the one the apps get again, from
        // this moment, before Qt has read it.
        m_hostOwnsSelection = false;
        appCopied(source);
        return true;
    }
    // An app clearing the clipboard. Chromium does that whenever its copy
    // is cancelled, also when another app's copy replaced it; Qt does not
    // check who owns the clipboard and would cancel that other app's copy
    // (and, with the desktop's clipboard offered, send the focused app an
    // empty one). Only the app that copied last may clear it.
    return appSelection.source && wl_resource_get_client(appSelection.source) == client;
}

// ---- wl_data_device.set_selection ----
//
// Qt's handler is wrapped (see appSetsSelection): the data devices get a copy
// of Qt's implementation with set_selection replaced, and Qt's generated code,
// which recognizes its resources by their implementation, is told they are
// still its own.

namespace {

// (struct: wl_data_device_interface alone is the wl_interface.)
const struct wl_data_device_interface *qtDataDevice = nullptr;
struct wl_data_device_interface hubDataDevice;

void hubSetSelection(wl_client *client, wl_resource *device, wl_resource *source, uint32_t serial) {
    if (HubCompositor::host && !HubCompositor::host->appSetsSelection(client, source))
        return;
    qtDataDevice->set_selection(client, device, source, serial);
}

// ---- zwp_text_input_v3.commit ----
//
// Chromium (Slack) sends its next text-input state (the text around the
// cursor) only once the compositor has answered its last commit with done.
// Qt counts the commits but answers none, so Chromium's idea of the text
// stayed one step behind, and it dropped the input method's "delete the
// letter before the cursor" as out of range: Unikey's "ee" gave "eê", not
// "ê". Each commit now gets its done (with the preedit again: done would
// clear it otherwise).

using Request = void (*)();
const Request *qtTextInputV3 = nullptr;  // Qt's table of request handlers
Request hubTextInputV3[32];
constexpr size_t textInputV3Commit = 7;  // (destroy, enable, disable, ..., commit)
bool textInputV3Wrapped = false;

constexpr uint32_t textInputV3PreeditEvent = 2;
constexpr uint32_t textInputV3DoneEvent = 5;

// The preedit Qt last sent (it re-sends one only when it changes), and to whom.
QString textInputV3Preedit;
wl_client *textInputV3PreeditClient = nullptr;

struct TextInputV3Commits {
    wl_listener gone;
    uint32_t count = 0;  // as Qt counts them: done's serial
};
QHash<wl_resource *, TextInputV3Commits *> textInputV3Commits;

void hubTextInputV3Commit(wl_client *client, wl_resource *resource) {
    reinterpret_cast<void (*)(wl_client *, wl_resource *)>(qtTextInputV3[textInputV3Commit])(client, resource);
    TextInputV3Commits *c = textInputV3Commits.value(resource);
    if (!c) {
        c = new TextInputV3Commits;
        c->gone.notify = [](wl_listener *, void *data) {
            delete textInputV3Commits.take(static_cast<wl_resource *>(data));
        };
        wl_resource_add_destroy_listener(resource, &c->gone);
        textInputV3Commits.insert(resource, c);
    }
    c->count = c->count < UINT_MAX ? c->count + 1 : 0;
    if (client == textInputV3PreeditClient && !textInputV3Preedit.isEmpty()) {
        const QByteArray text = textInputV3Preedit.toUtf8();
        wl_resource_post_event(resource, textInputV3PreeditEvent, text.constData(), int(text.size()), int(text.size()));
    }
    wl_resource_post_event(resource, textInputV3DoneEvent, c->count);
}

// The first zwp_text_input_v3 resource: copy Qt's table, its size from the
// symbol (the protocol's newer versions add requests after commit).
void wrapTextInputV3(const void *implementation) {
    qtTextInputV3 = static_cast<const Request *>(implementation);
    Dl_info info;
    void *entry = nullptr;
    size_t count = 0;
    if (dladdr1(implementation, &info, &entry, RTLD_DL_SYMENT) && entry)
        count = static_cast<const ElfW(Sym) *>(entry)->st_size / sizeof(Request);
    if (count <= textInputV3Commit || count > std::size(hubTextInputV3)) {
        qWarning("Chathub: text-input v3 left as Qt has it (%zu requests)", count);
        return;
    }
    std::copy_n(qtTextInputV3, count, hubTextInputV3);
    hubTextInputV3[textInputV3Commit] = reinterpret_cast<Request>(hubTextInputV3Commit);
    textInputV3Wrapped = true;
}

// Qt's own implementation table, as handed to libwayland, and the copy used instead.
const void *replacement(const void *implementation) {
    if (qtDataDevice && implementation == qtDataDevice)
        return &hubDataDevice;
    if (textInputV3Wrapped && implementation == qtTextInputV3)
        return hubTextInputV3;
    return implementation;
}

}  // namespace

void HubSurfaceItem::rememberPreedit(const QInputMethodEvent *e) {
    QWaylandSurface *s = surface();
    textInputV3Preedit = e->preeditString();
    textInputV3PreeditClient = s && s->client() ? s->client()->client() : nullptr;
}

extern "C" void wl_resource_set_implementation(wl_resource *resource, const void *implementation, void *data,
                                               wl_resource_destroy_func_t destroy) {
    using Set = void (*)(wl_resource *, const void *, void *, wl_resource_destroy_func_t);
    static const auto real = reinterpret_cast<Set>(dlsym(RTLD_NEXT, "wl_resource_set_implementation"));
    if (implementation && !qtDataDevice && !qstrcmp(wl_resource_get_class(resource), "wl_data_device")) {
        qtDataDevice = static_cast<const struct wl_data_device_interface *>(implementation);
        hubDataDevice = *qtDataDevice;
        hubDataDevice.set_selection = hubSetSelection;
    }
    if (implementation && !qtTextInputV3 && !qstrcmp(wl_resource_get_class(resource), "zwp_text_input_v3"))
        wrapTextInputV3(implementation);
    real(resource, replacement(implementation), data, destroy);
}

extern "C" int wl_resource_instance_of(wl_resource *resource, const wl_interface *interface, const void *implementation) {
    using InstanceOf = int (*)(wl_resource *, const wl_interface *, const void *);
    static const auto real = reinterpret_cast<InstanceOf>(dlsym(RTLD_NEXT, "wl_resource_instance_of"));
    return real(resource, interface, replacement(implementation));
}

void HubCompositor::retainedSelectionReceived(QMimeData *mime) {
    if (host)
        host->selectionFromClient(mime);
}

// ---- pointer frames ----
//
// Qt's compositor offers wl_seat version 4, whose pointer has no frame event.
// Chromium (Electron: Slack, Zalo) collects a pointer's axis events until a
// frame and so never scrolled. Chathub offers version 5 instead (below) and
// sends the frames, and the wheel events with their source and notches.

extern "C" struct wl_global *wl_global_create(struct wl_display *display, const struct wl_interface *interface,
                                              int version, void *data, wl_global_bind_func_t bind) {
    using Create = wl_global *(*)(wl_display *, const wl_interface *, int, void *, wl_global_bind_func_t);
    static const auto real = reinterpret_cast<Create>(dlsym(RTLD_NEXT, "wl_global_create"));
    if (!qstrcmp(interface->name, "wl_seat") && version < WL_POINTER_FRAME_SINCE_VERSION
        && interface->version >= WL_POINTER_FRAME_SINCE_VERSION)
        version = WL_POINTER_FRAME_SINCE_VERSION;
    return real(display, interface, version, data, bind);
}

namespace {

// The client's wl_pointer resources that know frames.
QList<wl_resource *> framePointers(wl_client *client) {
    QList<wl_resource *> out;
    if (!client)
        return out;
    wl_client_for_each_resource(
        client,
        [](wl_resource *r, void *data) {
            if (!qstrcmp(wl_resource_get_class(r), "wl_pointer") && wl_resource_get_version(r) >= WL_POINTER_FRAME_SINCE_VERSION)
                static_cast<QList<wl_resource *> *>(data)->append(r);
            return WL_ITERATOR_CONTINUE;
        },
        &out);
    return out;
}

wl_client *focusClient(QWaylandSeat *seat) {
    QWaylandView *view = seat ? seat->mouseFocus() : nullptr;
    return view && view->surface() && view->surface()->client() ? view->surface()->client()->client() : nullptr;
}

// Runs a pointer event through Qt, then ends it with a frame for the client
// that had the pointer and the one that has it now (enter and leave).
template <typename F>
void inFrame(QWaylandSeat *seat, F send) {
    wl_client *before = focusClient(seat);
    send();
    wl_client *after = focusClient(seat);
    for (wl_client *client : {before, after != before ? after : nullptr})
        for (wl_resource *r : framePointers(client))
            wl_pointer_send_frame(r);
}

}  // namespace

// ---- surface item ----

HubSurfaceItem::HubSurfaceItem() {
    setAcceptHoverEvents(true);
    setAcceptedMouseButtons(Qt::AllButtons);
    connect(TextInputV1::notifier(), &TextInputV1::activeChanged, this, &HubSurfaceItem::textInputChanged);
    connect(this, &QWaylandQuickItem::surfaceChanged, this, [this] { textInputChanged(surface()); });
}

// ---- text-input v3 (Slack) ----

void NativeHost::watchTextInputV3() {
    if (m_textInputV3 || !m_compositor || !m_compositor->defaultSeat())
        return;
    // (The class is not exported by QtWaylandCompositor: found by name,
    // connected by signature.)
    for (QWaylandCompositorExtension *e : m_compositor->defaultSeat()->extensions()) {
        if (!e || qstrcmp(e->metaObject()->className(), "QWaylandTextInputV3") != 0)
            continue;
        m_textInputV3 = e;
        connect(e, SIGNAL(surfaceEnabled(QWaylandSurface *)), this, SLOT(textInputV3Enabled(QWaylandSurface *)));
        connect(e, SIGNAL(surfaceDisabled(QWaylandSurface *)), this, SLOT(textInputV3Disabled(QWaylandSurface *)));
        connect(e, SIGNAL(updateInputMethod(Qt::InputMethodQueries)), this, SLOT(textInputV3Update(Qt::InputMethodQueries)));
        return;
    }
}

void NativeHost::textInputV3Enabled(QWaylandSurface *surface) {
    // ("enabled" is a property; its setter is not exported.) Setting it makes
    // the surface's item accept the input method.
    if (surface && surface->inputMethodControl())
        surface->inputMethodControl()->setProperty("enabled", true);
}

void NativeHost::textInputV3Disabled(QWaylandSurface *surface) {
    if (surface && surface->inputMethodControl())
        surface->inputMethodControl()->setProperty("enabled", false);
}

void NativeHost::textInputV3Update(Qt::InputMethodQueries queries) {
    // The app's text, cursor or field moved: the input method asks again.
    QGuiApplication::inputMethod()->update(queries);
}

void HubSurfaceItem::takeFocus(QWaylandSeat *device) {
    // Before Qt sends the app text-input enter, which it answers with enable.
    if (HubCompositor::host)
        HubCompositor::host->watchTextInputV3();
    // (Qt drops the preedit when the focus moves.)
    const QInputMethodEvent none;
    rememberPreedit(&none);
    QWaylandQuickShellSurfaceItem::takeFocus(device);
}

// ---- input method for text-input v1 apps (see textinputv1.h) ----

void HubSurfaceItem::textInputChanged(QWaylandSurface *s) {
    if (!s || s != surface())
        return;
    const bool v1 = TextInputV1::activeOn(s);
    // (enabled() is not exported; the property is.)
    setFlag(ItemAcceptsInputMethod, v1 || s->inputMethodControl()->property("enabled").toBool());
    if (hasActiveFocus())
        QGuiApplication::inputMethod()->update(Qt::ImQueryAll);
}

// A key that comes without its scan code (an input method can pass keys on
// that way): Qt would hand it to an app with text-input as typed text, not
// as a key, so Enter or Backspace would do nothing. Look the code up again.
void HubSurfaceItem::keyPressEvent(QKeyEvent *e) {
    QWaylandSeat *seat = compositor() ? compositor()->defaultSeat() : nullptr;
    const uint code = e->nativeScanCode() == 0 && seat && seat->keyboard() ? seat->keyboard()->keyToScanCode(e->key()) : 0;
    if (!code)
        return QWaylandQuickShellSurfaceItem::keyPressEvent(e);
    QKeyEvent copy(e->type(), e->key(), e->modifiers(), code, e->nativeVirtualKey(), e->nativeModifiers(), e->text(),
                   e->isAutoRepeat(), e->count());
    QWaylandQuickShellSurfaceItem::keyPressEvent(&copy);
    e->setAccepted(copy.isAccepted());
}

void HubSurfaceItem::keyReleaseEvent(QKeyEvent *e) {
    QWaylandSeat *seat = compositor() ? compositor()->defaultSeat() : nullptr;
    const uint code = e->nativeScanCode() == 0 && seat && seat->keyboard() ? seat->keyboard()->keyToScanCode(e->key()) : 0;
    if (!code)
        return QWaylandQuickShellSurfaceItem::keyReleaseEvent(e);
    QKeyEvent copy(e->type(), e->key(), e->modifiers(), code, e->nativeVirtualKey(), e->nativeModifiers(), e->text(),
                   e->isAutoRepeat(), e->count());
    QWaylandQuickShellSurfaceItem::keyReleaseEvent(&copy);
    e->setAccepted(copy.isAccepted());
}

void HubSurfaceItem::inputMethodEvent(QInputMethodEvent *e) {
    if (TextInputV1::apply(surface(), e))
        return e->accept();
    rememberPreedit(e);
    QWaylandQuickShellSurfaceItem::inputMethodEvent(e);
}

QVariant HubSurfaceItem::inputMethodQuery(Qt::InputMethodQuery q) const {
    QWaylandSurface *s = surface();
    const QSize size = s ? s->destinationSize() : QSize();
    const qreal sx = size.width() > 0 ? width() / size.width() : 1;
    const qreal sy = size.height() > 0 ? height() / size.height() : 1;
    if (s && TextInputV1::activeOn(s)) {
        const QVariant v = TextInputV1::query(s, q, sx, sy);
        if (v.isValid())
            return v;
    }
    // Qt's text-input v2/v3 give the app's caret in surface units, which
    // are not the item's when the apps' scale is not the window's (Chathub
    // on a monitor with a smaller scale): the IME's popup would open at a
    // fraction of the caret's position.
    QVariant v = QWaylandQuickShellSurfaceItem::inputMethodQuery(q);
    if ((q == Qt::ImCursorRectangle || q == Qt::ImAnchorRectangle) && v.isValid()) {
        const QRectF r = v.toRectF();
        v = QRectF(r.x() * sx, r.y() * sy, r.width() * sx, r.height() * sy);
    }
    return v;
}

void HubSurfaceItem::rescale() {
    // (updateSize is a private slot of QWaylandQuickItem.)
    std::function<void(QQuickItem *)> resize = [&](QQuickItem *item) {
        if (qobject_cast<QWaylandQuickItem *>(item))
            QMetaObject::invokeMethod(item, "updateSize");
        for (QQuickItem *child : item->childItems())
            resize(child);
    };
    resize(this);
}

QPointF HubSurfaceItem::toSurface(const QPointF &p) const {
    if (!surface() || surface()->destinationSize().isEmpty() || width() <= 0 || height() <= 0)
        return p;
    return QPointF(p.x() * surface()->destinationSize().width() / width(),
                   p.y() * surface()->destinationSize().height() / height());
}

bool HubSurfaceItem::live() const {
    return surface() && inputEventsEnabled();
}

void HubSurfaceItem::moveTo(const QPointF &itemPos, const QPointF &scenePos) {
    QWaylandSeat *seat = compositor()->defaultSeat();
    inFrame(seat, [&] { seat->sendMouseMoveEvent(view(), toSurface(itemPos), scenePos); });
}

void HubSurfaceItem::hoverEnterEvent(QHoverEvent *e) {
    if (!live())
        return e->ignore();
    moveTo(e->position(), e->scenePosition());
}

void HubSurfaceItem::hoverMoveEvent(QHoverEvent *e) {
    if (!live())
        return e->ignore();
    moveTo(e->position(), e->scenePosition());
}

// Qt's own handler sends the leave; a frame must follow it, or Qt clients
// (Telegram) hold the leave back until the pointer comes back.
void HubSurfaceItem::hoverLeaveEvent(QHoverEvent *e) {
    QWaylandSeat *seat = compositor() ? compositor()->defaultSeat() : nullptr;
    if (!seat)
        return QWaylandQuickShellSurfaceItem::hoverLeaveEvent(e);
    inFrame(seat, [&] { QWaylandQuickShellSurfaceItem::hoverLeaveEvent(e); });
}

void HubSurfaceItem::mouseMoveEvent(QMouseEvent *e) {
    if (!live())
        return e->ignore();
    moveTo(e->position(), e->scenePosition());
}

void HubSurfaceItem::mousePressEvent(QMouseEvent *e) {
    if (!live())
        return e->ignore();
    if (focusOnClick())
        takeFocus(compositor()->defaultSeat());
    forceActiveFocus();
    moveTo(e->position(), e->scenePosition());
    QWaylandSeat *seat = compositor()->defaultSeat();
    inFrame(seat, [&] { seat->sendMousePressEvent(e->button()); });
    e->accept();
}

void HubSurfaceItem::mouseReleaseEvent(QMouseEvent *e) {
    if (!live())
        return e->ignore();
    QWaylandSeat *seat = compositor()->defaultSeat();
    inFrame(seat, [&] { seat->sendMouseReleaseEvent(e->button()); });
    e->accept();
}

void HubSurfaceItem::wheelEvent(QWheelEvent *e) {
    if (!live())
        return e->ignore();
    QWaylandSeat *seat = compositor()->defaultSeat();
    moveTo(e->position(), e->scenePosition());
    const QList<wl_resource *> pointers = framePointers(focusClient(seat));
    if (pointers.isEmpty()) {  // an old client: Qt's own axis events
        if (e->angleDelta().y())
            seat->sendMouseWheelEvent(Qt::Vertical, e->angleDelta().y());
        if (e->angleDelta().x())
            seat->sendMouseWheelEvent(Qt::Horizontal, e->angleDelta().x());
        return e->accept();
    }
    // A touchpad scrolls in phases (begin, pixels, end), a wheel in notches of
    // 120. The pixels are the window's: mapped into this item (inside the
    // scaled app layer), then into the surface. Wayland counts down and right
    // as positive, Qt up and left.
    const bool finger = e->phase() != Qt::NoScrollPhase;
    if (finger && e->phase() == Qt::ScrollBegin && e->pixelDelta().isNull())
        return e->accept();  // the first pixels start the scroll
    const QPointF local = mapFromScene(QPointF(e->pixelDelta())) - mapFromScene(QPointF(0, 0));
    const QPointF pixels = toSurface(local) - toSurface(QPointF(0, 0));
    const quint32 time = quint32(e->timestamp());
    for (wl_resource *r : pointers) {
        wl_pointer_send_axis_source(r, finger ? WL_POINTER_AXIS_SOURCE_FINGER : WL_POINTER_AXIS_SOURCE_WHEEL);
        for (const auto axis : {WL_POINTER_AXIS_VERTICAL_SCROLL, WL_POINTER_AXIS_HORIZONTAL_SCROLL}) {
            const bool vertical = axis == WL_POINTER_AXIS_VERTICAL_SCROLL;
            const int notches = vertical ? e->angleDelta().y() : e->angleDelta().x();
            const qreal px = vertical ? pixels.y() : pixels.x();
            if (finger && px != 0) {
                wl_pointer_send_axis(r, time, axis, wl_fixed_from_double(-px));
            } else if (!finger && notches != 0) {
                // 15 per notch, as libinput reports a wheel click.
                if (notches / 120 != 0)
                    wl_pointer_send_axis_discrete(r, axis, -notches / 120);
                wl_pointer_send_axis(r, time, axis, wl_fixed_from_double(-notches / 8.0));
            }
            if (finger && e->phase() == Qt::ScrollEnd)
                wl_pointer_send_axis_stop(r, time, axis);
        }
        wl_pointer_send_frame(r);
    }
    e->accept();
}
