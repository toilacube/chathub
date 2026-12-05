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
        // The desktop apps, running inside Chathub (see NativeHost).
        {"zalo", "Zalo", {}, "#0068FF", {}, true},
        {"slack", "Slack", {}, "#611F69", {}, true},
        {"telegram", "Telegram", {}, "#229ED9", {}, true},
        // No desktop app for Linux: their web apps.
        {"messenger", "Messenger", "https://www.messenger.com/", "#A033FF", {"messenger.com", "facebook.com"}},
        {"whatsapp", "WhatsApp", "https://web.whatsapp.com/", "#25D366", {"whatsapp.com"}},
        // Opens on direct messages. t.co is left out on purpose: its links
        // lead off X, so they open in the browser.
        {"x", "X", "https://x.com/messages", "#000000", {"x.com", "twitter.com"}},
    };
}

ServiceModel::ServiceModel(const QString &settingsPath, const QString &userAgent, QObject *parent)
    : QAbstractListModel(parent), m_userAgent(userAgent) {
    const QString path = settingsPath.isEmpty()
        ? QStandardPaths::writableLocation(QStandardPaths::GenericConfigLocation) + "/chathub/settings.ini"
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
    m_splitRatio = qBound(0.2, m_settings->value("splitRatio", 0.5).toDouble(), 0.8);
    const int left = indexOf(m_settings->value("splitLeft").toString());
    const int right = indexOf(m_settings->value("splitRight").toString());
    if (left >= 0 && right >= 0 && left != right && m_services.at(left).enabled && m_services.at(right).enabled
        && (m_current == left || m_current == right)) {
        m_splitLeft = left;
        m_splitRight = right;
    }

    const qint64 now = m_clock();
    for (Service &service : m_services)
        service.lastSeenMs = now;

    m_hibernateTimer.setInterval(30 * 1000);
    connect(&m_hibernateTimer, &QTimer::timeout, this, [this] { checkHibernation(m_clock()); });
    m_hibernateTimer.start();
}

// Telegram (web and desktop), Discord and X put their count in parentheses ("Telegram (3)",
// "(3) Home / X") and mark unread without a count with a leading bullet;
// Slack writes "general - dsAI - 3 new items - Slack". Services that report
// an app badge don't need this.
UnreadState ServiceModel::parseTitle(const QString &title) {
    static const QRegularExpression counted(R"(\((\d+)\+?\))");
    static const QRegularExpression slack(R"( - (\d+) new items? - )");
    static const QRegularExpression marked(R"(^\s*[•●*!])");
    UnreadState state;
    auto match = counted.match(title);
    if (!match.hasMatch())
        match = slack.match(title);
    if (match.hasMatch())
        state.count = match.captured(1).toInt();
    state.attention = state.count > 0 || marked.match(title).hasMatch();
    return state;
}

std::optional<UnreadState> ServiceModel::parseBadge(const QString &value) {
    static const QRegularExpression number(R"(^(\d{1,7})(\+?)$)");
    const QString trimmed = value.trimmed();
    if (trimmed == "flag")
        return UnreadState{0, true, false};
    const auto match = number.match(trimmed);
    if (!match.hasMatch())
        return std::nullopt;
    const int count = match.captured(1).toInt();
    return UnreadState{count, count > 0, count > 0 && !match.captured(2).isEmpty()};
}

QString ServiceModel::badgeText(const UnreadState &state) {
    if (!state.attention || state.count <= 0)
        return {};  // Nothing, or a dot.
    if (state.count > 99)
        return "99+";
    return state.more ? QString("%1+").arg(state.count) : QString::number(state.count);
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
    case BadgeTextRole: return badgeText(s.unread);
    case NativeRole: return s.spec.native;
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
        {BadgeTextRole, "badgeText"},
        {NativeRole, "native"},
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
    // In a split, a service not on screen takes the place of the current one.
    if (m_splitLeft >= 0 && !isShown(row)) {
        if (m_splitLeft == m_current)
            setSplit(row, m_splitRight);
        else
            setSplit(m_splitLeft, row);
    }
    m_previous = m_current;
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
    if (!on && m_splitLeft >= 0 && isShown(row)) {
        const int other = row == m_splitLeft ? m_splitRight : m_splitLeft;
        closeSplit();
        setCurrent(other);
    }
    Service &service = m_services[row];
    service.enabled = on;
    service.sleeping = false;
    service.unread = {};
    service.fromTitle = {};
    service.fromBadge.reset();
    save(row, "enabled", on);
    changed(row, {EnabledRole, SleepingRole, UnreadRole, AttentionRole, BadgeTextRole});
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
    m_services[row].fromTitle = parseTitle(title);
    updateUnread(row);
}

