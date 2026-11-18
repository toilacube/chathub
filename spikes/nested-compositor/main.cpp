// Spike: can Chatdock host real desktop apps (Telegram Desktop, Slack) in a
// nested Wayland compositor? The QML side is the compositor; this file adds a
// control socket ($XDG_RUNTIME_DIR/ncspike.sock) so tests can drive it without
// focusing the window on the host, plus clipboard bridging and app launching.
#include <QGuiApplication>
#include <QQmlApplicationEngine>
#include <QQmlContext>
#include <QQmlExpression>
#include <QQmlEngine>
#include <QQuickWindow>
#include <QQuickItem>
#include <QLocalServer>
#include <QLocalSocket>
#include <QProcess>
#include <QMimeData>
#include <QFile>
#include <QDir>
#include <QTimer>
#include <QInputMethodEvent>
#include <QKeyEvent>
#include <QWaylandCompositor>
#include <QWaylandQuickCompositor>
#include <QWaylandQuickShellSurfaceItem>
#include <QHoverEvent>
#include <QWheelEvent>
#include <QtQml/qqml.h>
#include <QWaylandSeat>
#include <QWaylandKeyboard>
#include <QWaylandQuickItem>
#include <QWaylandSurface>
#include <QWaylandClient>
#include <QWaylandView>
#include <QWaylandBufferRef>
#include <QWaylandViewporter>
#include <qpa/qwindowsysteminterface.h>
#include <qpa/qplatformintegration.h>
#include <qpa/qplatforminputcontext.h>
#include <private/qguiapplication_p.h>

struct Key { quint32 evdev; quint32 keysym; Qt::Key qtKey; bool shift; QString text; };

static bool keyFor(const QString &name, Key *k)
{
    static const QHash<QString, Key> named = {
        {"Return", {28, 0xff0d, Qt::Key_Return, false, "\r"}},
        {"BackSpace", {14, 0xff08, Qt::Key_Backspace, false, "\b"}},
        {"Tab", {15, 0xff09, Qt::Key_Tab, false, "\t"}},
        {"Escape", {1, 0xff1b, Qt::Key_Escape, false, "\x1b"}},
        {"Shift_L", {42, 0xffe1, Qt::Key_Shift, false, {}}},
        {"Control_L", {29, 0xffe3, Qt::Key_Control, false, {}}},
        {"Down", {108, 0xff54, Qt::Key_Down, false, {}}},
        {"Up", {103, 0xff52, Qt::Key_Up, false, {}}},
        {"Henkan", {92, 0xff23, Qt::Key_Henkan, false, {}}},
        {"Muhenkan", {94, 0xff22, Qt::Key_Muhenkan, false, {}}},
    };
    if (named.contains(name)) { *k = named[name]; return true; }
    if (name.size() != 1) return false;
    const QChar c = name[0];
    static const char *letters = "qwertyuiopasdfghjklzxcvbnm";
    static const quint32 letterCodes[] = {16,17,18,19,20,21,22,23,24,25,30,31,32,33,34,35,36,37,38,44,45,46,47,48,49,50};
    const char lc = c.toLower().toLatin1();
    if (const char *p = lc ? strchr(letters, lc) : nullptr) {
        const bool up = c.isUpper();
        *k = {letterCodes[p - letters], quint32(c.unicode()), Qt::Key(Qt::Key_A + (lc - 'a')), up, QString(c)};
        return true;
    }
    if (c.isDigit()) {
        const int d = c.digitValue();
        *k = {quint32(d == 0 ? 11 : d + 1), quint32(c.unicode()), Qt::Key(Qt::Key_0 + d), false, QString(c)};
        return true;
    }
    const QHash<QChar, Key> punct = {
        {' ', {57, 0x20, Qt::Key_Space, false, " "}}, {'.', {52, '.', Qt::Key_Period, false, "."}},
        {'@', {3, '@', Qt::Key_At, true, "@"}}, {'-', {12, '-', Qt::Key_Minus, false, "-"}},
        {':', {39, ':', Qt::Key_Colon, true, ":"}}, {'/', {53, '/', Qt::Key_Slash, false, "/"}},
    };
    if (punct.contains(c)) { *k = punct[c]; return true; }
    return false;
}

