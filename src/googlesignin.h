#pragma once

#include <QDate>
#include <QObject>
#include <QString>
#include <QUrl>

// Google turns away sign-in from any Chromium it does not take for Chrome
// ("This browser or app may not be secure"), judging by both the request
// header and the page's navigator.userAgent. It lets Firefox through, so a
// profile presents itself as Firefox while its page is on Google's sign-in and
// as Chrome everywhere else.
//
// Changing a profile's user agent makes Chromium reload its pages, which
// cancels a navigation in flight, and doing it from inside navigationRequested
// trips a Chromium check. The view therefore stops the navigation, then
// switches and starts it again:
//
//     if (googleSignIn.needsSwitch(profile, request.url)) {
//         request.reject()
//         Qt.callLater(() => { googleSignIn.switchFor(profile, url); view.url = url })
//     }
class GoogleSignIn : public QObject {
    Q_OBJECT

public:
    GoogleSignIn(const QString &chromeUserAgent, const QDate &today, QObject *parent = nullptr);

    Q_INVOKABLE bool needsSwitch(QObject *profile, const QUrl &url) const;
    Q_INVOKABLE void switchFor(QObject *profile, const QUrl &url) const;

    static bool isSignInPage(const QUrl &url);
    static QString firefoxUserAgent(const QDate &today);

private:
    QString m_chrome;
    QString m_firefox;
};
