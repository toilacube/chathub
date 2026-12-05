QT += core gui qml quick quickcontrols2 dbus webenginequick webenginecore waylandcompositor
# The debug socket's key command sends keys the way the desktop does
# (QWindowSystemInterface), through the input method.
QT += gui-private
# The apps' output follows the window at their scale (QWaylandOutputPrivate).
QT += waylandcompositor-private

CONFIG += c++20 release link_pkgconfig wayland-scanner
PKGCONFIG += wayland-server
# Input methods for apps that only know text-input version 1 (Zalo's Electron).
WAYLANDSERVERSOURCES += $$system(pkg-config --variable=pkgdatadir wayland-protocols)/unstable/text-input/text-input-unstable-v1.xml
# nativehost.cpp replaces libwayland-server's wl_global_create (to offer a
# newer wl_seat); export it so Qt's compositor library calls it.
QMAKE_LFLAGS += -Wl,--export-dynamic-symbol=wl_global_create
TARGET = chathub
TEMPLATE = app

HEADERS += \
    src/debugsocket.h \
    src/filepicker.h \
    src/googlesignin.h \
    src/nativehost.h \
    src/notifier.h \
    src/services.h \
    src/singleinstance.h \
    src/theme.h \
    src/textinputv1.h \
    src/translator.h \
    src/zalotools.h

SOURCES += \
    src/main.cpp \
    src/debugsocket.cpp \
    src/filepicker.cpp \
    src/googlesignin.cpp \
    src/nativehost.cpp \
    src/notifier.cpp \
    src/services.cpp \
    src/singleinstance.cpp \
    src/theme.cpp \
    src/textinputv1.cpp \
    src/translator.cpp \
    src/zalotools.cpp

RESOURCES += src/resources.qrc
