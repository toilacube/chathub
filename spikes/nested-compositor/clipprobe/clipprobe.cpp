// Nested test client: reports what the clipboard offers whenever it gains
// focus or presses 'p'; key 'i' puts a 64x48 red PNG on the clipboard, 't' text.
#include <QGuiApplication>
#include <QRasterWindow>
#include <QPainter>
#include <QClipboard>
#include <QMimeData>
#include <QImage>
#include <QKeyEvent>
#include <QTimer>
#include <cstdio>
static void report() {
    const QMimeData *m = QGuiApplication::clipboard()->mimeData();
    QImage img = QGuiApplication::clipboard()->image();
    printf("PROBE formats=%s text=\"%s\" image=%dx%d\n", m ? qPrintable(m->formats().join(',')) : "none",
           qPrintable(QGuiApplication::clipboard()->text().left(60)), img.width(), img.height());
    fflush(stdout);
}
class W : public QRasterWindow {
protected:
    void paintEvent(QPaintEvent *) override { QPainter(this).fillRect(QRect(QPoint(), size()), QColor("#335")); }
    void focusInEvent(QFocusEvent *) override { QTimer::singleShot(300, report); }
    void keyPressEvent(QKeyEvent *e) override {
        if (e->text() == "p") report();
        if (e->text() == "i") { QImage i(64, 48, QImage::Format_RGB32); i.fill(Qt::red); QGuiApplication::clipboard()->setImage(i); printf("PROBE set image\n"); fflush(stdout); }
        if (e->text() == "t") { QGuiApplication::clipboard()->setText("từ app lồng bên trong"); printf("PROBE set text\n"); fflush(stdout); }
    }
};
int main(int c, char **v) { QGuiApplication a(c, v); W w; w.setTitle("clipprobe"); w.resize(300, 200); w.show(); return a.exec(); }
