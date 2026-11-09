#include "services.h"

#include <QDateTime>
#include <QDir>
#include <QRegularExpression>
#include <QStandardPaths>

namespace {

// Sign-in pages that a service may send its login through. They stay inside
// the app so "Sign in with Google" finishes in the service's own profile.
const QStringList kAuthHosts{"accounts.google.com", "appleid.apple.com", "login.microsoftonline.com"};

}

QVector<ServiceModel::Spec> ServiceModel::catalog() {
    return {
        {"zalo", "Zalo", "https://chat.zalo.me/", "#0068FF", {"zalo.me", "zaloapp.com", "zadn.vn"}},
        {"slack", "Slack", "https://app.slack.com/client", "#611F69", {"slack.com"}},
        {"messenger", "Messenger", "https://www.messenger.com/", "#A033FF", {"messenger.com", "facebook.com"}},
        {"discord", "Discord", "https://discord.com/app", "#5865F2", {"discord.com", "discordapp.com", "discord.gg"}},
        {"telegram", "Telegram", "https://web.telegram.org/a/", "#229ED9", {"web.telegram.org", "telegram.org"}},
        {"whatsapp", "WhatsApp", "https://web.whatsapp.com/", "#25D366", {"whatsapp.com"}},
    };
}

ServiceModel::ServiceModel(const QString &settingsPath, const QString &userAgent, QObject *parent)
    : QAbstractListModel(parent), m_userAgent(userAgent) {
    const QString path = settingsPath.isEmpty()
        ? QStandardPaths::writableLocation(QStandardPaths::GenericConfigLocation) + "/chatdock/settings.ini"
        : settingsPath;
    m_settings = std::make_unique<QSettings>(path, QSettings::IniFormat);
    m_clock = [] { return QDateTime::currentMSecsSinceEpoch(); };

    for (const Spec &spec : catalog()) {
        Service service;
        service.spec = spec;
        m_settings->beginGroup(spec.id);
        service.enabled = m_settings->value("enabled", true).toBool();
        service.notifications = m_settings->value("notifications", true).toBool();
        service.sound = m_settings->value("sound", true).toBool();
        service.hibernate = m_settings->value("hibernate", false).toBool();
        service.zoom = qBound(0.5, m_settings->value("zoom", 1.0).toDouble(), 3.0);
        m_settings->endGroup();
        m_services.append(service);
    }
    m_doNotDisturb = m_settings->value("doNotDisturb", false).toBool();
    m_lightMode = m_settings->value("lightMode", false).toBool();
    m_current = indexOf(m_settings->value("current").toString());
    if (m_current < 0)
        m_current = 0;
    ensureCurrentEnabled();

    const qint64 now = m_clock();
    for (Service &service : m_services)
        service.lastSeenMs = now;

    m_hibernateTimer.setInterval(30 * 1000);
    connect(&m_hibernateTimer, &QTimer::timeout, this, [this] { checkHibernation(m_clock()); });
    m_hibernateTimer.start();
}

// Counts in parentheses are what WhatsApp, Messenger, Discord, Zalo and
// Telegram put in their titles. Slack and Discord mark unread without a count
// by starting the title with "*", "!" or a bullet.
UnreadState ServiceModel::parseTitle(const QString &title) {
    static const QRegularExpression counted(R"(\((\d+)\+?\))");
    static const QRegularExpression marked(R"(^\s*[•●*!])");
    UnreadState state;
    const auto match = counted.match(title);
    if (match.hasMatch())
        state.count = match.captured(1).toInt();
    state.attention = state.count > 0 || marked.match(title).hasMatch();
    return state;
}

int ServiceModel::reportedChromeMajor(const QString &qtUserAgent, const QDate &today) {
    static const QRegularExpression chrome(R"(Chrome/(\d+))");
    const int engine = chrome.match(qtUserAgent).captured(1).toInt();
    if (engine <= 0)
        return 0;
    // Chrome 140 shipped on 2 September 2025 and Chrome releases every four
    // weeks; count forward from there, never below the real engine.
    const qint64 days = QDate(2025, 9, 2).daysTo(today);
    return qMax(engine, 140 + int(qMax<qint64>(0, days) / 28));
}