class Spike : public QObject
{
    Q_OBJECT
    Q_PROPERTY(QString socketName READ socketName CONSTANT)
public:
    QString socketName() const { return QStringLiteral("ncspike-0"); }

    Q_INVOKABLE void attach(QObject *comp, QObject *win)
    {
        m_comp = qobject_cast<QWaylandCompositor *>(comp);
        m_win = qobject_cast<QQuickWindow *>(win);
        // (no QWaylandViewporter here: Qt 6.12 already advertises wp_viewporter)
        const QString path = QDir(qEnvironmentVariable("XDG_RUNTIME_DIR")).filePath("ncspike.sock");
        QLocalServer::removeServer(path);
        m_server.listen(path);
        connect(&m_server, &QLocalServer::newConnection, this, [this] {
            QLocalSocket *s = m_server.nextPendingConnection();
            connect(s, &QLocalSocket::readyRead, this, [this, s] {
                while (s->canReadLine()) {
                    const QString line = QString::fromUtf8(s->readLine()).trimmed();
                    s->write(command(line).toUtf8() + "\n.\n");
                    s->flush();
                }
            });
            connect(s, &QLocalSocket::disconnected, s, &QObject::deleteLater);
        });
        // host clipboard -> nested clients (wl-paste uses data-control, so it
        // works while our window is unfocused)
        m_watch.setProgram("wl-paste");
        m_watch.setArguments({"--watch", "echo", "changed"});
        connect(&m_watch, &QProcess::readyReadStandardOutput, this, [this] {
            m_watch.readAllStandardOutput();
            if (!m_ignoreHostChange) pullHostClipboard();
            m_ignoreHostChange = false;
        });
        m_watch.start();
        qInfo() << "spike ready on" << socketName() << "control" << path;
    }

    Q_INVOKABLE QString appForClient(qint64 pid)
    {
        for (qint64 p = pid; p > 1;) {
            for (auto it = m_procs.cbegin(); it != m_procs.cend(); ++it)
                if (it.value()->processId() == p) return it.key();
            QFile f(QString("/proc/%1/stat").arg(p));
            if (!f.open(QIODevice::ReadOnly)) break;
            const QString stat = QString::fromLatin1(f.readAll());
            p = stat.mid(stat.lastIndexOf(')') + 2).split(' ').value(1).toLongLong();
        }
        return QStringLiteral("other");
    }

    // A nested client set the clipboard: hand it to the host clipboard.
    Q_INVOKABLE void selectionFromClient(QMimeData *mime)
    {
        if (!mime) return;
        qInfo() << "client selection formats" << mime->formats();
        QString type;
        QByteArray data;
        for (const QString &f : mime->formats())
            if (f.startsWith("image/")) { type = f; data = mime->data(f); break; }
        if (type.isEmpty() && mime->hasText()) { type = "text/plain;charset=utf-8"; data = mime->text().toUtf8(); }
        if (type.isEmpty()) return;
        // overrideSelection() (host -> nested) comes back here as a "client"
        // selection; do not echo the host's own data back to it (feedback loop)
        if (m_pulling || data == m_lastFromHost) { m_log << "skip echo of host clipboard"; return; }
        m_ignoreHostChange = true;
        auto *p = new QProcess(this);
        p->start("wl-copy", {"--type", type});
        p->write(data);
        p->closeWriteChannel();
        connect(p, &QProcess::finished, p, &QObject::deleteLater);
        m_log << QString("to-host %1 %2 bytes").arg(type).arg(data.size());
    }

private:
    void pullHostClipboard()
    {
        QProcess list;
        list.start("wl-paste", {"--list-types"});
        list.waitForFinished(2000);
        const QStringList types = QString::fromUtf8(list.readAllStandardOutput()).split('\n', Qt::SkipEmptyParts);
        auto *mime = new QMimeData;
        for (const QString &t : types) {
            if (!(t.startsWith("text/") || t.startsWith("image/") || t == "UTF8_STRING" || t == "STRING")) continue;
            QProcess get;
            get.start("wl-paste", {"--no-newline", "--type", t});
            get.waitForFinished(3000);
            mime->setData(t, get.readAllStandardOutput());
        }
        for (const QString &f : mime->formats())
            if (f.startsWith("image/")) { m_lastFromHost = mime->data(f); break; }
        if (!mime->formats().isEmpty() && !mime->formats().first().startsWith("image/") && mime->hasText())
            m_lastFromHost = mime->text().toUtf8();
        m_pulling = true;
        m_comp->overrideSelection(mime);
        m_pulling = false;
        m_log << QString("from-host %1").arg(types.join(','));
        delete mime;
    }

