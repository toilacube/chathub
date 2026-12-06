#include <QDir>
#include <QFile>
#include <QJsonDocument>
#include <QJsonObject>
#include <QRegularExpression>
#include <QSignalSpy>
#include <QTemporaryDir>
#include <QtTest>

#include "googlesignin.h"
#include "nativehost.h"
#include "services.h"
#include "theme.h"
#include "translator.h"
#include "zalotools.h"

class ChathubTests : public QObject {
    Q_OBJECT

private slots:
    void readsUnreadFromTitles_data()
    {
        QTest::addColumn<QString>("title");
        QTest::addColumn<int>("count");
        QTest::addColumn<bool>("attention");
        QTest::newRow("whatsapp") << "(3) WhatsApp" << 3 << true;
        QTest::newRow("messenger capped") << "(20+) Messenger" << 20 << true;
        QTest::newRow("discord mentions") << "(2) Discord | #general" << 2 << true;
        QTest::newRow("x") << "(4) Home / X" << 4 << true;
        QTest::newRow("telegram desktop") << "Telegram (12)" << 12 << true;
        QTest::newRow("discord dot") << "• Discord | Friends" << 0 << true;
        QTest::newRow("slack unread") << "* general - Acme - Slack" << 0 << true;
        QTest::newRow("slack mention") << "! general - Acme - Slack" << 0 << true;
        QTest::newRow("quiet") << "Telegram" << 0 << false;
        QTest::newRow("empty") << "" << 0 << false;
    }

    void readsUnreadFromTitles()
    {
        QFETCH(QString, title);
        QFETCH(int, count);
        QFETCH(bool, attention);
        const UnreadState state = ServiceModel::parseTitle(title);
        QCOMPARE(state.count, count);
        QCOMPARE(state.attention, attention);
    }

