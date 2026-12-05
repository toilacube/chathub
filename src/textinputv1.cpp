#include "textinputv1.h"

#include "qwayland-server-text-input-unstable-v1.h"

#include <QGuiApplication>
#include <QInputMethod>
#include <QInputMethodEvent>
#include <QList>
#include <QWaylandCompositor>
#include <QWaylandSurface>

#include <algorithm>

namespace {

class TextInput;
QList<TextInput *> inputs;  // the latest activated first

// One text_input object of an app. Its state (surrounding text, cursor
// rectangle, ...) is what the app last told; offsets in it count UTF-8 bytes.
class TextInput : public QtWaylandServer::zwp_text_input_v1 {
public:
    TextInput(wl_client *client, uint32_t id, int version) : zwp_text_input_v1(client, id, version) {
        inputs.append(this);
    }
    ~TextInput() override { inputs.removeOne(this); }

    QPointer<QWaylandSurface> surface;
    QByteArray text;
    uint32_t cursor = 0;
    uint32_t anchor = 0;
    QRect rect;
    uint32_t hint = 0;
    uint32_t purpose = 0;
    uint32_t serial = 0;
    bool preedit = false;

    static void changed(QWaylandSurface *s) { emit TextInputV1::notifier()->activeChanged(s); }

    // Characters of `text` before byte `bytes`.
    int chars(uint32_t bytes) const { return QString::fromUtf8(text.left(int(std::min<qsizetype>(bytes, text.size())))).size(); }

    void apply(QInputMethodEvent *e) {
        if (e->replacementStart() != 0 || e->replacementLength() > 0) {
            // Qt counts characters from the cursor, the protocol bytes.
            const QString all = QString::fromUtf8(text);
            const int at = chars(cursor);
            const int from = std::clamp(at + e->replacementStart(), 0, int(all.size()));
            const int to = std::clamp(from + e->replacementLength(), from, int(all.size()));
            const int fromBytes = int(all.left(from).toUtf8().size());
            const int toBytes = int(all.left(to).toUtf8().size());
            // The protocol counts the index from the cursor, but Chromium,
            // the one app family that speaks this version (up to 148, after
            // which it dropped it), counts it from the start of the text it
            // sent, as ChromeOS does; and ignores a range not reaching the
            // cursor. So does Chathub.
            send_delete_surrounding_text(fromBytes, uint32_t(toBytes - fromBytes));
        }
        const QString commit = e->commitString();
        const QString pre = e->preeditString();
        if (!commit.isEmpty())
            send_commit_string(serial, commit);
        if (!pre.isEmpty()) {
            int caret = int(pre.size());
            for (const QInputMethodEvent::Attribute &a : e->attributes())
                if (a.type == QInputMethodEvent::Cursor)
                    caret = std::clamp(a.start, 0, int(pre.size()));
            const QByteArray utf8 = pre.toUtf8();
            send_preedit_styling(0, uint32_t(utf8.size()), ZWP_TEXT_INPUT_V1_PREEDIT_STYLE_UNDERLINE);
            send_preedit_cursor(int32_t(pre.left(caret).toUtf8().size()));
            send_preedit_string(serial, pre, pre);
        } else if (preedit && commit.isEmpty()) {
            send_preedit_string(serial, QString(), QString());
        }
        preedit = !pre.isEmpty();
    }

    QVariant query(Qt::InputMethodQuery q, qreal sx, qreal sy) const {
        switch (q) {
        case Qt::ImEnabled:
            return true;
        case Qt::ImHints:
            return int(hints());
        case Qt::ImCursorRectangle:
            return QRectF(rect.x() * sx, rect.y() * sy, rect.width() * sx, rect.height() * sy);
        case Qt::ImSurroundingText:
            return QString::fromUtf8(text);
        case Qt::ImCursorPosition:
            return chars(cursor);
        case Qt::ImAnchorPosition:
            return chars(anchor);
        case Qt::ImCurrentSelection: {
            const int a = chars(std::min(cursor, anchor)), b = chars(std::max(cursor, anchor));
            return QString::fromUtf8(text).mid(a, b - a);
        }
        default:
            return {};
        }
    }

protected:
    void zwp_text_input_v1_destroy_resource(Resource *) override {
        QPointer<QWaylandSurface> was = surface;
        delete this;
        if (was)
            changed(was);
    }

    void zwp_text_input_v1_activate(Resource *, wl_resource *, wl_resource *surfaceResource) override {
        QWaylandSurface *s = QWaylandSurface::fromResource(surfaceResource);
        QWaylandSurface *was = surface;
        if (was && was != s)
            send_leave();
        surface = s;
        preedit = false;
        inputs.removeOne(this);
        inputs.prepend(this);
        send_enter(surfaceResource);
        if (was && was != s)
            changed(was);
        changed(s);
    }

    void zwp_text_input_v1_deactivate(Resource *, wl_resource *) override {
        QWaylandSurface *was = surface;
        if (!was)
            return;
        surface = nullptr;
        preedit = false;
        send_leave();
        changed(was);
    }