void ServiceModel::reportBadge(int row, const QString &value) {
    if (!valid(row) || m_services.at(row).sleeping)
        return;
    const auto state = parseBadge(value);
    if (!state)
        return;
    m_services[row].fromBadge = state;
    updateUnread(row);
}

void ServiceModel::updateUnread(int row) {
    Service &service = m_services[row];
    const UnreadState state = service.fromBadge.value_or(service.fromTitle);
    if (state == service.unread)
        return;
    service.unread = state;
    changed(row, {UnreadRole, AttentionRole, BadgeTextRole});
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
    if (!valid(row) || isShown(row) || m_services.at(row).sleeping || !m_services.at(row).enabled)
        return;
    m_services[row].sleeping = true;
    changed(row, {SleepingRole});
}

void ServiceModel::wake(int row) {
    if (!valid(row) || !m_services.at(row).sleeping)
        return;
    m_services[row].sleeping = false;
    m_services[row].lastSeenMs = m_clock();
    changed(row, {SleepingRole});
}

void ServiceModel::step(int delta) {
    const int count = int(m_services.size());
    for (int i = 1; i <= count; ++i) {
        const int row = ((m_current + delta * i) % count + count) % count;
        // In a split, stepping changes the current pane and skips the other.
        if (m_services.at(row).enabled && (row == m_current || !isShown(row))) {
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
    return !(windowActive && isShown(row));
}

void ServiceModel::checkHibernation(qint64 nowMs) {
    for (int row = 0; row < m_services.size(); ++row) {
        const Service &s = m_services.at(row);
        if (s.enabled && s.hibernate && !s.sleeping && !isShown(row)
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

bool ServiceModel::isShown(int row) const {
    return valid(row) && (row == m_current || row == m_splitLeft || row == m_splitRight);
}

void ServiceModel::setSplit(int left, int right) {
    if (left == m_splitLeft && right == m_splitRight)
        return;
    m_splitLeft = left;
    m_splitRight = right;
    const auto id = [this](int row) { return valid(row) ? m_services.at(row).spec.id : QString(); };
    m_settings->setValue("splitLeft", id(left));
    m_settings->setValue("splitRight", id(right));
    m_settings->sync();
    emit splitChanged();
}

void ServiceModel::openSplit(int row) {
    if (!valid(row) || !m_services.at(row).enabled || row == m_current)
        return;
    if (m_splitLeft < 0)
        setSplit(m_current, row);
    else if (!isShown(row))
        // Replace the pane that isn't current, keeping the current one.
        setSplit(m_splitLeft == m_current ? m_current : row, m_splitLeft == m_current ? row : m_current);
    setCurrent(row);
}

void ServiceModel::closeSplit() {
    setSplit(-1, -1);
}

void ServiceModel::toggleSplit() {
    if (m_splitLeft >= 0) {
        closeSplit();
        return;
    }
    if (valid(m_previous) && m_previous != m_current && m_services.at(m_previous).enabled) {
        openSplit(m_previous);
        return;
    }
    const int count = int(m_services.size());
    for (int i = 1; i < count; ++i) {
        const int row = (m_current + i) % count;
        if (m_services.at(row).enabled) {
            openSplit(row);
            return;
        }
    }
}

void ServiceModel::setSplitRatio(double ratio) {
    ratio = qBound(0.2, ratio, 0.8);
    if (qFuzzyCompare(ratio, m_splitRatio))
        return;
    m_splitRatio = ratio;
    m_settings->setValue("splitRatio", ratio);
    emit splitRatioChanged();
}
