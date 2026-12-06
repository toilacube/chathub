#pragma once

#include <QObject>
#include <QProcessEnvironment>
#include <QStringList>

// zalo-cli (from Zalo for Linux) reads and sends Zalo messages from the
// terminal or from Claude Code through the Zalo running in Chathub. This finds
// it, its Claude Code skills and its MCP server, and installs them for the
// Settings dialog.
class ZaloTools : public QObject {
    Q_OBJECT
    // The Zalo for Linux install that has clients/ and skills/, or empty.
    Q_PROPERTY(QString source READ source NOTIFY changed)
    Q_PROPERTY(QString cliPath READ cliPath NOTIFY changed)
    Q_PROPERTY(bool skillsInstalled READ skillsInstalled NOTIFY changed)
    Q_PROPERTY(bool mcpRegistered READ mcpRegistered NOTIFY changed)
    Q_PROPERTY(bool busy READ busy NOTIFY changed)
    Q_PROPERTY(QString error READ error NOTIFY changed)

public:
    explicit ZaloTools(QObject *parent = nullptr);
    // For tests: another environment (HOME, XDG_DATA_HOME, PATH...).
    explicit ZaloTools(const QProcessEnvironment &env, QObject *parent = nullptr);

    QString source() const { return m_source; }
    QString cliPath() const { return m_cliPath; }
    bool skillsInstalled() const { return m_skillsInstalled; }
    bool mcpRegistered() const { return m_mcpRegistered; }
    bool busy() const { return m_busy; }
    QString error() const { return m_error; }

    // Claude Code's config dirs: ~/.claude, $CLAUDE_CONFIG_DIR and the
    // ~/.claude-* dirs in use. Each has its skills/ folder and its config
    // file, where `claude mcp add -s user` writes (~/.claude.json for
    // ~/.claude). Both lists without the same folder or file twice.
    QStringList skillDirs() const;
    QStringList claudeConfigs() const;

    Q_INVOKABLE void refresh();
    // Puts zalo-cli and zalo-mcp in ~/.local/bin (unless on PATH already) and
    // links the skills into Claude Code's skill folders.
    Q_INVOKABLE void install();
    // `claude mcp add -s user zalo -- zalo-mcp` for every Claude config.
    Q_INVOKABLE void registerMcp();
    Q_INVOKABLE void copyExamples();

signals:
    void changed();

private:
    QString home() const;
    QString findTool(const QString &name) const;
    QStringList configDirs() const;
    // The configs without the zalo MCP server.
    QStringList missingMcpConfigs() const;
    void runNext(QStringList configs, const QString &mcp);

    QProcessEnvironment m_env;
    QString m_source;
    QString m_cliPath;
    bool m_skillsInstalled = false;
    bool m_mcpRegistered = false;
    bool m_busy = false;
    QString m_error;
};
