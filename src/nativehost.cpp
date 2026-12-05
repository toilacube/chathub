#include "nativehost.h"

#include "services.h"
#include "textinputv1.h"

#include <QCoreApplication>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QGuiApplication>
#include <QHoverEvent>
#include <QInputMethod>
#include <QInputMethodEvent>
#include <QWaylandInputMethodControl>
#include <QQuickWindow>
#include <QStandardPaths>
#include <QTimer>
#include <QWaylandSeat>
#include <QWaylandSurface>
#include <QWaylandView>

#include <algorithm>
#include <dlfcn.h>
#include <signal.h>
#include <wayland-server-core.h>
#include <wayland-server-protocol.h>

NativeHost *HubCompositor::host = nullptr;

namespace {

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

void NativeHost::attach(QObject *compositor, QObject *window) {
    m_compositor = qobject_cast<QWaylandCompositor *>(compositor);
    m_window = qobject_cast<QQuickWindow *>(window);
    TextInputV1::install(m_compositor);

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
        if (!m_ignoreHostChange)
            pullHostClipboard();
        m_ignoreHostChange = false;
    });
    m_clipboardWatch.start();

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

void NativeHost::selectionFromClient(QMimeData *mime) {
    if (!mime)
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
    // Giving the apps the desktop's clipboard comes back here as a client
    // selection; sending it to the desktop again would loop.
    if (m_pulling || data == m_lastFromHost)
        return;
    m_ignoreHostChange = true;
    auto *p = new QProcess(this);
    connect(p, &QProcess::finished, p, &QObject::deleteLater);
    p->start("wl-copy", {"--type", type});
    p->write(data);
    p->closeWriteChannel();
}

void NativeHost::pullHostClipboard() {
    if (!m_compositor)
        return;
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
    if (!image.isEmpty()) {
        mime.setData(image, read(image));
        m_lastFromHost = mime.data(image);
    }
    if (types.contains("text/uri-list"))
        mime.setData("text/uri-list", read("text/uri-list"));
    if (text) {
        const QByteArray utf8 = read(types.contains("text/plain;charset=utf-8") ? "text/plain;charset=utf-8" : "text/plain");
        mime.setData("text/plain;charset=utf-8", utf8);
        mime.setData("text/plain", utf8);
        if (image.isEmpty())
            m_lastFromHost = utf8;
    }
    if (mime.formats().isEmpty())
        return;
    m_pulling = true;
    m_compositor->overrideSelection(&mime);
    m_pulling = false;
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

void HubSurfaceItem::inputMethodEvent(QInputMethodEvent *e) {
    if (TextInputV1::apply(surface(), e))
        return e->accept();
    QWaylandQuickShellSurfaceItem::inputMethodEvent(e);
}

QVariant HubSurfaceItem::inputMethodQuery(Qt::InputMethodQuery q) const {
    QWaylandSurface *s = surface();
    if (s && TextInputV1::activeOn(s)) {
        const QSize size = s->destinationSize();
        const qreal sx = size.width() > 0 ? width() / size.width() : 1;
        const qreal sy = size.height() > 0 ? height() / size.height() : 1;
        const QVariant v = TextInputV1::query(s, q, sx, sy);
        if (v.isValid())
            return v;
    }
    return QWaylandQuickShellSurfaceItem::inputMethodQuery(q);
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
