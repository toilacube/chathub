QT += core gui qml quick quickcontrols2 dbus webenginequick webenginecore waylandcompositor

CONFIG += c++20 release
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
    src/translator.h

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
    src/translator.cpp

RESOURCES += src/resources.qrc