    void reportsACurrentChrome()
    {
        const QString qt = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) "
                           "QtWebEngine/6.11.2 Chrome/140.0.7339.207 Safari/537.36";
        QCOMPARE(ServiceModel::reportedUserAgent(qt, QDate(2026, 11, 9)),
                 QString("Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) "
                         "Chrome/155.0.0.0 Safari/537.36"));
        // Never older than the engine itself.
        QCOMPARE(ServiceModel::reportedChromeMajor(qt, QDate(2024, 1, 1)), 140);
        QCOMPARE(ServiceModel::reportedChromeMajor("Chrome/150.0.0.0", QDate(2025, 10, 1)), 150);
    }

    void presentsACurrentFirefoxToGoogle()
    {
        QCOMPARE(GoogleSignIn::firefoxUserAgent(QDate(2026, 11, 9)),
                 QString("Mozilla/5.0 (X11; Linux x86_64; rv:157.0) Gecko/20100101 Firefox/157.0"));
        QVERIFY(GoogleSignIn::firefoxUserAgent(QDate(2025, 1, 1)).endsWith("Firefox/147.0"));
    }

    void recognisesGoogleSignIn_data()
    {
        QTest::addColumn<QString>("url");
        QTest::addColumn<bool>("signIn");
        QTest::newRow("oauth") << "https://accounts.google.com/o/oauth2/v2/auth?client_id=x" << true;
        QTest::newRow("cookies") << "https://accounts.youtube.com/accounts/SetSID" << true;
        QTest::newRow("case") << "https://Accounts.Google.com/" << true;
        QTest::newRow("slack") << "https://oauth2.slack.com/get-started/oauth/google/end?code=x" << false;
        QTest::newRow("lookalike") << "https://accounts.google.com.evil.example/" << false;
        QTest::newRow("plain http") << "http://accounts.google.com/" << false;
    }

    void recognisesGoogleSignIn()
    {
        QFETCH(QString, url);
        QFETCH(bool, signIn);
        QCOMPARE(GoogleSignIn::isSignInPage(QUrl(url)), signIn);
    }

    void readsSlackTitles()
    {
        const auto state = ServiceModel::parseTitle("general (Channel) - Acme - 3 new items - Slack");
        QCOMPARE(state.count, 3);
        QVERIFY(state.attention);
        QCOMPARE(ServiceModel::parseTitle("general (Channel) - Acme - 1 new item - Slack").count, 1);
        QVERIFY(!ServiceModel::parseTitle("Q3 - 2024 plans - Slack").attention);
    }

    void readsAppBadges_data()
    {
        QTest::addColumn<QString>("value");
        QTest::addColumn<bool>("valid");
        QTest::addColumn<int>("count");
        QTest::addColumn<bool>("attention");
        QTest::addColumn<QString>("text");
        QTest::newRow("count") << "7" << true << 7 << true << "7";
        QTest::newRow("cleared") << "0" << true << 0 << false << "";
        QTest::newRow("dot") << "flag" << true << 0 << true << "";
        QTest::newRow("zalo floor") << "5+" << true << 5 << true << "5+";
        QTest::newRow("many") << "445" << true << 445 << true << "99+";
        QTest::newRow("garbage") << "abc" << false << 0 << false << "";
    }

    void readsAppBadges()
    {
        QFETCH(QString, value);
        QFETCH(bool, valid);
        QFETCH(int, count);
        QFETCH(bool, attention);
        QFETCH(QString, text);
        const auto state = ServiceModel::parseBadge(value);
        QCOMPARE(state.has_value(), valid);
        if (!state)
            return;
        QCOMPARE(state->count, count);
        QCOMPARE(state->attention, attention);
        QCOMPARE(ServiceModel::badgeText(*state), text);
    }

    void prefersTheAppBadgeOverTheTitle()
    {
        QTemporaryDir dir;
        ServiceModel model(dir.filePath("settings.ini"));
        const int messenger = model.indexOf("messenger");
        const auto unread = [&] { return model.data(model.index(messenger), ServiceModel::UnreadRole).toInt(); };
        model.reportTitle(messenger, "(2) Messenger");
        QCOMPARE(unread(), 2);
        model.reportBadge(messenger, "5");
        QCOMPARE(unread(), 5);
        // A later title no longer counts once the page reports a badge.
        model.reportTitle(messenger, "Messenger");
        QCOMPARE(unread(), 5);
        model.reportBadge(messenger, "0");
        QCOMPARE(unread(), 0);
        QCOMPARE(model.totalUnread(), 0);
    }

    void splitsTheWindowBetweenTwoServices()
    {
        QTemporaryDir dir;
        const QString path = dir.filePath("settings.ini");
        const int zalo = 0, slack = 1, telegram = 2, messenger = 3;
        {
            ServiceModel model(path);
            model.setCurrent(zalo);
            model.openSplit(slack);
            QCOMPARE(model.splitLeft(), zalo);
            QCOMPARE(model.splitRight(), slack);
            QCOMPARE(model.current(), slack);
            QVERIFY(model.isShown(zalo) && model.isShown(slack) && !model.isShown(messenger));

            // Picking a service not on screen replaces the current pane.
            model.setCurrent(telegram);
            QCOMPARE(model.splitLeft(), zalo);
            QCOMPARE(model.splitRight(), telegram);
            // Picking the other pane only moves the focus.
            model.setCurrent(zalo);
            QCOMPARE(model.splitRight(), telegram);
            QCOMPARE(model.current(), zalo);

            // Neither pane notifies while the window is in front, nor sleeps.
            QVERIFY(!model.shouldNotify(telegram, true));
            QVERIFY(model.shouldNotify(messenger, true));
            model.sleep(telegram);
            QVERIFY(!model.data(model.index(telegram), ServiceModel::SleepingRole).toBool());

            // Stepping moves the current pane and skips the other one.
            model.step(1);
            QCOMPARE(model.current(), slack);
            QCOMPARE(model.splitLeft(), slack);
            QCOMPARE(model.splitRight(), telegram);

            model.setSplitRatio(0.95);
            QCOMPARE(model.splitRatio(), 0.8);
        }
        // The split and its ratio come back on the next start.
        ServiceModel model(path);
        QCOMPARE(model.splitLeft(), slack);
        QCOMPARE(model.splitRight(), telegram);
        QCOMPARE(model.splitRatio(), 0.8);

        // Turning off a service on screen closes the split.
        model.setEnabled(telegram, false);
        QCOMPARE(model.splitLeft(), -1);
        QCOMPARE(model.current(), slack);

        // Toggling splits with the service used before.
        model.setCurrent(messenger);
        model.toggleSplit();
        QCOMPARE(model.splitLeft(), messenger);
        QCOMPARE(model.splitRight(), slack);
        model.toggleSplit();
        QCOMPARE(model.splitLeft(), -1);
    }

    void savesSettingsPerService()
    {
        QTemporaryDir dir;
        const QString path = dir.filePath("settings.ini");
        {
            ServiceModel model(path);
            const int slack = model.indexOf("slack");
            model.setNotifications(slack, false);
            model.setSound(slack, false);
            model.setHibernate(model.indexOf("whatsapp"), true);
            model.setZoom(slack, 1.2);
            model.setCurrent(model.indexOf("telegram"));
            QVERIFY(!model.lightMode());
            model.setLightMode(true);
        }
        ServiceModel model(path);
        const auto at = [&](const QString &id, int role) { return model.data(model.index(model.indexOf(id)), role); };
        QCOMPARE(at("slack", ServiceModel::NotificationsRole).toBool(), false);
        QCOMPARE(at("slack", ServiceModel::SoundRole).toBool(), false);
        QCOMPARE(at("zalo", ServiceModel::NotificationsRole).toBool(), true);
        QCOMPARE(at("whatsapp", ServiceModel::HibernateRole).toBool(), true);
        QCOMPARE(at("slack", ServiceModel::ZoomRole).toDouble(), 1.2);
        QCOMPARE(model.current(), model.indexOf("telegram"));
        QVERIFY(model.lightMode());
    }

    void decidesWhichNotificationsReachTheDesktop()
    {
        QTemporaryDir dir;
        ServiceModel model(dir.filePath("settings.ini"));
        const int zalo = model.indexOf("zalo"), slack = model.indexOf("slack");
        model.setCurrent(zalo);
        QVERIFY(model.shouldNotify(slack, true));
        QVERIFY(model.shouldNotify(zalo, false));
        QVERIFY(!model.shouldNotify(zalo, true));  // Already on screen.
        model.setNotifications(slack, false);
        QVERIFY(!model.shouldNotify(slack, true));
        model.setDoNotDisturb(true);
        QVERIFY(!model.shouldNotify(zalo, false));
    }

    void disablingMovesAwayAndKeepsOne()
    {
        QTemporaryDir dir;
        ServiceModel model(dir.filePath("settings.ini"));
        model.setCurrent(0);
        model.setEnabled(0, false);
        QCOMPARE(model.current(), 1);
        for (int row = 1; row < model.rowCount(); ++row)
            model.setEnabled(row, false);
        QCOMPARE(model.data(model.index(model.rowCount() - 1), ServiceModel::EnabledRole).toBool(), true);
        QCOMPARE(model.enabledAt(0), model.rowCount() - 1);
        QCOMPARE(model.enabledAt(1), -1);
    }

    void stepsOverDisabledServices()
    {
        QTemporaryDir dir;
        ServiceModel model(dir.filePath("settings.ini"));
        model.setCurrent(0);
        model.setEnabled(1, false);
        model.step(1);
        QCOMPARE(model.current(), 2);
        model.step(-1);
        QCOMPARE(model.current(), 0);
        model.step(-1);
        QCOMPARE(model.current(), model.rowCount() - 1);
    }

    void totalsUnreadOfEnabledServices()
    {
        QTemporaryDir dir;
        ServiceModel model(dir.filePath("settings.ini"));
        QSignalSpy spy(&model, &ServiceModel::totalUnreadChanged);
        model.reportTitle(0, "(2) Zalo");
        model.reportTitle(2, "(5) Messenger");
        QCOMPARE(model.totalUnread(), 7);
        model.setEnabled(2, false);
        QCOMPARE(model.totalUnread(), 2);
        QVERIFY(spy.count() >= 3);
    }

    void sleepsOnlyWhatAllowsIt()
    {
        QTemporaryDir dir;
        qint64 now = 1000000;
        ServiceModel model(dir.filePath("settings.ini"));
        model.setClock([&] { return now; });
        model.setHibernateAfterMs(60000);
        model.setCurrent(0);
        model.setHibernate(1, true);
        model.setHibernate(0, true);

        now += 30000;
        model.checkHibernation(now);
        QCOMPARE(model.data(model.index(1), ServiceModel::SleepingRole).toBool(), false);

        now += 31000;
        model.checkHibernation(now);
        QCOMPARE(model.data(model.index(1), ServiceModel::SleepingRole).toBool(), true);
        QCOMPARE(model.data(model.index(0), ServiceModel::SleepingRole).toBool(), false);  // On screen.
        QCOMPARE(model.data(model.index(2), ServiceModel::SleepingRole).toBool(), false);  // Not allowed.

        // Titles of a discarded page don't wipe the last known unread count.
        model.reportTitle(1, "");
        model.setCurrent(1);
        QCOMPARE(model.data(model.index(1), ServiceModel::SleepingRole).toBool(), false);
    }

    void findsTheDesktopApps()
    {
        // Apps unpacked under ~/.local/share are found even with another
        // XDG_DATA_HOME; a profile dir keeps every app's data under it.
        QTemporaryDir home;
        QDir(home.path()).mkpath(".local/share/telegram/Telegram");
        QDir(home.path()).mkpath(".local/share/slack-desktop");
        write(home.path() + "/.local/share/telegram/Telegram/Telegram", "");
        write(home.path() + "/.local/share/slack-desktop/slack", "");
        QProcessEnvironment env;
        env.insert("HOME", home.path());
        env.insert("XDG_DATA_HOME", home.path() + "/elsewhere");
        env.insert("CHATHUB_PROFILE_DIR", "/p");
        QHash<QString, NativeHost::App> apps;
        for (const auto &app : NativeHost::apps(env))
            apps.insert(app.id, app);

        QCOMPARE(apps.value("telegram").program, home.path() + "/.local/share/telegram/Telegram/Telegram");
        QCOMPARE(apps.value("telegram").args, QStringList({"-workdir", "/p/telegram"}));
        QVERIFY(apps.value("telegram").missing.isEmpty());
        QVERIFY(apps.value("slack").args.contains("--user-data-dir=/p/slack"));
        QVERIFY(apps.value("slack").args.contains("--wayland-text-input-version=3"));
        // Zalo is not installed in this home (unless system-wide).
        if (!QFileInfo::exists("/usr/bin/zalo"))
            QVERIFY(!apps.value("zalo").missing.isEmpty());
        QCOMPARE(apps.value("zalo").env.value("ZALO_API_SOCKET"), QString("/p/zalo/api.sock"));

        // CHATHUB_APP_<ID> replaces an app's command.
        env.insert("CHATHUB_APP_ZALO", "/bin/sleep \"a b\"");
        for (const auto &app : NativeHost::apps(env))
            if (app.id == "zalo") {
                QCOMPARE(app.program, QString("/bin/sleep"));
                QCOMPARE(app.args, QStringList({"a b"}));
                QVERIFY(app.missing.isEmpty());
            }
        QCOMPARE(NativeHost::socketNameFor(env), QString("chathub-user"));
    }

    void handsOverFromACopyOutside()
    {
        // A "Slack" (a copy of sleep) runs outside Chathub. Chathub does not
        // start a second one, and taking over closes the outside copy and
        // starts Chathub's own.
        QTemporaryDir home;
        QDir(home.path()).mkpath(".local/share/slack-desktop");
        const QString slack = home.path() + "/.local/share/slack-desktop/slack";
        QVERIFY(QFile::copy(QStandardPaths::findExecutable("sleep"), slack));
        // NativeHost reads the real environment: point it at the fake home
        // only, and make sure it does, before anything gets killed.
        const QByteArray oldHome = qgetenv("HOME");
        const QByteArray oldData = qgetenv("XDG_DATA_HOME");
        qputenv("HOME", home.path().toUtf8());
        qputenv("XDG_DATA_HOME", (home.path() + "/.local/share").toUtf8());
        qputenv("CHATHUB_WAYLAND_SOCKET", "chathub-test-" + QByteArray::number(QCoreApplication::applicationPid()));
        for (const auto &app : NativeHost::apps(QProcessEnvironment::systemEnvironment()))
            if (app.id == "slack")
                QCOMPARE(app.program, slack);
        QProcess outside;
        outside.start(slack, {"60"});
        QVERIFY(outside.waitForStarted());

        ServiceModel model(home.filePath("settings.ini"));
        NativeHost host(&model);
        qputenv("HOME", oldHome);
        oldData.isNull() ? qunsetenv("XDG_DATA_HOME") : qputenv("XDG_DATA_HOME", oldData);
        qunsetenv("CHATHUB_WAYLAND_SOCKET");
        host.start("slack");
        QCOMPARE(host.state("slack"), QString("elsewhere"));
        QCOMPARE(host.message("slack"), QString("Slack is open outside Chathub."));

        host.takeOver("slack");
        QVERIFY(outside.waitForFinished(5000));  // SIGTERM
        QCOMPARE(outside.exitStatus(), QProcess::CrashExit);
        // Then Chathub starts its own (sleep rejects Slack's flags and quits).
        QTRY_VERIFY_WITH_TIMEOUT(host.state("slack") != "elsewhere" && host.state("slack") != "stopped"
                                 && host.message("slack") != "Closing Slack outside Chathub…", 5000);
        host.stopAll();
    }

    void keepsACopyThatStartedItselfAgain()
    {
        // Telegram starts itself again after an update. That copy is not
        // Chathub's child, but it uses Chathub's display, so it is Chathub's.
        QTemporaryDir home;
        QDir(home.path()).mkpath(".local/share/slack-desktop");
        const QString slack = home.path() + "/.local/share/slack-desktop/slack";
        QVERIFY(QFile::copy(QStandardPaths::findExecutable("sleep"), slack));
        const QByteArray socket = "chathub-test-" + QByteArray::number(QCoreApplication::applicationPid());
        const QByteArray oldHome = qgetenv("HOME");
        const QByteArray oldData = qgetenv("XDG_DATA_HOME");
        qputenv("HOME", home.path().toUtf8());
        qputenv("XDG_DATA_HOME", (home.path() + "/.local/share").toUtf8());
        qputenv("CHATHUB_WAYLAND_SOCKET", socket);
        for (const auto &app : NativeHost::apps(QProcessEnvironment::systemEnvironment()))
            if (app.id == "slack")
                QCOMPARE(app.program, slack);
        ServiceModel model(home.filePath("settings.ini"));
        NativeHost host(&model);
        qputenv("HOME", oldHome);
        oldData.isNull() ? qunsetenv("XDG_DATA_HOME") : qputenv("XDG_DATA_HOME", oldData);
        qunsetenv("CHATHUB_WAYLAND_SOCKET");
        QCOMPARE(host.socketName(), QString::fromUtf8(socket));

        QProcess copy;
        auto env = QProcessEnvironment::systemEnvironment();
        env.insert("WAYLAND_DISPLAY", socket);
        copy.setProcessEnvironment(env);
        copy.setProgram(slack);
        copy.setArguments({"60"});
        qint64 pid = 0;
        QVERIFY(copy.startDetached(&pid));
        const QString exe = QString("/proc/%1/exe").arg(pid);
        QCOMPARE(QFileInfo(exe).symLinkTarget(), slack);

        QCOMPARE(host.serviceForClient(pid), QString("slack"));
        host.start("slack");  // keeps that copy instead of starting another
        QCOMPARE(host.state("slack"), QString("running"));
        host.stop("slack");
        QTRY_VERIFY_WITH_TIMEOUT(QFileInfo(exe).symLinkTarget().isEmpty(), 5000);
        QCOMPARE(host.state("slack"), QString("stopped"));
    }

    void keepsServiceLinksInside()
    {
        QTemporaryDir dir;
        ServiceModel model(dir.filePath("settings.ini"));
        const int whatsapp = model.indexOf("whatsapp"), messenger = model.indexOf("messenger");
        QVERIFY(model.keepsInside(whatsapp, QUrl("https://web.whatsapp.com/")));
        QVERIFY(model.keepsInside(whatsapp, QUrl("https://accounts.google.com/o/oauth2")));
        QVERIFY(!model.keepsInside(whatsapp, QUrl("https://github.com/acme")));
        QVERIFY(!model.keepsInside(whatsapp, QUrl("https://notwhatsapp.com/")));
        // The desktop apps open their links themselves.
        QVERIFY(!model.keepsInside(model.indexOf("slack"), QUrl("https://acme.slack.com/")));
        QVERIFY(model.keepsInside(messenger, QUrl("https://www.facebook.com/messages/t/1")));
        QVERIFY(model.keepsInside(messenger, QUrl("about:blank")));
        // X's shortened links lead elsewhere, so they open in the browser.
        const int x = model.indexOf("x");
        QVERIFY(model.keepsInside(x, QUrl("https://x.com/i/chat")));
        QVERIFY(model.keepsInside(x, QUrl("https://twitter.com/home")));
        QVERIFY(!model.keepsInside(x, QUrl("https://t.co/abc")));
    }

    void themeFallsBack()
    {
        QTemporaryDir dir;
        Theme theme(dir.path());
        QCOMPARE(theme.accent(), QString("#FFD60A"));
    }

    void themeReadsAccent()
    {
        QTemporaryDir dir;
        QDir(dir.path()).mkpath("theme");
        write(dir.path() + "/theme/colors.toml", "accent = \"#112233\"\n");
        Theme theme(dir.path());
        QCOMPARE(theme.accent(), QString("#112233"));
        QCOMPARE(theme.accentForeground(), QString("white"));
    }

    void translatorFallsBackToEnglish()
    {
        QTemporaryDir dir;
        Translator translator(dir.path() + "/language", dir.path());
        QCOMPARE(translator.language(), QString("en"));
        QVERIFY(translator.translate("Main", "Settings").isNull());
    }

    void installsZaloCliAndSkillsBesideTheUsersOwn()
    {
        QTemporaryDir home;
        const QString h = home.path();
        const QString src = h + "/.local/share/zalo-linux/current";
        QVERIFY(QDir().mkpath(src + "/clients"));
        write(src + "/clients/zalo-cli.mjs", "");
        for (const char *skill : {"zalo", "zalo-send"}) {
            QVERIFY(QDir().mkpath(src + "/skills/" + skill));
            write(src + "/skills/" + skill + "/SKILL.md", "---\n");
        }
        // A folder of the user's own under a skill's name stays as it is.
        QVERIFY(QDir().mkpath(h + "/.claude/skills/zalo-send"));
        write(h + "/.claude/skills/zalo-send/notes.txt", "mine");
        // A second config dir in use: its skills folder links to someone
        // else's skill (kept) and one that leads nowhere (replaced).
        QVERIFY(QDir().mkpath(h + "/.claude-work/skills"));
        write(h + "/.claude-work/.claude.json", "{}");
        QVERIFY(QDir().mkpath(h + "/other/zalo-send"));
        write(h + "/other/zalo-send/SKILL.md", "---\n");
        QVERIFY(QFile::link(h + "/other/zalo-send", h + "/.claude-work/skills/zalo-send"));
        QVERIFY(QFile::link(h + "/gone", h + "/.claude-work/skills/zalo"));

        QProcessEnvironment env;
        env.insert("HOME", h);
        env.insert("PATH", h + "/empty");
        ZaloTools tools(env);
        QCOMPARE(tools.source(), src);
        QVERIFY(tools.cliPath().isEmpty());
        QVERIFY(!tools.skillsInstalled());

        tools.install();
        QCOMPARE(tools.cliPath(), h + "/.local/bin/zalo-cli");
        QVERIFY(QFileInfo(h + "/.local/bin/zalo-mcp").isExecutable());
        QFile wrapper(tools.cliPath());
        QVERIFY(wrapper.open(QIODevice::ReadOnly));
        QVERIFY(wrapper.readAll().contains("/clients/zalo-cli.mjs"));
        QCOMPARE(QFileInfo(h + "/.claude/skills/zalo").symLinkTarget(), src + "/skills/zalo");
        QVERIFY(!QFileInfo(h + "/.claude/skills/zalo-send").isSymLink());
        QVERIFY(QFile::exists(h + "/.claude/skills/zalo-send/notes.txt"));
        QVERIFY(tools.error().contains("zalo-send"));
        QCOMPARE(QFileInfo(h + "/.claude-work/skills/zalo").symLinkTarget(), src + "/skills/zalo");
        QCOMPARE(QFileInfo(h + "/.claude-work/skills/zalo-send").symLinkTarget(), h + "/other/zalo-send");
        QVERIFY(!tools.skillsInstalled());
        QVERIFY(!tools.mcpRegistered());

        // Registered only once every config has it.
        const QByteArray zalo = R"({"mcpServers":{"zalo":{"command":"zalo-mcp"}}})";
        write(h + "/.claude.json", zalo);
        tools.refresh();
        QVERIFY(!tools.mcpRegistered());
        write(h + "/.claude-work/.claude.json", zalo);
        tools.refresh();
        QVERIFY(tools.mcpRegistered());
    }

    void vietnameseCatalogCoversEveryString()
    {
        // Every qsTr()/tr() string in the sources has a Vietnamese entry.
        QFile catalogFile(QStringLiteral(SRCDIR "/../src/i18n/vi.json"));
        QVERIFY(catalogFile.open(QIODevice::ReadOnly));
        const QJsonObject catalog = QJsonDocument::fromJson(catalogFile.readAll()).object();
        const QRegularExpression call(QStringLiteral("\\b(?:qsTr|tr)\\(\"((?:[^\"\\\\]|\\\\.)*)\""));
        QStringList missing;
        for (const QFileInfo &file : QDir(QStringLiteral(SRCDIR "/../src")).entryInfoList({"*.qml", "*.cpp"})) {
            QFile source(file.filePath());
            QVERIFY(source.open(QIODevice::ReadOnly));
            auto it = call.globalMatch(QString::fromUtf8(source.readAll()));
            while (it.hasNext()) {
                // Unescape as QML does: the source's "Ctrl+\\" is "Ctrl+\" on screen.
                static const QRegularExpression escape(QStringLiteral("\\\\(.)"));
                const QString text = it.next().captured(1).replace(escape, QStringLiteral("\\1"));
                if (!catalog.contains(text))
                    missing << file.fileName() + ": " + text;
            }
        }
        QVERIFY2(missing.isEmpty(), qPrintable(missing.join("\n")));
    }

private:
    static void write(const QString &path, const QByteArray &contents)
    {
        QFile file(path);
        QVERIFY(file.open(QIODevice::WriteOnly));
        file.write(contents);
    }
};

QTEST_MAIN(ChathubTests)
#include "chathub_tests.moc"
