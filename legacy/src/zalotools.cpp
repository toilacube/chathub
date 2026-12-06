#include "zalotools.h"

#include <QClipboard>
#include <QDir>
#include <QFile>
#include <QFileInfo>
#include <QGuiApplication>
#include <QJsonDocument>
#include <QJsonObject>
#include <QProcess>
#include <QStandardPaths>
#include <QTimer>

ZaloTools::ZaloTools(QObject *parent) : ZaloTools(QProcessEnvironment::systemEnvironment(), parent) {}

ZaloTools::ZaloTools(const QProcessEnvironment &env, QObject *parent) : QObject(parent), m_env(env) {
    refresh();
}

QString ZaloTools::home() const {
    return m_env.value("HOME", QDir::homePath());
}

QString ZaloTools::findTool(const QString &name) const {
    for (const QString &dir : m_env.value("PATH").split(':', Qt::SkipEmptyParts))
        if (QFileInfo f(dir + "/" + name); f.isFile() && f.isExecutable())
            return f.absoluteFilePath();
    if (QFileInfo f(home() + "/.local/bin/" + name); f.isFile() && f.isExecutable())
        return f.absoluteFilePath();
    return {};
}

// The same file or folder through any links (~/.claude-hub/skills may be a
// link to ~/.claude/skills); its absolute path while it does not exist.
static QString identity(const QString &path) {
    const QFileInfo f(path);
    const QString real = f.canonicalFilePath();
    return real.isEmpty() ? f.absoluteFilePath() : real;
}

static QStringList unique(const QStringList &paths) {
    QStringList out, seen;
    for (const QString &p : paths)
        if (const QString id = identity(p); !seen.contains(id)) {
            seen << id;
            out << p;
        }
    return out;
}

QStringList ZaloTools::configDirs() const {
    QStringList out{home() + "/.claude"};
    if (const QString dir = m_env.value("CLAUDE_CONFIG_DIR"); !dir.isEmpty())
        out << dir;
    // Other config dirs (CLAUDE_CONFIG_DIR=~/.claude-<name> in some shells).
    for (const QString &name : QDir(home()).entryList({".claude-*"}, QDir::Dirs | QDir::Hidden | QDir::NoDotAndDotDot))
        if (QFile::exists(home() + "/" + name + "/.claude.json"))
            out << home() + "/" + name;
    return unique(out);
}

QStringList ZaloTools::skillDirs() const {
    QStringList out;
    for (const QString &dir : configDirs())
        out << dir + "/skills";
    return unique(out);
}

QStringList ZaloTools::claudeConfigs() const {
    const QString defaultDir = identity(home() + "/.claude");
    QStringList out;
    for (const QString &dir : configDirs())
        out << (identity(dir) == defaultDir ? home() + "/.claude.json" : dir + "/.claude.json");
    return unique(out);
}

QStringList ZaloTools::missingMcpConfigs() const {
    QStringList out;
    for (const QString &config : claudeConfigs()) {
        QFile f(config);
        if (!f.open(QIODevice::ReadOnly)
            || !QJsonDocument::fromJson(f.readAll()).object().value("mcpServers").toObject().contains("zalo"))
            out << config;
    }
    return out;
}

void ZaloTools::refresh() {
    m_source.clear();
    const QString data = m_env.value("XDG_DATA_HOME", home() + "/.local/share");
    for (const QString &dir : {data + "/zalo-linux/current", home() + "/.local/share/zalo-linux/current",
                               QString("/usr/lib/zalo-linux")})
        if (QFile::exists(dir + "/clients/zalo-cli.mjs")) {
            m_source = QFileInfo(dir).absoluteFilePath();
            break;
        }
    m_cliPath = findTool("zalo-cli");

    const QStringList skills = m_source.isEmpty() ? QStringList()
                                                  : QDir(m_source + "/skills").entryList(QDir::Dirs | QDir::NoDotAndDotDot);
    m_skillsInstalled = !skills.isEmpty();
    for (const QString &dir : skillDirs())
        for (const QString &skill : skills)
            if (!QFile::exists(dir + "/" + skill + "/SKILL.md"))
                m_skillsInstalled = false;

    // In every config: a shell with another CLAUDE_CONFIG_DIR would miss it.
    m_mcpRegistered = missingMcpConfigs().isEmpty();
    emit changed();
}