    void zwp_text_input_v1_reset(Resource *) override {
        // The app dropped its composition; so does the input method.
        if (preedit && surface)
            QGuiApplication::inputMethod()->reset();
        preedit = false;
    }

    void zwp_text_input_v1_set_surrounding_text(Resource *, const QString &t, uint32_t c, uint32_t a) override {
        text = t.toUtf8();
        cursor = c;
        anchor = a;
        changed(surface);
    }

    void zwp_text_input_v1_set_content_type(Resource *, uint32_t h, uint32_t p) override {
        hint = h;
        purpose = p;
        changed(surface);
    }

    void zwp_text_input_v1_set_cursor_rectangle(Resource *, int32_t x, int32_t y, int32_t w, int32_t h) override {
        rect = QRect(x, y, w, h);
        changed(surface);
    }

    void zwp_text_input_v1_commit_state(Resource *, uint32_t s) override { serial = s; }

private:
    Qt::InputMethodHints hints() const {
        Qt::InputMethodHints h;
        if (hint & ZWP_TEXT_INPUT_V1_CONTENT_HINT_HIDDEN_TEXT)
            h |= Qt::ImhHiddenText;
        if (hint & ZWP_TEXT_INPUT_V1_CONTENT_HINT_SENSITIVE_DATA)
            h |= Qt::ImhSensitiveData | Qt::ImhNoPredictiveText;
        if (hint & ZWP_TEXT_INPUT_V1_CONTENT_HINT_LOWERCASE)
            h |= Qt::ImhPreferLowercase;
        if (hint & ZWP_TEXT_INPUT_V1_CONTENT_HINT_UPPERCASE)
            h |= Qt::ImhPreferUppercase;
        if (hint & ZWP_TEXT_INPUT_V1_CONTENT_HINT_LATIN)
            h |= Qt::ImhLatinOnly;
        if (hint & ZWP_TEXT_INPUT_V1_CONTENT_HINT_MULTILINE)
            h |= Qt::ImhMultiLine;
        switch (purpose) {
        case ZWP_TEXT_INPUT_V1_CONTENT_PURPOSE_DIGITS: h |= Qt::ImhDigitsOnly; break;
        case ZWP_TEXT_INPUT_V1_CONTENT_PURPOSE_NUMBER: h |= Qt::ImhFormattedNumbersOnly; break;
        case ZWP_TEXT_INPUT_V1_CONTENT_PURPOSE_PHONE: h |= Qt::ImhDialableCharactersOnly; break;
        case ZWP_TEXT_INPUT_V1_CONTENT_PURPOSE_URL: h |= Qt::ImhUrlCharactersOnly; break;
        case ZWP_TEXT_INPUT_V1_CONTENT_PURPOSE_EMAIL: h |= Qt::ImhEmailCharactersOnly; break;
        case ZWP_TEXT_INPUT_V1_CONTENT_PURPOSE_PASSWORD: h |= Qt::ImhHiddenText | Qt::ImhSensitiveData; break;
        case ZWP_TEXT_INPUT_V1_CONTENT_PURPOSE_DATE: h |= Qt::ImhDate; break;
        case ZWP_TEXT_INPUT_V1_CONTENT_PURPOSE_TIME: h |= Qt::ImhTime; break;
        case ZWP_TEXT_INPUT_V1_CONTENT_PURPOSE_DATETIME: h |= Qt::ImhDate | Qt::ImhTime; break;
        default: break;
        }
        return h;
    }
};

class Manager : public QtWaylandServer::zwp_text_input_manager_v1 {
protected:
    void zwp_text_input_manager_v1_create_text_input(Resource *r, uint32_t id) override {
        new TextInput(wl_resource_get_client(r->handle), id, wl_resource_get_version(r->handle));
    }
};

TextInput *inputOn(QWaylandSurface *s) {
    if (!s)
        return nullptr;
    for (TextInput *t : std::as_const(inputs))
        if (t->surface == s)
            return t;
    return nullptr;
}

}  // namespace

void TextInputV1::install(QWaylandCompositor *compositor) {
    static Manager *manager = nullptr;
    if (!compositor || manager)
        return;
    auto offer = [compositor] {
        if (manager || !compositor->isCreated())
            return;
        manager = new Manager;
        manager->init(compositor->display(), 1);
    };
    offer();
    if (!manager)
        QObject::connect(compositor, &QWaylandCompositor::createdChanged, compositor, offer);
}

TextInputV1 *TextInputV1::notifier() {
    static TextInputV1 *n = new TextInputV1;
    return n;
}

bool TextInputV1::activeOn(QWaylandSurface *surface) {
    return inputOn(surface);
}

bool TextInputV1::apply(QWaylandSurface *surface, QInputMethodEvent *e) {
    TextInput *t = inputOn(surface);
    if (!t)
        return false;
    t->apply(e);
    return true;
}

QVariant TextInputV1::query(QWaylandSurface *surface, Qt::InputMethodQuery q, qreal toItemX, qreal toItemY) {
    TextInput *t = inputOn(surface);
    return t ? t->query(q, toItemX, toItemY) : QVariant();
}
