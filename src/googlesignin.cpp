#include "googlesignin.h"

#include <QWebEngineClientHints>
#include <QtWebEngineQuick/qquickwebengineprofile.h>

GoogleSignIn::GoogleSignIn(const QString &chromeUserAgent, const QDate &today, QObject *parent)
    : QObject(parent), m_chrome(chromeUserAgent), m_firefox(firefoxUserAgent(today)) {}

bool GoogleSignIn::needsSwitch(QObject *object, const QUrl &url) const {
    auto *profile = qobject_cast<QQuickWebEngineProfile *>(object);
    if (!profile)
        return false;
    return isSignInPage(url) != (profile->httpUserAgent() == m_firefox);
}

void GoogleSignIn::switchFor(QObject *object, const QUrl &url) const {
    auto *profile = qobject_cast<QQuickWebEngineProfile *>(object);
    if (!profile)
        return;
    const bool google = isSignInPage(url);
    profile->setHttpUserAgent(google ? m_firefox : m_chrome);
    // Firefox sends no Sec-CH-UA headers.
    profile->clientHints()->setAllClientHintsEnabled(!google);
}

bool GoogleSignIn::isSignInPage(const QUrl &url) {
    const QString host = url.host().toLower();
    // Google's sign-in sets its cookies on accounts.youtube.com on the way.
    return url.scheme() == "https" && (host == "accounts.google.com" || host == "accounts.youtube.com");
}

QString GoogleSignIn::firefoxUserAgent(const QDate &today) {
    // Firefox 147 shipped on 13 January 2026 and Firefox releases every four
    // weeks; count forward from there.
    const qint64 days = QDate(2026, 1, 13).daysTo(today);
    const int major = 147 + int(qMax<qint64>(0, days) / 28);
    return QString("Mozilla/5.0 (X11; Linux x86_64; rv:%1.0) Gecko/20100101 Firefox/%1.0").arg(major);
}