    bool m_pulling = false;
    QByteArray m_lastFromHost;
    QQuickItem *focusItem() const { return m_win ? m_win->activeFocusItem() : nullptr; }

    void collect(QQuickItem *it, QList<QWaylandQuickItem *> *out) const
    {
        if (auto *w = qobject_cast<QWaylandQuickItem *>(it)) out->append(w);
        for (QQuickItem *c : it->childItems()) collect(c, out);
    }

    void seatKey(const Key &k)
    {
        QWaylandKeyboard *kb = m_comp->defaultSeat()->keyboard();
        if (k.shift) kb->sendKeyPressEvent(42 + 8);
        kb->sendKeyPressEvent(k.evdev + 8);
        kb->sendKeyReleaseEvent(k.evdev + 8);
        if (k.shift) kb->sendKeyReleaseEvent(42 + 8);
    }

    // Deliver a key the way Qt's Wayland QPA does: the platform input context
    // (fcitx5 over DBus here) gets it first, and only unfiltered keys go on.
    void hostKeyEvent(QEvent::Type type, const Key &k, Qt::KeyboardModifiers mods, quint32 nmods)
    {
        const QString text = type == QEvent::KeyPress ? k.text : k.text;
        QPlatformInputContext *ic = QGuiApplicationPrivate::platformIntegration()->inputContext();
        QKeyEvent ev(type, k.qtKey, mods, k.evdev + 8, k.keysym, nmods, text);
        if (ic && ic->filterEvent(&ev)) return;
        QWindowSystemInterface::handleExtendedKeyEvent(
            m_win, type, k.qtKey, mods, k.evdev + 8, k.keysym, nmods, text);
        QWindowSystemInterface::flushWindowSystemEvents();
    }
    void hostKey(const Key &k)
    {
        Key shift; keyFor("Shift_L", &shift);
        Qt::KeyboardModifiers mods = k.shift ? Qt::ShiftModifier : Qt::NoModifier;
        if (k.shift) hostKeyEvent(QEvent::KeyPress, shift, Qt::NoModifier, 0);
        hostKeyEvent(QEvent::KeyPress, k, mods, k.shift ? 1 : 0);
        hostKeyEvent(QEvent::KeyRelease, k, mods, k.shift ? 1 : 0);
        if (k.shift) hostKeyEvent(QEvent::KeyRelease, shift, Qt::ShiftModifier, 1);
    }

