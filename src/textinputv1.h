#pragma once

// Typing with an input method (Vietnamese, CJK, ...) in apps that only know
// text-input version 1, which Qt's compositor does not offer: Electron 22
// (Zalo) and other older Chromium builds. Chathub offers it and passes the
// input method's text, which reaches Chathub's own window, on to the app.

#include <QObject>
#include <QPointer>
#include <QRect>
#include <QVariant>

class QInputMethodEvent;
class QWaylandCompositor;
class QWaylandSurface;

class TextInputV1 : public QObject {
    Q_OBJECT
public:
    // Offers the protocol on the compositor's display once it exists.
    static void install(QWaylandCompositor *compositor);
    // Tells when an app starts or stops taking text in one of its surfaces.
    static TextInputV1 *notifier();

    // For the item showing `surface`: whether an app takes text there, and
    // the input method's text and questions for it. `toItem` maps surface
    // coordinates to the item's.
    static bool activeOn(QWaylandSurface *surface);
    static bool apply(QWaylandSurface *surface, QInputMethodEvent *e);
    static QVariant query(QWaylandSurface *surface, Qt::InputMethodQuery q, qreal toItemX, qreal toItemY);

signals:
    void activeChanged(QWaylandSurface *surface);
};