void ZaloTools::install() {
    m_error.clear();
    if (m_source.isEmpty()) {
        m_error = tr("Zalo for Linux is not installed (zalo-linux: bin/install-user).");
        return refresh();
    }
    QStringList problems;
    const QString bin = home() + "/.local/bin";
    for (const QString &tool : {QString("zalo-cli"), QString("zalo-mcp")}) {
        if (!findTool(tool).isEmpty())
            continue;
        QDir().mkpath(bin);
        QFile f(bin + "/" + tool);
        if (!f.open(QIODevice::WriteOnly | QIODevice::Truncate)) {
            problems << f.fileName() + ": " + f.errorString();
            continue;
        }
        // Like zalo-linux's bin/install-user: run the version installed now.
        QString quoted = m_source;
        quoted.replace("'", "'\\''");
        f.write(QString("#!/bin/sh\n# Installed by Chathub; talks to the running Zalo.\n"
                        "exec node \"$(readlink -f '%1')/clients/%2.mjs\" \"$@\"\n")
                    .arg(quoted, tool)
                    .toUtf8());
        f.close();
        f.setPermissions(QFile::ReadOwner | QFile::WriteOwner | QFile::ExeOwner | QFile::ReadGroup
                         | QFile::ExeGroup | QFile::ReadOther | QFile::ExeOther);
    }
    const QStringList skills = QDir(m_source + "/skills").entryList(QDir::Dirs | QDir::NoDotAndDotDot);
    for (const QString &dir : skillDirs()) {
        QDir().mkpath(dir);
        for (const QString &skill : skills) {
            const QString link = dir + "/" + skill;
            const QFileInfo info(link);
            // Replaced: a link of ours (into a zalo-linux install) or one that
            // leads nowhere. The user's own skill of that name stays.
            const bool ours = info.isSymLink()
                              && (!info.exists() || info.symLinkTarget().contains("/zalo-linux/"));
            if (info.isSymLink() || info.exists()) {
                if (!ours) {
                    if (!QFile::exists(link + "/SKILL.md"))
                        problems << tr("%1 exists and was not made by Zalo for Linux; left as it is.").arg(link);
                    continue;
                }
                QFile::remove(link);
            }
            if (!QFile::link(m_source + "/skills/" + skill, link))
                problems << tr("Could not link %1").arg(link);
        }
    }
    m_error = problems.join('\n');
    refresh();
}

void ZaloTools::registerMcp() {
    m_error.clear();
    const QString mcp = findTool("zalo-mcp");
    if (mcp.isEmpty()) {
        m_error = tr("Install zalo-cli first.");
        return refresh();
    }
    if (findTool("claude").isEmpty()) {
        m_error = tr("Claude Code (claude) is not installed.");
        return refresh();
    }
    m_busy = true;
    emit changed();
    runNext(missingMcpConfigs(), mcp);
}

// One `claude mcp add` per config file, one after another.
void ZaloTools::runNext(QStringList configs, const QString &mcp) {
    if (configs.isEmpty()) {
        m_busy = false;
        return refresh();
    }
    const QString config = configs.takeFirst();
    auto env = m_env;
    // ~/.claude.json belongs to the default config dir; the others to theirs.
    if (identity(config) == identity(home() + "/.claude.json"))
        env.remove("CLAUDE_CONFIG_DIR");
    else
        env.insert("CLAUDE_CONFIG_DIR", QFileInfo(config).absolutePath());
    auto *p = new QProcess(this);
    p->setProcessEnvironment(env);
    p->setProcessChannelMode(QProcess::MergedChannels);
    auto note = [this, config](const QString &why) {
        m_error += (m_error.isEmpty() ? "" : "\n") + config + ": " + why;
    };
    connect(p, &QProcess::finished, this, [this, p, configs, mcp, note](int code, QProcess::ExitStatus status) {
        if (status != QProcess::NormalExit || code != 0)
            note(QString::fromUtf8(p->readAll()).trimmed().split('\n').last());
        p->deleteLater();
        runNext(configs, mcp);
    });
    // A program that cannot start sends no finished().
    connect(p, &QProcess::errorOccurred, this, [this, p, configs, mcp, note](QProcess::ProcessError e) {
        if (e != QProcess::FailedToStart)
            return;
        note(p->errorString());
        p->deleteLater();
        runNext(configs, mcp);
    });
    // Never waits on input; killed (then finished()) if it hangs.
    QTimer::singleShot(60000, p, [p] { p->kill(); });
    p->start(findTool("claude"), {"mcp", "add", "--scope", "user", "zalo", "--", mcp});
    p->closeWriteChannel();
}

void ZaloTools::copyExamples() {
    QGuiApplication::clipboard()->setText(
        "zalo-cli status                      # is Zalo running, who is logged in\n"
        "zalo-cli chats                       # conversations, newest first\n"
        "zalo-cli read <chat> -n 30           # a name, any unique part, accents optional\n"
        "zalo-cli read <chat> --since 7d\n"
        "zalo-cli send <chat> \"text\"          # sends as you\n"
        "zalo-cli send-file me ~/a.png        # \"me\" = My Documents\n"
        "zalo-cli watch                       # new messages as they come\n");
}