    QString command(const QString &line)
    {
        const QString cmd = line.section(' ', 0, 0);
        const QString rest = line.section(' ', 1);
        const QStringList a = rest.split(' ', Qt::SkipEmptyParts);
        if (cmd == "launch") return launch(a.value(0), a.mid(1));
        if (cmd == "show") { QMetaObject::invokeMethod(m_comp, "show", Q_ARG(QVariant, a.value(0))); return "ok"; }
        if (cmd == "configure") { QMetaObject::invokeMethod(m_comp, "configureAll"); return "ok"; }
        if (cmd == "eval") { // run a JS expression in the compositor's QML context
            QQmlExpression e(qmlContext(m_comp), m_comp, rest);
            const QVariant v = e.evaluate();
            return e.hasError() ? e.error().toString() : v.toString();
        }
        if (cmd == "grab") { m_win->grabWindow().save(a.value(0)); return "saved " + a.value(0); }
        if (cmd == "resize") { m_win->resize(a.value(0).toInt(), a.value(1).toInt()); return "ok"; }
        if (cmd == "focuswin") { // pretend (inside this process only) that our window is focused
            QWindowSystemInterface::handleFocusWindowChanged<QWindowSystemInterface::SynchronousDelivery>(a.value(0) == "off" ? nullptr : m_win, Qt::ActiveWindowFocusReason);
            return QString("focusWindow=%1 focusObject=%2").arg(QGuiApplication::focusWindow() != nullptr)
                .arg(QGuiApplication::focusObject() ? QGuiApplication::focusObject()->metaObject()->className() : "none");
        }
        if (cmd == "keys" || cmd == "hostkeys") {
            int n = 0;
            for (QChar c : rest) {
                Key k;
                if (!keyFor(QString(c), &k)) return QString("no key for %1").arg(c);
                if (cmd == "keys") seatKey(k); else hostKey(k);
                ++n;
                QCoreApplication::processEvents(QEventLoop::AllEvents, 20);
            }
            return QString("sent %1 keys").arg(n);
        }
        if (cmd == "key" || cmd == "hostkey") { // e.g. key ctrl+v, key Return, key Shift_L
            QStringList parts = a.value(0).split('+');
            Key k;
            if (!keyFor(parts.last(), &k)) return "unknown key";
            const bool ctrl = parts.contains("ctrl");
            if (cmd == "key") {
                QWaylandKeyboard *kb = m_comp->defaultSeat()->keyboard();
                if (ctrl) kb->sendKeyPressEvent(29 + 8);
                seatKey(k);
                if (ctrl) kb->sendKeyReleaseEvent(29 + 8);
            } else {
                Key ck; keyFor("Control_L", &ck);
                if (ctrl) hostKeyEvent(QEvent::KeyPress, ck, Qt::NoModifier, 0);
                Qt::KeyboardModifiers m = ctrl ? Qt::ControlModifier : Qt::NoModifier;
                hostKeyEvent(QEvent::KeyPress, k, m, ctrl ? 4 : 0);
                hostKeyEvent(QEvent::KeyRelease, k, m, ctrl ? 4 : 0);
                if (ctrl) hostKeyEvent(QEvent::KeyRelease, ck, Qt::ControlModifier, 4);
            }
            return "ok";
        }
        if (cmd == "click" || cmd == "move") {
            const QPointF p(a.value(0).toDouble(), a.value(1).toDouble());
            const QPointF g = m_win->mapToGlobal(p);
            QWindowSystemInterface::handleMouseEvent<QWindowSystemInterface::SynchronousDelivery>(m_win, p, g, Qt::NoButton, Qt::NoButton, QEvent::MouseMove);
            if (cmd == "click") {
                const Qt::MouseButton b = a.value(2) == "right" ? Qt::RightButton : Qt::LeftButton;
                QWindowSystemInterface::handleMouseEvent<QWindowSystemInterface::SynchronousDelivery>(m_win, p, g, b, b, QEvent::MouseButtonPress);
                QWindowSystemInterface::handleMouseEvent<QWindowSystemInterface::SynchronousDelivery>(m_win, p, g, Qt::NoButton, b, QEvent::MouseButtonRelease);
            }
            return "ok";
        }
        if (cmd == "scroll") {
            const QPointF p(a.value(0).toDouble(), a.value(1).toDouble());
            const int dy = a.value(2).toInt();
            QWindowSystemInterface::handleWheelEvent(m_win, p, m_win->mapToGlobal(p), QPoint(0, dy), QPoint(0, dy));
            QWindowSystemInterface::flushWindowSystemEvents();
            return "ok";
        }
        if (cmd == "im") { // commit text as if the host IME produced it
            QQuickItem *it = focusItem();
            if (!it) return "no focus item";
            QInputMethodEvent ev;
            ev.setCommitString(rest);
            QCoreApplication::sendEvent(it, &ev);
            return QString("committed to %1 acceptsIM=%2").arg(it->objectName()).arg(bool(it->flags() & QQuickItem::ItemAcceptsInputMethod));
        }
        if (cmd == "focusinfo") {
            QQuickItem *it = focusItem();
            QWaylandSeat *seat = m_comp->defaultSeat();
            return QString("activeFocusItem=%1 acceptsIM=%2 seatFocusPid=%3 focusWindow=%4")
                .arg(it ? it->objectName() : "none")
                .arg(it ? bool(it->flags() & QQuickItem::ItemAcceptsInputMethod) : false)
                .arg(seat->keyboardFocus() ? seat->keyboardFocus()->client()->processId() : 0)
                .arg(QGuiApplication::focusWindow() != nullptr);
        }
        if (cmd == "bufinfo") {
            QList<QWaylandQuickItem *> items;
            collect(m_win->contentItem(), &items);
            QStringList out;
            for (QWaylandQuickItem *w : items) {
                if (!w->surface()) continue;
                const QWaylandBufferRef b = w->view()->currentBuffer();
                out << QString("%1 pid=%2 item=%3x%4 buffer=%5x%6 %7 eglFormat=%8 visible=%9")
                    .arg(w->objectName()).arg(w->surface()->client()->processId())
                    .arg(w->width()).arg(w->height()).arg(b.size().width()).arg(b.size().height())
                    .arg(b.isNull() ? "null" : b.isSharedMemory() ? "shm" : "gpu")
                    .arg(int(b.bufferFormatEgl())).arg(w->isVisible());
            }
            return out.join('\n');
        }
        if (cmd == "log") { const QString s = m_log.join('\n'); m_log.clear(); return s; }
        if (cmd == "pullclip") { pullHostClipboard(); return "ok"; }
        if (cmd == "quit") {
            for (QProcess *p : std::as_const(m_procs)) { p->terminate(); p->waitForFinished(3000); p->kill(); }
            m_watch.kill();
            QTimer::singleShot(100, qApp, &QCoreApplication::quit);
            return "bye";
        }
        return "unknown command";
    }