// Sites like WhatsApp turn away anything that names QtWebEngine, and Slack
// turns away a Chrome it considers old, so present the engine as a current
// Chrome.
QString ServiceModel::reportedUserAgent(const QString &qtUserAgent, const QDate &today) {
    static const QRegularExpression token(R"(\s*QtWebEngine/\S+)");
    static const QRegularExpression chrome(R"(Chrome/[\d.]+)");
    QString agent = QString(qtUserAgent).remove(token).simplified();
    const int major = reportedChromeMajor(qtUserAgent, today);
    if (major > 0)
        agent.replace(chrome, QString("Chrome/%1.0.0.0").arg(major));
    return agent;
}

QString ServiceModel::chromeVersion() const {
    static const QRegularExpression chrome(R"(Chrome/([\d.]+))");
    return chrome.match(m_userAgent).captured(1);
}

int ServiceModel::rowCount(const QModelIndex &parent) const {
    return parent.isValid() ? 0 : int(m_services.size());
}

QVariant ServiceModel::data(const QModelIndex &index, int role) const {
    if (!index.isValid() || !valid(index.row()))
        return {};
    const Service &s = m_services.at(index.row());
    switch (role) {
    case IdRole: return s.spec.id;
    case Qt::DisplayRole:
    case NameRole: return s.spec.name;
    case UrlRole: return s.spec.url;
    case ColorRole: return s.spec.color;
    case InitialRole: return s.spec.name.left(1);
    case EnabledRole: return s.enabled;
    case NotificationsRole: return s.notifications;
    case SoundRole: return s.sound;
    case HibernateRole: return s.hibernate;
    case SleepingRole: return s.sleeping;
    case UnreadRole: return s.unread.count;
    case AttentionRole: return s.unread.attention;
    case ZoomRole: return s.zoom;
    case IconRole: return s.icon;
    }
    return {};
}

QHash<int, QByteArray> ServiceModel::roleNames() const {
    return {
        {IdRole, "serviceId"},
        {NameRole, "name"},
        {UrlRole, "url"},
        {ColorRole, "color"},
        {InitialRole, "initial"},
        {EnabledRole, "enabled"},
        {NotificationsRole, "notifications"},
        {SoundRole, "sound"},
        {HibernateRole, "hibernate"},
        {SleepingRole, "sleeping"},
        {UnreadRole, "unread"},
        {AttentionRole, "attention"},
        {ZoomRole, "zoom"},
        {IconRole, "icon"},
    };
}

void ServiceModel::changed(int row, const QList<int> &roles) {
    emit dataChanged(index(row), index(row), roles);
}

void ServiceModel::save(int row, const QString &key, const QVariant &value) {
    m_settings->setValue(m_services.at(row).spec.id + "/" + key, value);
    m_settings->sync();
}

void ServiceModel::setCurrent(int row) {
    if (!valid(row) || !m_services.at(row).enabled)
        return;
    const qint64 now = m_clock();
    if (valid(m_current))
        m_services[m_current].lastSeenMs = now;
    Service &service = m_services[row];
    service.lastSeenMs = now;
    if (service.sleeping) {
        service.sleeping = false;
        changed(row, {SleepingRole});
    }
    if (row == m_current)
        return;
    m_current = row;
    m_settings->setValue("current", service.spec.id);
    m_settings->sync();
    emit currentChanged();
}

int ServiceModel::totalUnread() const {
    int total = 0;
    for (const Service &s : m_services)
        if (s.enabled)
            total += s.unread.count;
    return total;
}

void ServiceModel::setDoNotDisturb(bool on) {
    if (on == m_doNotDisturb)
        return;
    m_doNotDisturb = on;
    m_settings->setValue("doNotDisturb", on);
    m_settings->sync();
    emit doNotDisturbChanged();
}

void ServiceModel::setLightMode(bool on) {
    if (on == m_lightMode)
        return;
    m_lightMode = on;
    m_settings->setValue("lightMode", on);
    m_settings->sync();
    emit lightModeChanged();
}

void ServiceModel::setEnabled(int row, bool on) {
    if (!valid(row) || m_services.at(row).enabled == on)
        return;
    // Keep at least one service, or the window has nothing to show.
    if (!on && enabledAt(1) < 0)
        return;
    Service &service = m_services[row];
    service.enabled = on;
    service.sleeping = false;
    service.unread = {};
    save(row, "enabled", on);
    changed(row, {EnabledRole, SleepingRole, UnreadRole, AttentionRole});
    emit totalUnreadChanged();
    if (on)
        setCurrent(row);
    else
        ensureCurrentEnabled();
}

