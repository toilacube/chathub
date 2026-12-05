#pragma once

#include <QAbstractListModel>
#include <QDate>
#include <QSettings>
#include <QTimer>
#include <QUrl>
#include <QVector>
#include <functional>
#include <memory>

#include <optional>

// Unread messages in a service: a number when it gives one, or only a dot
// when it marks unread without a count. "more" means the count is a floor,
// as in Zalo's "5+".
struct UnreadState {
    int count = 0;
    bool attention = false;
    bool more = false;
    bool operator==(const UnreadState &other) const = default;
};

// The chat services Chathub knows, their per-service settings, and their live
// state (unread, asleep), as one list model for the sidebar and the stack of
// web views. Settings are saved as they change.
class ServiceModel : public QAbstractListModel {
    Q_OBJECT
    Q_PROPERTY(int current READ current WRITE setCurrent NOTIFY currentChanged)
    Q_PROPERTY(int totalUnread READ totalUnread NOTIFY totalUnreadChanged)
    Q_PROPERTY(bool doNotDisturb READ doNotDisturb WRITE setDoNotDisturb NOTIFY doNotDisturbChanged)
    Q_PROPERTY(bool lightMode READ lightMode WRITE setLightMode NOTIFY lightModeChanged)
    // Split view: the services in the left and right panes, both -1 when the
    // window shows one service. The current service is always one of them.
    Q_PROPERTY(int splitLeft READ splitLeft NOTIFY splitChanged)
    Q_PROPERTY(int splitRight READ splitRight NOTIFY splitChanged)
    Q_PROPERTY(double splitRatio READ splitRatio WRITE setSplitRatio NOTIFY splitRatioChanged)
    Q_PROPERTY(QString userAgent READ userAgent CONSTANT)
    Q_PROPERTY(QString chromeVersion READ chromeVersion CONSTANT)
    Q_PROPERTY(int hibernateMinutes READ hibernateMinutes CONSTANT)

public:
    enum Role {
        IdRole = Qt::UserRole + 1,
        NameRole,
        UrlRole,
        ColorRole,
        InitialRole,
        EnabledRole,
        NotificationsRole,
        SoundRole,
        HibernateRole,
        SleepingRole,
        UnreadRole,
        AttentionRole,
        ZoomRole,
        IconRole,
        BadgeTextRole,
        NativeRole,
    };

    struct Spec {
        QString id, name, url, color;
        QStringList hosts;  // Hosts that stay inside the app; any other link opens in the browser.
        bool native = false;  // The real desktop app runs inside Chathub instead of a web page.
    };

    // settingsPath is a file for QSettings (tests pass a temp file); empty
    // means ~/.config/chathub/settings.ini.
    explicit ServiceModel(const QString &settingsPath = {}, const QString &userAgent = {},
                          QObject *parent = nullptr);

    static QVector<Spec> catalog();
    static UnreadState parseTitle(const QString &title);
    // What a page reported for its app icon badge: a count, "N+", or "flag"
    // for a dot without a count.
    static std::optional<UnreadState> parseBadge(const QString &value);
    static QString badgeText(const UnreadState &state);
    // The Chrome major version to report: the engine's own, moved forward one
    // release every four weeks since it shipped, so sites that refuse old
    // browsers keep working between Qt updates.
    static int reportedChromeMajor(const QString &qtUserAgent, const QDate &today);
    static QString reportedUserAgent(const QString &qtUserAgent, const QDate &today);

    int rowCount(const QModelIndex &parent = {}) const override;
    QVariant data(const QModelIndex &index, int role) const override;
    QHash<int, QByteArray> roleNames() const override;

    int current() const { return m_current; }
    void setCurrent(int row);
    int totalUnread() const;
    bool doNotDisturb() const { return m_doNotDisturb; }
    void setDoNotDisturb(bool on);
    bool lightMode() const { return m_lightMode; }
    void setLightMode(bool on);
    int splitLeft() const { return m_splitLeft; }
    int splitRight() const { return m_splitRight; }
    double splitRatio() const { return m_splitRatio; }
    void setSplitRatio(double ratio);
    QString userAgent() const { return m_userAgent; }
    QString chromeVersion() const;
    int hibernateMinutes() const { return int(m_hibernateAfterMs / 60000); }

    Q_INVOKABLE void setEnabled(int row, bool on);
    Q_INVOKABLE void setNotifications(int row, bool on);
    Q_INVOKABLE void setSound(int row, bool on);
    Q_INVOKABLE void setHibernate(int row, bool on);
    Q_INVOKABLE void setZoom(int row, double zoom);
    Q_INVOKABLE void reportTitle(int row, const QString &title);
    // The count the page gives its app icon. Once a service reports one, it
    // wins over the title, which is only a guess.
    Q_INVOKABLE void reportBadge(int row, const QString &value);
    Q_INVOKABLE void setIcon(int row, const QUrl &icon);
    Q_INVOKABLE void sleep(int row);
    // Wakes a sleeping service without showing it (it counts as just seen).
    void wake(int row);
    Q_INVOKABLE void step(int delta);
    Q_INVOKABLE int indexOf(const QString &id) const;
    Q_INVOKABLE bool keepsInside(int row, const QUrl &url) const;
    // The nth service shown in the sidebar (skipping disabled ones), for Ctrl+1..9.
    Q_INVOKABLE int enabledAt(int position) const;
    // Shows the service beside the current one; it becomes current.
    Q_INVOKABLE void openSplit(int row);
    Q_INVOKABLE void closeSplit();
    // Splits with the service used before the current one, or closes the split.
    Q_INVOKABLE void toggleSplit();
    // On screen: the current service, or the other pane of a split.
    Q_INVOKABLE bool isShown(int row) const;
    // Whether a notification from this service should reach the desktop.
    Q_INVOKABLE bool shouldNotify(int row, bool windowActive) const;

    // Puts services to sleep that allow it and have been out of sight longer
    // than the hibernate delay. Runs on a timer; public so tests can drive it.
    void checkHibernation(qint64 nowMs);
    void setHibernateAfterMs(qint64 ms) { m_hibernateAfterMs = ms; }
    void setClock(std::function<qint64()> clock) { m_clock = std::move(clock); }

signals:
    void currentChanged();
    void totalUnreadChanged();
    void doNotDisturbChanged();
    void lightModeChanged();
    void splitChanged();
    void splitRatioChanged();

private:
    struct Service {
        Spec spec;
        bool enabled = true;
        bool notifications = true;
        bool sound = true;
        bool hibernate = false;
        bool sleeping = false;
        double zoom = 1.0;
        UnreadState unread;
        UnreadState fromTitle;
        std::optional<UnreadState> fromBadge;
        QUrl icon;
        qint64 lastSeenMs = 0;
    };

    bool valid(int row) const { return row >= 0 && row < m_services.size(); }
    void changed(int row, const QList<int> &roles);
    void save(int row, const QString &key, const QVariant &value);
    void ensureCurrentEnabled();
    void updateUnread(int row);
    void setSplit(int left, int right);

    std::unique_ptr<QSettings> m_settings;
    QVector<Service> m_services;
    QString m_userAgent;
    int m_current = 0;
    int m_previous = -1;
    int m_splitLeft = -1;
    int m_splitRight = -1;
    double m_splitRatio = 0.5;
    bool m_doNotDisturb = false;
    bool m_lightMode = false;
    qint64 m_hibernateAfterMs = 15 * 60 * 1000;
    std::function<qint64()> m_clock;
    QTimer m_hibernateTimer;
};