    QString launch(const QString &app, const QStringList &extraEnv = {})
    {
        const QString home = QDir::homePath();
        auto env = QProcessEnvironment::systemEnvironment();
        env.insert("CHATDOCK_HOST_WAYLAND_DISPLAY", env.value("WAYLAND_DISPLAY"));
        env.insert("WAYLAND_DISPLAY", socketName());
        env.remove("DISPLAY");
        env.insert("PATH", QCoreApplication::applicationDirPath() + "/bin:" + env.value("PATH"));
        auto *p = new QProcess(this);
        p->setProcessChannelMode(QProcess::ForwardedChannels);
        if (app == "telegram") {
            env.insert("QT_QPA_PLATFORM", "wayland");
            p->setProgram(home + "/.local/share/telegram/Telegram/Telegram");
            p->setArguments({"-workdir", "/tmp/ncspike-tg", "-noupdate"});
        } else if (app == "slack") {
            p->setProgram(home + "/.local/share/slack-desktop/slack");
            p->setArguments({"--user-data-dir=/tmp/ncspike-slack", "--ozone-platform=wayland",
                             "--enable-wayland-ime", "--wayland-text-input-version=3",
                             "--remote-debugging-port=9333"});
        } else if (app == "probe") {
            env.insert("QT_QPA_PLATFORM", "wayland");
            p->setProgram(QCoreApplication::applicationDirPath() + "/clipprobe/clipprobe");
        } else {
            return "unknown app";
        }
        QDir().mkpath(app == "telegram" ? "/tmp/ncspike-tg" : "/tmp/ncspike-slack");
        for (const QString &kv : extraEnv) env.insert(kv.section('=', 0, 0), kv.section('=', 1));
        p->setProcessEnvironment(env);
        p->start();
        if (!p->waitForStarted()) return "failed to start";
        m_procs.insert(app, p);
        return QString("started %1 pid %2").arg(app).arg(p->processId());
    }

    QWaylandCompositor *m_comp = nullptr;
    QQuickWindow *m_win = nullptr;
    QLocalServer m_server;
    QProcess m_watch;
    bool m_ignoreHostChange = false;
    QMultiHash<QString, QProcess *> m_procs;
    QStringList m_log;
};