void ServiceModel::setNotifications(int row, bool on) {
    if (!valid(row) || m_services.at(row).notifications == on)
        return;
    m_services[row].notifications = on;
    save(row, "notifications", on);
    changed(row, {NotificationsRole});
}

void ServiceModel::setSound(int row, bool on) {
    if (!valid(row) || m_services.at(row).sound == on)
        return;
    m_services[row].sound = on;
    save(row, "sound", on);
    changed(row, {SoundRole});
}

void ServiceModel::setHibernate(int row, bool on) {
    if (!valid(row) || m_services.at(row).hibernate == on)
        return;
    Service &service = m_services[row];
    service.hibernate = on;
    service.lastSeenMs = m_clock();
    save(row, "hibernate", on);
    changed(row, {HibernateRole});
}

void ServiceModel::setZoom(int row, double zoom) {
    if (!valid(row))
        return;
    zoom = qBound(0.5, zoom, 3.0);
    if (qFuzzyCompare(zoom, m_services.at(row).zoom))
        return;
    m_services[row].zoom = zoom;
    save(row, "zoom", zoom);
    changed(row, {ZoomRole});
}

void ServiceModel::reportTitle(int row, const QString &title) {
    if (!valid(row) || m_services.at(row).sleeping)
        return;
    const UnreadState state = parseTitle(title);
    if (state == m_services.at(row).unread)
        return;
    m_services[row].unread = state;
    changed(row, {UnreadRole, AttentionRole});
    emit totalUnreadChanged();
}

void ServiceModel::setIcon(int row, const QUrl &icon) {
    // A page that is unloading drops its icon; keep the last one so the
    // sidebar doesn't flicker back to the letter.
    if (!valid(row) || icon.isEmpty() || icon == m_services.at(row).icon)
        return;
    m_services[row].icon = icon;
    changed(row, {IconRole});
}

void ServiceModel::sleep(int row) {
    if (!valid(row) || row == m_current || m_services.at(row).sleeping || !m_services.at(row).enabled)
        return;
    m_services[row].sleeping = true;
    changed(row, {SleepingRole});
}

void ServiceModel::step(int delta) {
    const int count = int(m_services.size());
    for (int i = 1; i <= count; ++i) {
        const int row = ((m_current + delta * i) % count + count) % count;
        if (m_services.at(row).enabled) {
            setCurrent(row);
            return;
        }
    }
}

int ServiceModel::indexOf(const QString &id) const {
    for (int i = 0; i < m_services.size(); ++i)
        if (m_services.at(i).spec.id == id)
            return i;
    return -1;
}

bool ServiceModel::keepsInside(int row, const QUrl &url) const {
    if (!valid(row))
        return false;
    if (url.scheme() == "about" || url.scheme() == "blob" || url.scheme() == "data")
        return true;
    const QString host = url.host().toLower();
    if (host.isEmpty())
        return false;
    const QStringList hosts = m_services.at(row).spec.hosts + kAuthHosts;
    for (const QString &h : hosts)
        if (host == h || host.endsWith("." + h))
            return true;
    return false;
}

int ServiceModel::enabledAt(int position) const {
    for (int i = 0; i < m_services.size(); ++i)
        if (m_services.at(i).enabled && position-- == 0)
            return i;
    return -1;
}

bool ServiceModel::shouldNotify(int row, bool windowActive) const {
    if (!valid(row) || m_doNotDisturb)
        return false;
    const Service &service = m_services.at(row);
    if (!service.enabled || !service.notifications)
        return false;
    // The message is already on screen.
    return !(windowActive && row == m_current);
}

void ServiceModel::checkHibernation(qint64 nowMs) {
    for (int row = 0; row < m_services.size(); ++row) {
        const Service &s = m_services.at(row);
        if (s.enabled && s.hibernate && !s.sleeping && row != m_current
            && nowMs - s.lastSeenMs >= m_hibernateAfterMs)
            sleep(row);
    }
}

void ServiceModel::ensureCurrentEnabled() {
    if (valid(m_current) && m_services.at(m_current).enabled)
        return;
    const int first = enabledAt(0);
    if (first >= 0)
        setCurrent(first);
}