static Spike *g_spike = nullptr;

// retainedSelectionReceived is a protected virtual, so subclass the compositor.
class SpikeCompositor : public QWaylandQuickCompositor
{
    Q_OBJECT
    Q_PROPERTY(QQmlListProperty<QObject> data READ data DESIGNABLE false)
    Q_CLASSINFO("DefaultProperty", "data")
public:
    QQmlListProperty<QObject> data() { return QQmlListProperty<QObject>(this, &m_objects); }
private:
    QList<QObject *> m_objects;
protected:
    void retainedSelectionReceived(QMimeData *mime) override { g_spike->selectionFromClient(mime); }
};

// Qt sizes a surface item as buffer pixels / window DPR, and with output
// scale 2 on a 1.25 monitor its own pointer handling sends positions that are
// sometimes in item units (1.6x off: hover enter, moves after a click), so
// this item sends pointer events to the seat itself, in surface coordinates.
class SpikeSurfaceItem : public QWaylandQuickShellSurfaceItem
{
    Q_OBJECT
public:
    SpikeSurfaceItem() { setAcceptHoverEvents(true); setAcceptedMouseButtons(Qt::AllButtons); }
private:
    QPointF toSurface(const QPointF &p) const
    {
        if (!surface() || surface()->destinationSize().isEmpty() || width() <= 0 || height() <= 0) return p;
        return QPointF(p.x() * surface()->destinationSize().width() / width(),
                       p.y() * surface()->destinationSize().height() / height());
    }
    QWaylandSeat *seat() const { return compositor()->defaultSeat(); }
    bool live() const { return surface() && inputEventsEnabled(); }
    void moveTo(const QPointF &itemPos, const QPointF &scenePos)
    {
        seat()->sendMouseMoveEvent(view(), toSurface(itemPos), scenePos);
    }
protected:
    void hoverEnterEvent(QHoverEvent *e) override { if (!live()) return e->ignore(); moveTo(e->position(), e->scenePosition()); }
    void hoverMoveEvent(QHoverEvent *e) override { if (!live()) return e->ignore(); moveTo(e->position(), e->scenePosition()); }
    void mouseMoveEvent(QMouseEvent *e) override { if (!live()) return e->ignore(); moveTo(e->position(), e->scenePosition()); }
    void mousePressEvent(QMouseEvent *e) override
    {
        if (!live()) return e->ignore();
        if (focusOnClick()) takeFocus(seat());
        moveTo(e->position(), e->scenePosition());
        seat()->sendMousePressEvent(e->button());
        e->accept();
    }
    void mouseReleaseEvent(QMouseEvent *e) override
    {
        if (!live()) return e->ignore();
        seat()->sendMouseReleaseEvent(e->button());
        e->accept();
    }
    void wheelEvent(QWheelEvent *e) override
    {
        if (!live()) return e->ignore();
        if (e->angleDelta().y()) seat()->sendMouseWheelEvent(Qt::Vertical, e->angleDelta().y());
        if (e->angleDelta().x()) seat()->sendMouseWheelEvent(Qt::Horizontal, e->angleDelta().x());
        e->accept();
    }
};

int main(int argc, char *argv[])
{
    QGuiApplication app(argc, argv);
    Spike spike;
    g_spike = &spike;
    qmlRegisterType<SpikeCompositor>("Spike", 1, 0, "SpikeCompositor");
    qmlRegisterType<SpikeSurfaceItem>("Spike", 1, 0, "SpikeSurfaceItem");
    QQmlApplicationEngine engine;
    engine.rootContext()->setContextProperty("spike", &spike);
    QObject::connect(&engine, &QQmlApplicationEngine::warnings, [](const QList<QQmlError> &w) {
        for (const QQmlError &e : w) fprintf(stderr, "QML: %s\n", qPrintable(e.toString()));
    });
    engine.load(QUrl("qrc:/main.qml"));
    if (engine.rootObjects().isEmpty()) { fprintf(stderr, "main.qml did not load\n"); return 1; }
    return app.exec();
}

#include "main.moc"
